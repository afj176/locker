//! Dockerfile import. Native builds enter the executor with typed stages directly.
use super::{Vars, argument};
use anyhow::{Context, Result, bail, ensure};
use locker_core::{
    BuildNetwork, BuildRequest,
    build::{CopySpec, Stage, Step, stage_id},
    expand::{expand, valid_variable},
};

fn instructions(text: &str) -> Result<Vec<(String, String)>> {
    let mut steps = vec![];
    let mut line = String::new();
    for raw in text.trim_start_matches('\u{feff}').lines() {
        let part = raw.trim();
        if part.is_empty() || part.starts_with('#') {
            continue;
        }
        if let Some(prefix) = part.strip_suffix('\\') {
            line.push_str(prefix);
            continue;
        }
        line.push_str(part);
        let (op, value) = line
            .split_once(char::is_whitespace)
            .context("instruction requires arguments")?;
        steps.push((op.to_ascii_uppercase(), value.trim().to_owned()));
        line.clear();
    }
    ensure!(line.is_empty(), "unfinished Dockerfile continuation");
    Ok(steps)
}

fn words(value: &str) -> Result<Vec<String>> {
    shlex::split(value).context("invalid quoting in Dockerfile")
}
fn exec_args(value: &str) -> Result<Vec<String>> {
    if value.starts_with('[') {
        Ok(serde_json::from_str(value)?)
    } else {
        Ok(vec!["/bin/sh".into(), "-c".into(), value.into()])
    }
}
fn parse_copy(mut value: &str) -> Result<CopySpec> {
    let mut from = None;
    let mut mode = None;
    while value.starts_with("--") {
        let (flag, rest) = value
            .split_once(char::is_whitespace)
            .context("COPY needs paths")?;
        value = rest.trim_start();
        match flag.split_once('=') {
            Some(("--from", stage)) if from.is_none() && !stage.is_empty() => {
                from = Some(stage.to_ascii_lowercase())
            }
            Some(("--chmod", bits)) if mode.is_none() => {
                let bits = u32::from_str_radix(bits, 8)?;
                ensure!(bits <= 0o777, "invalid file mode");
                mode = Some(bits);
            }
            _ => bail!("unsupported or duplicate COPY option {flag}"),
        }
    }
    let mut sources: Vec<String> = if value.starts_with('[') {
        serde_json::from_str(value)?
    } else {
        words(value)?
    };
    ensure!(sources.len() >= 2, "COPY requires sources and destination");
    let destination = sources.pop().unwrap();
    Ok(CopySpec {
        from,
        mode,
        sources,
        destination,
    })
}
fn run_command(value: &str, network: BuildNetwork) -> Result<(Vec<String>, bool)> {
    let mut online = network == BuildNetwork::Default;
    let value = if value.starts_with("--") {
        let (flag, command) = value
            .split_once(char::is_whitespace)
            .context("missing RUN command")?;
        match flag {
            "--network=none" => online = false,
            "--network=default" if online => {}
            "--network=default" => bail!("RUN cannot override a disabled build network"),
            _ => bail!("unsupported RUN option {flag}"),
        }
        command.trim_start()
    } else {
        value
    };
    ensure!(
        !value.starts_with("--") && !value.is_empty(),
        "invalid RUN command"
    );
    Ok((exec_args(value)?, online))
}

/// Preserve v4 Dockerfile cache identities, including the original argument spelling.
#[derive(Default)]
pub(super) struct Imported {
    pub stages: Vec<Stage>,
    pub globals: Vars,
    pub original: Vec<Vec<String>>,
}

fn step(op: &str, value: &str, network: BuildNetwork) -> Result<Step> {
    Ok(match op {
        "ARG" => Step::Arg(value.into()),
        "WORKDIR" => Step::Workdir(value.into()),
        "ENV" => {
            let mut pairs = vec![];
            for pair in words(value)? {
                let (key, val) = pair.split_once('=').context("ENV requires KEY=value")?;
                ensure!(valid_variable(key), "invalid ENV key");
                pairs.push((key.to_owned(), val.to_owned()));
            }
            Step::Env(pairs)
        }
        "COPY" => Step::Copy(parse_copy(value)?),
        "RUN" => {
            let (argv, online) = run_command(value, network)?;
            Step::Run {
                argv,
                network: if online {
                    BuildNetwork::Default
                } else {
                    BuildNetwork::None
                },
            }
        }
        "CMD" => Step::Command(exec_args(value)?),
        "ENTRYPOINT" => Step::Entrypoint(exec_args(value)?),
        "EXPOSE" => Step::Expose(value.into()),
        "USER" if matches!(value, "1000" | "1000:1000") => Step::User(value.into()),
        _ => bail!("unsupported Dockerfile instruction or option: {op}"),
    })
}

pub(super) fn parse(req: &BuildRequest, text: &str) -> Result<Imported> {
    let mut original = vec![];
    let mut globals = Vars::new();
    let mut stages = Vec::<Stage>::new();
    for (op, value) in instructions(text)? {
        if op == "FROM" {
            let items = words(&value)?;
            let id = stages.len();
            ensure!(id < 128, "Dockerfile exceeds 128 stages");
            let (base, name) = match items.as_slice() {
                [image] => (image, id.to_string()),
                [image, alias, name] if alias.eq_ignore_ascii_case("as") => {
                    ensure!(
                        name.starts_with(|c: char| c.is_ascii_alphabetic())
                            && name
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
                        "invalid stage name {name}"
                    );
                    ensure!(stage_id(&stages, name).is_none(), "duplicate stage {name}");
                    (image, name.to_ascii_lowercase())
                }
                _ => bail!("expected FROM image [AS stage]"),
            };
            let base = expand(base, &|k| globals.get(k).cloned())?;

            stages.push(Stage {
                name,
                base,
                steps: vec![],
            });
            original.push(Vec::new());
        } else if let Some(stage) = stages.last_mut() {
            stage.steps.push(step(&op, &value, req.network)?);
            original.last_mut().unwrap().push(value);
        } else {
            ensure!(op == "ARG", "only ARG is allowed before FROM");
            argument(&value, req, &mut globals)?;
        }
    }
    ensure!(!stages.is_empty(), "Dockerfile needs FROM");
    Ok(Imported {
        stages,
        globals,
        original,
    })
}

//! Compatibility commands are argument vectors, never interpolated shell scripts.
use std::{
    ffi::OsString,
    path::PathBuf,
    process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};

#[derive(Clone, Copy)]
pub enum Action<'a> {
    Plan,
    Up,
    Ps,
    Logs { service: &'a str, tail: u32 },
    Down,
}

pub enum Target<'a> {
    Compose { project: Option<&'a str> },
    Swarm { stack: &'a str },
}

pub struct Invocation {
    args: Vec<OsString>,
    quiet: bool,
}

impl Invocation {
    pub fn new(target: Target<'_>, files: &[PathBuf], action: Action<'_>) -> Result<Self> {
        let mut args: Vec<OsString> = vec![];
        let mut quiet = false;
        if let Action::Logs { service, .. } = action {
            check_name(service)?;
        }
        match target {
            Target::Compose { project } => {
                args.push("compose".into());
                if let Some(name) = project {
                    check_name(name)?;
                    args.extend(["--project-name".into(), name.into()]);
                }
                for path in files {
                    args.extend(["--file".into(), path.into()]);
                }
                match action {
                    Action::Plan => args.extend(["config".into(), "--services".into()]),
                    Action::Up => args.extend(["up".into(), "--detach".into()]),
                    Action::Ps => args.extend(["ps".into(), "--all".into()]),
                    Action::Logs { service, tail } => args.extend([
                        "logs".into(),
                        "--tail".into(),
                        tail.to_string().into(),
                        service.into(),
                    ]),
                    Action::Down => args.push("down".into()),
                }
            }
            Target::Swarm { stack } => {
                check_name(stack)?;
                match action {
                    Action::Plan | Action::Up => {
                        ensure!(
                            !files.is_empty(),
                            "specify at least one Swarm stack file with -f"
                        );
                        let plan = matches!(action, Action::Plan);
                        args.extend([
                            "stack".into(),
                            if plan { "config" } else { "deploy" }.into(),
                        ]);
                        for path in files {
                            args.extend(["--compose-file".into(), path.into()]);
                        }
                        // stack config emits the entire interpolated file, including secrets.
                        quiet = plan;
                        if !plan {
                            args.push(stack.into());
                        }
                    }
                    Action::Ps => args.extend(["stack".into(), "ps".into(), stack.into()]),
                    Action::Logs { service, tail } => args.extend([
                        "service".into(),
                        "logs".into(),
                        "--tail".into(),
                        tail.to_string().into(),
                        format!("{stack}_{service}").into(),
                    ]),
                    Action::Down => args.extend(["stack".into(), "rm".into(), stack.into()]),
                }
            }
        }
        Ok(Self { args, quiet })
    }

    pub fn preview(&self) -> String {
        // Debug quoting preserves argument boundaries without pretending to be a shell.
        let args = self
            .args
            .iter()
            .map(|s| {
                let value = s.to_string_lossy();
                if value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_/.:".contains(c))
                {
                    value.into_owned()
                } else {
                    format!("{s:?}")
                }
            })
            .collect::<Vec<_>>();
        format!("docker {}", args.join(" "))
    }

    pub fn run(&self) -> Result<()> {
        let mut command = Command::new("docker");
        command.args(&self.args);
        if self.quiet {
            command.stdout(Stdio::null());
        }
        let status = command
            .status()
            .context("this file needs the Docker CLI on PATH")?;
        ensure!(status.success(), "Docker exited with {status}");
        Ok(())
    }
}

fn check_name(name: &str) -> Result<()> {
    ensure!(
        name.as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)),
        "invalid project or service name"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn passes_compose_overlays_as_separate_ordered_arguments() {
        let files = ["app with spaces.yaml".into(), "override.yml".into()];
        let call = Invocation::new(
            Target::Compose {
                project: Some("test"),
            },
            &files,
            Action::Up,
        )
        .unwrap();
        assert_eq!(
            call.args,
            [
                "compose",
                "--project-name",
                "test",
                "--file",
                "app with spaces.yaml",
                "--file",
                "override.yml",
                "up",
                "--detach"
            ]
        );
    }

    #[test]
    fn preserves_implicit_compose_discovery() {
        let call = Invocation::new(Target::Compose { project: None }, &[], Action::Plan).unwrap();
        assert_eq!(call.args, ["compose", "config", "--services"]);
    }

    #[test]
    fn stack_validation_hides_expanded_config_and_mutations_require_a_name() {
        let make = |action| {
            Invocation::new(
                Target::Swarm { stack: "box" },
                &["app.yml".into(), "test.yml".into()],
                action,
            )
            .unwrap()
        };
        let call = make(Action::Plan);
        assert!(call.quiet);
        assert_eq!(
            call.args,
            [
                "stack",
                "config",
                "--compose-file",
                "app.yml",
                "--compose-file",
                "test.yml"
            ]
        );
        assert_eq!(
            make(Action::Up).args,
            [
                "stack",
                "deploy",
                "--compose-file",
                "app.yml",
                "--compose-file",
                "test.yml",
                "box"
            ]
        );
        assert_eq!(make(Action::Down).args, ["stack", "rm", "box"]);
        assert_eq!(
            make(Action::Logs {
                service: "db",
                tail: 20
            })
            .args,
            ["service", "logs", "--tail", "20", "box_db"]
        );
        assert!(Invocation::new(Target::Swarm { stack: "-q" }, &[], Action::Down).is_err());
    }
}

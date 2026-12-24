//! Read only requested project inputs on the CLI side. The supervisor receives
//! a typed workload containing the explicitly selected environment.
use anyhow::{Context, Result, bail, ensure};
use locker_core::{
    BUNDLE_LIMIT,
    expand::{expand, valid_variable},
    local_path,
};
use serde_yaml_ng::{Mapping, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

type Vars = BTreeMap<String, String>;

pub fn plain(path: &Path) -> Result<fs::Metadata> {
    let m = path
        .symlink_metadata()
        .with_context(|| format!("reading {}", path.display()))?;
    ensure!(
        m.is_file() || m.is_dir(),
        "unsupported link or special file {}",
        path.display()
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            m.file_attributes() & 0x400 == 0,
            "reparse points are not supported: {}",
            path.display()
        );
    }
    Ok(m)
}
pub fn scoped(dir: &Path, rel: &str) -> Result<PathBuf> {
    ensure!(
        local_path(rel),
        "expected a relative path within the project"
    );
    let mut path = dir.to_path_buf();
    for part in rel.split('/').filter(|p| *p != ".") {
        path.push(part);
        plain(&path)?;
    }
    ensure!(
        path.canonicalize()?.starts_with(dir),
        "path escapes the project"
    );
    Ok(path)
}
fn read_env(path: &Path, vars: &mut Vars, defaults: &Vars) -> Result<()> {
    ensure!(
        plain(path)?.len() <= BUNDLE_LIMIT,
        "environment file exceeds 2 MiB"
    );
    let data = fs::read_to_string(path)?;
    for (index, line) in data.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (key, text) = line.split_once('=').unwrap_or((line, ""));
        let key = key.trim();
        ensure!(
            valid_variable(key),
            "invalid variable in {} line {}",
            path.display(),
            index + 1
        );
        let get = |k: &str| {
            std::env::var(k)
                .ok()
                .or_else(|| vars.get(k).cloned())
                .or_else(|| defaults.get(k).cloned())
        };
        if !line.contains('=') {
            if let Some(val) = get(key) {
                vars.insert(key.into(), val);
            } else {
                vars.remove(key);
            }
            continue;
        }
        let text = text.trim();
        let parsed = if text.starts_with(['\'', '"']) {
            let quote = text.as_bytes()[0] as char;
            let mut value = String::new();
            let mut cs = text[1..].chars();
            loop {
                match cs.next().context("unterminated quoted environment value")? {
                    c if c == quote => break,
                    '\\' => match cs.next().context("invalid escape")? {
                        'r' if quote == '"' => value.push('\r'),
                        'n' if quote == '"' => value.push('\n'),
                        't' if quote == '"' => value.push('\t'),
                        c if c == quote || c == '\\' => value.push(c),
                        c => {
                            value.push('\\');
                            value.push(c);
                        }
                    },
                    c => value.push(c),
                }
            }
            let suffix = cs.as_str().trim();
            ensure!(
                suffix.is_empty() || suffix.starts_with('#'),
                "invalid quoted environment value"
            );
            if quote == '\'' {
                value
            } else {
                expand(&value, &get)?
            }
        } else {
            let end = text
                .match_indices('#')
                .find(|(i, _)| text[..*i].ends_with(char::is_whitespace))
                .map_or(text.len(), |(i, _)| i);
            expand(text[..end].trim_end(), &get)?
        };
        vars.insert(key.to_owned(), parsed);
    }
    Ok(())
}

fn substitute(
    v: &mut Value,
    get: &impl Fn(&str) -> Option<String>,
    budget: &mut u64,
) -> Result<()> {
    match v {
        Value::String(s) => {
            *s = expand(s, get)?;
            *budget = budget
                .checked_sub(s.len() as u64)
                .context("expanded project exceeds 2 MiB")?;
        }
        Value::Mapping(m) => {
            for (_, child) in m {
                substitute(child, get, budget)?;
            }
        }
        Value::Sequence(seq) => {
            for child in seq {
                substitute(child, get, budget)?;
            }
        }
        Value::Tagged(_) => bail!("custom YAML tags are unsupported"),
        _ => {}
    }
    Ok(())
}
fn merge_env(service: &mut Mapping, dir: &Path, vars: &Vars) -> Result<()> {
    // Interpolation happens on scalar strings. Convert only known integer
    // fields, leaving numeric-looking environment values intact.
    for (section, key) in [
        (None, "pids_limit"),
        (Some("healthcheck"), "retries"),
        (Some("deploy"), "replicas"),
    ] {
        let value = match section {
            None => service.get_mut(key),
            Some(section) => service.get_mut(section).and_then(|s| s.get_mut(key)),
        };
        if let Some(value) = value
            && let Some(s) = value.as_str()
        {
            *value = Value::from(s.parse::<u32>().with_context(|| format!("invalid {key}"))?);
        }
    }
    let mut merged = Vars::new();
    if let Some(files) = service.remove("env_file") {
        let files = match files {
            Value::Sequence(v) => v,
            one => vec![one],
        };
        for f in files {
            let (path, required) = match f {
                Value::String(p) => (p, true),
                Value::Mapping(mut m) => {
                    let path = m.remove("path").context("env_file needs path")?;
                    let required = m
                        .remove("required")
                        .map(|v| v.as_bool().context("expected boolean required"))
                        .transpose()?
                        .unwrap_or(true);
                    ensure!(m.is_empty(), "unsupported env_file option");
                    (
                        path.as_str().context("invalid env_file path")?.to_owned(),
                        required,
                    )
                }
                _ => bail!("expected local env_file or list"),
            };
            ensure!(local_path(&path), "env_file must be inside the project");
            if !required && !dir.join(&path).try_exists()? {
                continue;
            }
            read_env(&scoped(dir, &path)?, &mut merged, vars)?;
        }
    }
    let lookup = |k: &str| std::env::var(k).ok().or_else(|| vars.get(k).cloned());
    if let Some(env) = service.remove("environment") {
        let mut set = |key: &str, value: Option<String>| {
            if let Some(v) = value.or_else(|| lookup(key)) {
                merged.insert(key.to_owned(), v);
            } else {
                merged.remove(key);
            }
        };
        match env {
            Value::Mapping(map) => {
                for (k, v) in map {
                    let value = match v {
                        Value::String(s) => Some(s),
                        Value::Number(n) => Some(n.to_string()),
                        Value::Bool(b) => Some(b.to_string()),
                        Value::Null => None,
                        _ => bail!("expected scalar environment value"),
                    };
                    set(k.as_str().context("expected environment key")?, value);
                }
            }
            Value::Sequence(pairs) => {
                for pair in pairs {
                    let p = pair.as_str().context("expected environment pair")?;
                    if let Some((k, v)) = p.split_once('=') {
                        set(k, Some(v.into()));
                    } else {
                        set(p, None);
                    }
                }
            }
            _ => bail!("expected environment list or mapping"),
        }
    }
    if !merged.is_empty() {
        service.insert("environment".into(), serde_yaml_ng::to_value(merged)?);
    }
    Ok(())
}
pub fn prepare(dir: &Path, source: &str, env_file: Option<&Path>) -> Result<Value> {
    let mut vars = Vars::new();
    let default = dir.join(".env");
    if let Some(path) = env_file.or_else(|| default.is_file().then_some(default.as_path())) {
        read_env(path, &mut vars, &Vars::new())?;
    }
    let mut doc: Value = serde_yaml_ng::from_str(source).context("invalid Compose YAML")?;
    doc.apply_merge()?;
    let mut budget = BUNDLE_LIMIT;
    substitute(
        &mut doc,
        &|k| std::env::var(k).ok().or_else(|| vars.get(k).cloned()),
        &mut budget,
    )?;
    for (_, service) in doc
        .get_mut("services")
        .and_then(Value::as_mapping_mut)
        .context("missing services")?
    {
        merge_env(
            service
                .as_mapping_mut()
                .context("expected service mapping")?,
            dir,
            &vars,
        )?;
    }
    Ok(doc)
}

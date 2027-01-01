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
/// `KEY=value` lines or a table, as one table. A bare `KEY` has no value.
fn keyed(value: Value) -> Result<Mapping> {
    match value {
        Value::Mapping(map) => Ok(map),
        Value::Null => Ok(Mapping::new()),
        Value::Sequence(items) => {
            let mut map = Mapping::new();
            for item in items {
                let text = item.as_str().context("expected KEY=value")?;
                let (key, value) = match text.split_once('=') {
                    Some((key, value)) => (key, Value::from(value)),
                    None => (text, Value::Null),
                };
                map.insert(key.into(), value);
            }
            Ok(map)
        }
        _ => bail!("expected a list or a table"),
    }
}

/// Where a `volumes` entry is mounted, which is what identifies it.
fn mount_target(entry: &Value) -> Option<&str> {
    match entry {
        Value::String(short) => short.split(':').nth(1).or(Some(short)),
        other => other.get("target")?.as_str(),
    }
}

fn list(value: Value) -> Vec<Value> {
    match value {
        Value::Sequence(items) => items,
        Value::Null => vec![],
        one => vec![one],
    }
}

/// Settings Compose has no rule of its own for: tables merge key by key,
/// lists grow and anything else is replaced.
fn layer(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Mapping(base), Value::Mapping(over)) => {
            for (key, value) in over {
                match base.get_mut(&key) {
                    Some(old) => layer(old, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (Value::Sequence(base), Value::Sequence(over)) => {
            for item in over {
                if !base.contains(&item) {
                    base.push(item);
                }
            }
        }
        // A later file may name a service, network or volume without settings.
        (Value::Mapping(_), Value::Null) => {}
        (base, over) => *base = over,
    }
}

/// One service from a later file over the same service from the files before.
fn layer_service(base: &mut Mapping, over: Mapping) -> Result<()> {
    for (key, value) in over {
        let Some(old) = base.get_mut(&key) else {
            base.insert(key, value);
            continue;
        };
        let taken = std::mem::take(old);
        *old = match key.as_str() {
            // A command is one thing, not a list to add to.
            Some("command" | "entrypoint") => value,
            Some("environment" | "labels") => {
                let mut merged = keyed(taken)?;
                merged.extend(keyed(value)?);
                merged.into()
            }
            Some("depends_on" | "networks") => {
                let started = key.as_str() == Some("depends_on");
                let table = |value: Value| -> Result<Value> {
                    Ok(match value {
                        Value::Sequence(names) => names
                            .into_iter()
                            .map(|name| {
                                let rule = if started {
                                    Mapping::from_iter([(
                                        "condition".into(),
                                        "service_started".into(),
                                    )])
                                    .into()
                                } else {
                                    Value::Null
                                };
                                (name, rule)
                            })
                            .collect::<Mapping>()
                            .into(),
                        other => other,
                    })
                };
                let mut merged = table(taken)?;
                layer(&mut merged, table(value)?);
                merged
            }
            Some("volumes") => {
                let mut merged = list(taken);
                for entry in list(value) {
                    let target = mount_target(&entry).map(str::to_owned);
                    match merged
                        .iter_mut()
                        .find(|old| target.is_some() && mount_target(old) == target.as_deref())
                    {
                        Some(old) => *old = entry,
                        None => merged.push(entry),
                    }
                }
                merged.into()
            }
            Some("env_file") => {
                let mut merged = list(taken);
                merged.extend(list(value));
                merged.into()
            }
            Some("build") => {
                let table = |value: Value| match value {
                    Value::String(context) => {
                        Mapping::from_iter([("context".into(), context.into())]).into()
                    }
                    other => other,
                };
                let (mut merged, mut value) = (table(taken), table(value));
                // Build arguments are named like environment values.
                if let (Some(old), Some(new)) = (merged.get_mut("args"), value.get_mut("args")) {
                    let mut args = keyed(std::mem::take(old))?;
                    args.extend(keyed(std::mem::take(new))?);
                    *new = args.into();
                    *old = Value::Null;
                }
                layer(&mut merged, value);
                merged
            }
            Some("healthcheck") => {
                let mut merged = taken;
                let test = value.get("test").cloned();
                layer(&mut merged, value);
                if let (Some(test), Some(slot)) = (test, merged.get_mut("test")) {
                    *slot = test;
                }
                merged
            }
            _ => {
                let mut merged = taken;
                layer(&mut merged, value);
                merged
            }
        };
    }
    Ok(())
}

/// Lay a later Compose file over the files before it, as Docker Compose does:
/// single values are replaced, tables merge and lists grow. Mounts are matched
/// by where they are mounted, and a command replaces the whole command.
fn overlay(base: &mut Value, over: Value) -> Result<()> {
    let (Value::Mapping(base), Value::Mapping(over)) = (base, over) else {
        bail!("expected settings at the top of each Compose file")
    };
    for (key, value) in over {
        if key.as_str() == Some("services")
            && let (Some(Value::Mapping(old)), Value::Mapping(new)) = (base.get_mut(&key), &value)
        {
            for (name, service) in new.clone() {
                match (old.get_mut(&name), service) {
                    (Some(Value::Mapping(before)), Value::Mapping(after)) => {
                        layer_service(before, after)
                            .with_context(|| format!("merging service {name:?}"))?;
                    }
                    (Some(Value::Mapping(_)), Value::Null) => {}
                    (_, service) => {
                        old.insert(name, service);
                    }
                }
            }
            continue;
        }
        match base.get_mut(&key) {
            Some(old) if matches!(key.as_str(), Some("networks" | "volumes")) => layer(old, value),
            _ => {
                base.insert(key, value);
            }
        }
    }
    Ok(())
}

/// A Compose project ready to translate.
pub struct Prepared {
    pub doc: Value,
    /// Profiles turned on by `COMPOSE_PROFILES`, in the environment or `.env`.
    pub profiles: Vec<String>,
}

/// `sources` are the Compose files in the order given, each with the name to
/// report it by. Later files are laid over earlier ones.
pub fn prepare(
    dir: &Path,
    sources: &[(String, String)],
    env_file: Option<&Path>,
) -> Result<Prepared> {
    let mut vars = Vars::new();
    let default = dir.join(".env");
    if let Some(path) = env_file.or_else(|| default.is_file().then_some(default.as_path())) {
        read_env(path, &mut vars, &Vars::new())?;
    }
    let mut doc = Value::Null;
    for (name, source) in sources {
        let mut next: Value = serde_yaml_ng::from_str(source.trim_start_matches('\u{feff}'))
            .with_context(|| format!("invalid Compose YAML in {name}"))?;
        next.apply_merge()
            .with_context(|| format!("invalid YAML merge in {name}"))?;
        if doc.is_null() {
            doc = next;
        } else if !next.is_null() {
            overlay(&mut doc, next).with_context(|| format!("merging {name}"))?;
        }
    }
    let lookup = |k: &str| std::env::var(k).ok().or_else(|| vars.get(k).cloned());
    let mut budget = BUNDLE_LIMIT;
    substitute(&mut doc, &lookup, &mut budget)?;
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
    let profiles = lookup("COMPOSE_PROFILES")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|profile| !profile.is_empty())
        .map(str::to_owned)
        .collect();
    Ok(Prepared { doc, profiles })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merged(files: &[&str]) -> Value {
        let sources: Vec<_> = files
            .iter()
            .enumerate()
            .map(|(i, text)| (format!("file {i}"), text.to_string()))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        prepare(dir.path(), &sources, None).unwrap().doc
    }

    #[test]
    fn later_files_override_single_values_and_add_to_lists_and_tables() {
        let doc = merged(&[
            r#"
services:
  web:
    image: site:1
    command: ["serve", "--port", "80"]
    environment: ["MODE=prod", "REGION=eu"]
    ports: ["8080:80"]
    volumes: ["./src:/src:ro", "data:/data"]
    depends_on: [db]
    networks: [front]
    build: ./web
    healthcheck: {test: ["CMD", "true"], interval: 5s}
  db: {image: postgres:17}
networks: {front: {}}
volumes: {data: {}}
"#,
            r#"
services:
  web:
    image: site:dev
    command: ["serve", "--debug"]
    environment: {MODE: dev, TRACE: "1"}
    ports: ["8080:80", "9229:9229"]
    volumes: ["./src:/src", "cache:/cache"]
    depends_on:
      cache: {condition: service_healthy}
    networks: {back: {aliases: [site]}}
    build: {args: {FLAVOR: debug}}
    healthcheck: {test: ["CMD", "false"]}
  cache: {image: redis:8}
  db:
networks: {back: {}}
volumes: {cache: {}}
"#,
        ]);
        let web = &doc["services"]["web"];
        assert_eq!(web["image"], "site:dev");
        let list = |value: &Value| -> Vec<String> {
            value
                .as_sequence()
                .unwrap()
                .iter()
                .map(|item| item.as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(list(&web["command"]), ["serve", "--debug"]);
        assert_eq!(list(&web["ports"]), ["8080:80", "9229:9229"]);
        // The later mount of /src replaces the read-only one.
        assert_eq!(
            list(&web["volumes"]),
            ["./src:/src", "data:/data", "cache:/cache"]
        );
        let env = &web["environment"];
        assert_eq!(
            (&env["MODE"], &env["REGION"], &env["TRACE"]),
            (&"dev".into(), &"eu".into(), &"1".into())
        );
        assert_eq!(web["depends_on"]["db"]["condition"], "service_started");
        assert_eq!(web["depends_on"]["cache"]["condition"], "service_healthy");
        assert!(web["networks"]["front"].is_null());
        assert_eq!(list(&web["networks"]["back"]["aliases"]), ["site"]);
        assert_eq!(web["build"]["context"], "./web");
        assert_eq!(web["build"]["args"]["FLAVOR"], "debug");
        assert_eq!(list(&web["healthcheck"]["test"]), ["CMD", "false"]);
        assert_eq!(web["healthcheck"]["interval"], "5s");
        // Naming a service without settings keeps what the first file said.
        assert_eq!(doc["services"]["db"]["image"], "postgres:17");
        assert_eq!(doc["services"]["cache"]["image"], "redis:8");
        assert!(doc["networks"].get("front").is_some() && doc["networks"].get("back").is_some());
        assert!(doc["volumes"].get("data").is_some() && doc["volumes"].get("cache").is_some());
    }

    #[test]
    fn profiles_come_from_the_project_environment_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".env"), "COMPOSE_PROFILES=tools, data\n").unwrap();
        let source = (
            "compose.yaml".to_owned(),
            "services: {a: {image: x}}".to_owned(),
        );
        if std::env::var_os("COMPOSE_PROFILES").is_none() {
            let prepared = prepare(dir.path(), &[source], None).unwrap();
            assert_eq!(prepared.profiles, ["tools", "data"]);
        }
    }
}

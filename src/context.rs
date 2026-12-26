use crate::{
    PROJECT, Pull,
    compose_env::{plain, scoped},
    linux_command,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use clap::ValueEnum;
use glob::Pattern;
use locker_core::{
    BuildRequest, BuildSource, CONTEXT_LIMIT,
    build::{Step, validate_native},
};
use std::{collections::BTreeMap, fs, io::Write, path::Path, process::Stdio};

struct ContextFiles {
    rules: Vec<(Pattern, bool)>,
    entries: BTreeMap<String, Option<String>>,
    total: u64,
    recipe: String,
    sources: Option<Vec<String>>,
    ignore: &'static str,
}
impl ContextFiles {
    fn wanted(&self, rel: &str, name: &str) -> bool {
        let Some(sources) = &self.sources else {
            return true;
        };
        if name.eq_ignore_ascii_case("locker.toml")
            || name.eq_ignore_ascii_case(".env")
            || name.to_ascii_lowercase().starts_with(".env.")
        {
            return false;
        }
        sources.iter().any(|src| {
            src == "."
                || src == rel
                || rel.strip_prefix(src).is_some_and(|s| s.starts_with('/'))
                || src.strip_prefix(rel).is_some_and(|s| s.starts_with('/'))
        })
    }
    fn excluded(&self, path: &str) -> bool {
        let mut skip = false;
        for (pattern, exclude) in &self.rules {
            let mut candidate = Some(path);
            while let Some(s) = candidate {
                if pattern.matches(s)
                    || (!pattern.as_str().contains('/') && s.split('/').any(|p| pattern.matches(p)))
                {
                    skip = *exclude;
                    break;
                }
                candidate = s.rsplit_once('/').map(|(p, _)| p);
            }
        }
        skip
    }
    fn scan(&mut self, dir: &Path, prefix: &str) -> Result<()> {
        for item in fs::read_dir(dir)? {
            let item = item?;
            let name = item
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("context names must be UTF-8"))?;
            let rel = format!("{prefix}{name}");
            if rel == self.recipe
                || rel == self.ignore
                || !self.wanted(&rel, &name)
                || name == ".git"
                || self.excluded(&rel)
            {
                continue;
            }
            let path = item.path();
            let meta = plain(&path)?;
            ensure!(
                self.entries.len() < 20000,
                "build context exceeds 20,000 entries"
            );
            if meta.is_dir() {
                self.entries.insert(rel.clone(), None);
                self.scan(&path, &format!("{rel}/"))?;
            } else {
                self.total += meta.len();
                ensure!(
                    self.total <= CONTEXT_LIMIT,
                    "build context exceeds 32 MiB. Use {}",
                    self.ignore
                );
                self.entries
                    .insert(rel, Some(STANDARD.encode(fs::read(path)?)));
            }
        }
        Ok(())
    }
}
pub fn encode(
    dir: &Path,
    build: &locker_core::Build,
    tag: &str,
    no_cache: bool,
) -> Result<Vec<u8>> {
    let (source, recipe, sources, ignore) = match &build.source {
        BuildSource::Dockerfile(file) => {
            let path = scoped(dir, file)?;
            ensure!(
                path.metadata()?.len() <= 1024 * 1024,
                "Dockerfile exceeds 1 MiB"
            );
            (
                BuildSource::Dockerfile(fs::read_to_string(path)?),
                file.trim_start_matches("./").to_owned(),
                None,
                ".dockerignore",
            )
        }
        BuildSource::Native(stages) => {
            let graph = validate_native(stages, build.target.as_deref(), build.network)?;
            let mut selected = Vec::new();
            for (id, stage) in stages.iter().enumerate() {
                if !graph.needed[id] {
                    continue;
                }
                for step in &stage.steps {
                    if let Step::Copy(spec) = step
                        && spec.from.is_none()
                    {
                        selected.extend_from_slice(&spec.sources);
                    }
                }
            }
            selected.sort();
            selected.dedup();
            (
                build.source.clone(),
                String::new(),
                Some(selected),
                ".lockerignore",
            )
        }
    };
    let mut files = ContextFiles {
        rules: vec![],
        entries: BTreeMap::new(),
        total: 0,
        recipe,
        sources,
        ignore,
    };
    if dir.join(ignore).is_file() {
        for line in fs::read_to_string(scoped(dir, ignore)?)?.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let pattern = line.trim_start_matches('!').trim_matches('/');
            files
                .rules
                .push((Pattern::new(pattern)?, !line.starts_with('!')));
        }
    }
    if files.sources.as_ref().is_none_or(|s| !s.is_empty()) {
        files.scan(dir, "")?;
    }
    if let Some(sources) = &files.sources {
        for path in sources {
            ensure!(
                path == "." || files.entries.contains_key(path),
                "copy source {path} missing or ignored"
            );
        }
    }
    let request = serde_json::to_vec(&BuildRequest {
        tag: tag.to_string(),
        source,
        args: build.args.clone(),
        target: build.target.clone(),
        network: build.network,
        entries: files.entries,
        no_cache,
    })?;
    ensure!(
        request.len() as u64 <= CONTEXT_LIMIT * 2,
        "encoded build context too large"
    );
    Ok(request)
}

pub fn inspect(
    dir: &Path,
    build: &locker_core::Build,
    tag: &str,
    pull: Pull,
) -> Result<locker_core::changes::Resolution> {
    let request = encode(dir, build, tag, false)?;
    let data = crate::query(
        &[
            "preview-build",
            pull.to_possible_value().unwrap().get_name(),
        ],
        &request,
    )?;
    Ok(serde_json::from_slice(&data)?)
}

pub fn build(
    dir: &Path,
    build: &locker_core::Build,
    tag: &str,
    pull: Pull,
    no_cache: bool,
) -> Result<()> {
    let request = encode(dir, build, tag, no_cache)?;
    let budget = budget()?;
    let mut child = linux_command(PROJECT, false)?
        .args(["build", pull.to_possible_value().unwrap().get_name()])
        .arg(budget.to_string())
        .stdin(Stdio::piped())
        .spawn()
        .context("starting Locker builder")?;
    let sent = child.stdin.take().unwrap().write_all(&request);
    ensure!(child.wait()?.success(), "build failed for {tag}");
    sent?;
    Ok(())
}

pub fn budget() -> Result<u32> {
    std::env::var("LOCKER_CACHE_MB")
        .unwrap_or_else(|_| "2048".into())
        .parse::<u32>()
        .context("LOCKER_CACHE_MB must be a nonnegative whole number of MiB")
}

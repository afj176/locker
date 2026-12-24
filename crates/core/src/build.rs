//! Portable build graph. The compiler, cache and executor share typed operations.
use super::{BuildNetwork, expand::valid_variable, local_path};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildSource {
    /// A project-relative path in a workload, inline text in a build request.
    Dockerfile(String),
    Native(Vec<Stage>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    pub name: String,
    pub base: String,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopySpec {
    pub from: Option<String>,
    pub sources: Vec<String>,
    pub destination: String,
    pub mode: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    Arg(String),
    Workdir(String),
    Env(Vec<(String, String)>),
    Copy(CopySpec),
    Run {
        argv: Vec<String>,
        network: BuildNetwork,
    },
    Command(Vec<String>),
    Entrypoint(Vec<String>),
    Expose(String),
    User(String),
}

impl Step {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Arg(_) => "ARG",
            Self::Workdir(_) => "WORKDIR",
            Self::Env(_) => "ENV",
            Self::Copy(_) => "COPY",
            Self::Run { .. } => "RUN",
            Self::Command(_) => "CMD",
            Self::Entrypoint(_) => "ENTRYPOINT",
            Self::Expose(_) => "EXPOSE",
            Self::User(_) => "USER",
        }
    }
    pub fn writes(&self) -> bool {
        matches!(self, Self::Copy(_) | Self::Run { .. } | Self::Workdir(_))
    }
}

/// Stage dependencies are restricted to earlier stages. Selecting a target
/// also selects its transitive inputs and leaves unrelated stages untouched.
pub struct Graph {
    pub deps: Vec<BTreeMap<String, usize>>,
    pub target: usize,
    pub needed: Vec<bool>,
}

pub fn stage_id(stages: &[Stage], key: &str) -> Option<usize> {
    if let Ok(i) = key.parse::<usize>() {
        (i < stages.len()).then_some(i)
    } else {
        stages.iter().position(|s| s.name.eq_ignore_ascii_case(key))
    }
}

pub fn graph(stages: &[Stage], target: Option<&str>) -> Result<Graph> {
    ensure!(
        (1..=128).contains(&stages.len()),
        "expected 1–128 build stages"
    );
    let mut deps = Vec::with_capacity(stages.len());
    for (i, stage) in stages.iter().enumerate() {
        let mut edges = BTreeMap::new();
        ensure!(
            stage_id(&stages[..i], &stage.name).is_none(),
            "duplicate stage {}",
            stage.name
        );
        if let Some(base) = stage_id(&stages[..i], &stage.base) {
            edges.insert(stage.base.clone(), base);
        }
        for op in &stage.steps {
            if let Step::Copy(copy) = op
                && let Some(from) = &copy.from
            {
                let src = stage_id(&stages[..i], from)
                    .with_context(|| format!("COPY --from={from} requires an earlier stage"))?;
                edges.insert(from.clone(), src);
            }
        }
        deps.push(edges);
    }
    let target = match target {
        Some(name) => {
            stage_id(stages, name).with_context(|| format!("unknown build target {name}"))?
        }
        None => stages.len() - 1,
    };
    let mut needed = vec![false; stages.len()];
    needed[target] = true;
    for i in (0..=target).rev() {
        if needed[i] {
            for &dep in deps[i].values() {
                needed[dep] = true;
            }
        }
    }
    Ok(Graph {
        deps,
        target,
        needed,
    })
}

pub fn validate_native(
    stages: &[Stage],
    target: Option<&str>,
    network: BuildNetwork,
) -> Result<Graph> {
    let graph = graph(stages, target)?;
    let path = |s: &str| {
        !s.is_empty()
            && !s.contains(['\0', '$', '\\'])
            && !s.chars().any(char::is_control)
            && !s.split('/').any(|p| p == "..")
    };
    for (i, stage) in stages.iter().enumerate() {
        ensure!(
            super::valid_name(&stage.name)
                && stage.name.starts_with(|c: char| c.is_ascii_lowercase()),
            "invalid native stage name"
        );
        ensure!(super::valid_image(&stage.base), "invalid build base");
        if let Some(dep) = stage_id(stages, &stage.base) {
            ensure!(
                dep < i,
                "stage {} must use an earlier stage or a distinct image reference",
                stage.name
            );
        }
        for op in &stage.steps {
            match op {
                Step::Workdir(dir) => ensure!(
                    path(dir) && dir.starts_with('/'),
                    "workdir must be an absolute image path"
                ),
                Step::Env(pairs) => ensure!(
                    pairs
                        .iter()
                        .all(|(k, v)| valid_variable(k) && !v.contains('\0')),
                    "invalid build environment"
                ),
                Step::Run { argv, .. } | Step::Command(argv) | Step::Entrypoint(argv) => {
                    ensure!(
                        argv.first().is_some_and(|s| !s.trim().is_empty())
                            && argv.iter().all(|s| !s.contains('\0')),
                        "expected a nonempty command"
                    );
                    if let Step::Run {
                        network: BuildNetwork::Default,
                        ..
                    } = op
                    {
                        ensure!(
                            network == BuildNetwork::Default,
                            "step cannot override a disabled build network"
                        );
                    }
                }
                Step::Copy(spec) => {
                    ensure!(
                        !spec.sources.is_empty() && path(&spec.destination),
                        "invalid copy source or destination"
                    );
                    ensure!(spec.mode.is_none_or(|n| n <= 0o777), "invalid copy mode");
                    ensure!(
                        spec.sources.len() == 1 || spec.destination.ends_with('/'),
                        "copy multiple files to a directory ending in /"
                    );
                    for src in &spec.sources {
                        ensure!(
                            path(src) && !src.contains(['*', '?', '[', ']']),
                            "copy requires literal paths"
                        );
                        if spec.from.is_some() {
                            ensure!(
                                src.starts_with('/'),
                                "copy from a stage requires an absolute source"
                            );
                        } else {
                            ensure!(
                                local_path(src) && !src.starts_with("./"),
                                "copy source must stay inside context"
                            );
                        }
                    }
                }
                _ => anyhow::bail!("unsupported native build operation"),
            }
        }
    }
    Ok(graph)
}

#[derive(Serialize)]
pub struct PlannedStage<'a> {
    pub name: &'a str,
    pub base: &'a str,
    pub steps: Vec<&'static str>,
    pub selected: bool,
}

impl super::Build {
    pub fn planned_stages(&self) -> Option<Vec<PlannedStage<'_>>> {
        let BuildSource::Native(stages) = &self.source else {
            return None;
        };
        let graph = graph(stages, self.target.as_deref()).ok()?;
        Some(
            stages
                .iter()
                .enumerate()
                .map(|(id, s)| PlannedStage {
                    name: &s.name,
                    base: &s.base,
                    steps: s.steps.iter().map(Step::label).collect(),
                    selected: graph.needed[id],
                })
                .collect(),
        )
    }
}

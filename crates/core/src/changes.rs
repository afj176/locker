//! Pure reconciliation. No source syntax, registry, filesystem, or process handles.
use super::{Bundle, Project, Service, VERSION};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Opaque content identities are supplied by the target. An unresolved tag is
/// never evidence that the currently running bytes can be kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    Known(String),
    Pull,
    Build,
    BasePull,
    MissingImage,
    MissingBase,
}

impl Resolution {
    fn note(&self) -> Option<&'static str> {
        Some(match self {
            Self::Known(_) => return None,
            Self::Pull => "image digest pending pull",
            Self::Build => "build output unknown until build",
            Self::BasePull => "build output pending base image pull",
            Self::MissingImage => "image unavailable with --pull never",
            Self::MissingBase => "base image unavailable with --pull never",
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewRequest {
    pub bundle: Bundle,
    pub builds: BTreeMap<String, Resolution>,
    pub policy: String,
}

/// Transient inputs to the comparator. Only the redacted result is public output.
pub struct Snapshot<'a> {
    pub project: &'a Project,
    pub files: &'a BTreeMap<String, String>,
    pub images: BTreeMap<String, Resolution>,
}

pub enum Fault {
    Missing,
    Exited,
    Uplink,
    /// A job that finished. Each launch runs it again, as Docker Compose does.
    Finished,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Create,
    Keep,
    Replace,
    Scale,
    Remove,
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Layer {
    None,
    Create,
    Retain,
    Discard,
    Replace,
    Conditional,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Change {
    pub service: String,
    pub replicas: u16,
    #[serde(default)]
    pub rolling: bool,
    pub action: Action,
    pub reasons: Vec<String>,
    pub layer: Layer,
    pub unresolved: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct Volumes {
    /// Includes volumes left on disk after detaching their last consumer.
    pub retain: Vec<String>,
    pub attach: Vec<String>,
    pub detach: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ChangePlan {
    pub version: u16,
    pub project: String,
    pub changes: Vec<Change>,
    pub volumes: Volumes,
    pub blockers: Vec<String>,
}

fn volumes(project: &Project) -> BTreeSet<String> {
    project
        .workload()
        .services
        .values()
        .flat_map(|s| &s.volumes)
        .filter(|v| !v.bind())
        .map(|v| v.name.clone())
        .collect()
}

fn explain(a: &Service, b: &Service, reasons: &mut Vec<String>) {
    if a == b {
        return;
    }
    // Never print values, arguments, probe bodies, build args or file contents.
    macro_rules! changed {
        ($label:literal, $($field:ident),+) => {
            if $(a.$field != b.$field)||+ { reasons.push(concat!($label," changed").into()); }
        };
    }
    changed!("image reference", image);
    changed!("build settings", build);
    changed!("replicas", replicas);
    changed!("rolling update mode", rolling);
    changed!("command", command);
    changed!("entrypoint", entrypoint);
    changed!("working directory", working_dir);
    changed!("published ports", ports);
    changed!("mounts", volumes);
    changed!("root access", read_only);
    changed!("networks", networks, isolated, egress);
    changed!("startup dependencies", after, wait_healthy, wait_completed);
    changed!("health check", healthcheck);
    changed!("restart policy", restart);
    changed!("resource limits", memory_mb, cpus, pids);
    changed!("file list", files);
    if a.env != b.env {
        let keys: BTreeSet<_> = a
            .env
            .keys()
            .chain(b.env.keys())
            .filter(|k| a.env.get(*k) != b.env.get(*k))
            .map(String::as_str)
            .collect();
        reasons.push(format!(
            "environment changed ({})",
            keys.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    // New model fields are replacement-sensitive by default.
    if reasons.is_empty() {
        reasons.push("service settings changed".into());
    }
}

pub fn plan(
    before: Option<Snapshot<'_>>,
    next: Snapshot<'_>,
    faults: &BTreeMap<String, Fault>,
) -> Result<ChangePlan> {
    let project = next.project;
    let desired = &project.workload().services;
    let mut blockers: Vec<_> = project
        .validate_execution()
        .err()
        .map(|e| e.to_string())
        .into_iter()
        .collect();
    let mut changes = Vec::new();
    let mut retained = BTreeSet::new();
    if let Some(old) = &before {
        ensure!(
            old.project.name() == project.name(),
            "project name mismatch"
        );
        retained = volumes(old.project);
        // Stop in reverse dependency order.
        let mut removed = BTreeSet::new();
        for instance in old.project.waves().iter().rev().flatten() {
            let name = old.project.logical(instance);
            if !desired.contains_key(name) && removed.insert(name) {
                let spec = &old.project.workload().services[name];
                changes.push(Change {
                    service: name.to_owned(),
                    replicas: spec.replicas,
                    rolling: spec.pooled(),
                    action: Action::Remove,
                    reasons: vec!["removed from workload".into()],
                    unresolved: None,
                    layer: if spec.read_only {
                        Layer::None
                    } else {
                        Layer::Discard
                    },
                });
            }
        }
    }
    let wanted = volumes(project);
    let volumes = Volumes {
        attach: wanted.difference(&retained).cloned().collect(),
        detach: retained.difference(&wanted).cloned().collect(),
        retain: retained.into_iter().collect(),
    };
    let mut seen = BTreeSet::new();
    let topology_changed = before
        .as_ref()
        .is_some_and(|o| o.project.bridged() != project.bridged());
    for instance in project.waves().iter().flatten() {
        let name = project.services()[instance]
            .alias
            .as_ref()
            .unwrap_or(instance);
        if !seen.insert(name) {
            continue;
        }
        let spec = &desired[name];
        let resolution = next.images.get(name).context("missing image resolution")?;
        let unresolved = resolution.note().map(str::to_owned);
        if matches!(
            resolution,
            Resolution::MissingImage | Resolution::MissingBase
        ) {
            blockers.push(format!("[{name}] {}", resolution.note().unwrap()));
        }
        let mut reasons = vec![];
        let (action, had_layer) = if let Some(old) = &before
            && let Some(prev) = old.project.workload().services.get(name)
        {
            explain(prev, spec, &mut reasons);
            if topology_changed {
                reasons.push("project network mode changed".into());
            }
            for f in &spec.files {
                if let Some(data) = old.files.get(f)
                    && next.files.get(f) != Some(data)
                {
                    reasons.push(format!("{f} changed"));
                }
            }
            if let Some(fault) = faults.get(name) {
                reasons.push(
                    match fault {
                        Fault::Missing => "process missing",
                        Fault::Exited => "process exited",
                        Fault::Uplink => "network uplink lost",
                        Fault::Finished => "job runs again",
                    }
                    .into(),
                );
            }
            if matches!(resolution, Resolution::Known(_))
                && old.images.get(name) != Some(resolution)
            {
                reasons.push("image digest changed".into());
            }
            let action = if reasons == ["replicas changed"]
                && prev.pooled()
                && spec.pooled()
                && unresolved.is_none()
            {
                Action::Scale
            } else if !reasons.is_empty() {
                Action::Replace
            } else if unresolved.is_some() {
                Action::Unknown
            } else {
                reasons.push("image and settings unchanged".into());
                Action::Keep
            };
            (action, !prev.read_only)
        } else {
            reasons.push("new service".into());
            (Action::Create, false)
        };
        let layer = match (had_layer, spec.read_only, action) {
            (false, true, _) => Layer::None,
            (false, false, _) => Layer::Create,
            (true, true, _) => Layer::Discard,
            (true, false, Action::Keep | Action::Scale) => Layer::Retain,
            (true, false, Action::Unknown) => Layer::Conditional,
            (true, false, _) => Layer::Replace,
        };
        changes.push(Change {
            service: name.clone(),
            replicas: spec.replicas,
            rolling: spec.pooled(),
            action,
            reasons,
            layer,
            unresolved,
        });
    }
    Ok(ChangePlan {
        version: VERSION,
        project: project.name().to_owned(),
        changes,
        volumes,
        blockers,
    })
}

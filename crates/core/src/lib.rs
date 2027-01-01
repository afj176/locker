//! The portable Locker format, its invariants and a deterministic execution plan.
//! No filesystem, engine, async runtime or terminal dependencies.
pub mod build;
pub mod changes;
pub mod storage;
pub use build::BuildSource;
#[cfg(feature = "inputs")]
mod compose;
#[cfg(feature = "inputs")]
pub mod ingress;
#[cfg(feature = "inputs")]
mod native;
#[cfg(feature = "inputs")]
pub use native::{Autoscale, Availability, Balance, Cluster, Resources, StoragePolicy};
#[cfg(all(test, feature = "inputs"))]
mod tests_workload;
mod workload;
pub use workload::{Bundle, VERSION, Workload};
pub mod expand;
mod lifecycle;
pub use lifecycle::{HealthCheck, Restart};
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub replicas: u16,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rolling: bool,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub egress: bool,
    #[serde(default)]
    pub isolated: bool,
    #[serde(default)]
    pub networks: BTreeMap<String, Vec<String>>,
    pub build: Option<Build>,
    #[serde(skip)]
    pub alias: Option<String>,
    pub image: String,
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub ports: Vec<Port>,
    #[serde(default)]
    pub volumes: Vec<Volume>,
    #[serde(default)]
    pub after: Vec<String>,
    #[serde(default)]
    pub wait_healthy: BTreeSet<String>,
    /// Dependencies that are jobs: each must exit with success before this
    /// service starts. Omitted when empty, so earlier releases read the rest.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub wait_completed: BTreeSet<String>,
    #[serde(default)]
    pub restart: Restart,
    pub healthcheck: Option<HealthCheck>,
    pub entrypoint: Option<Vec<String>>,
    pub working_dir: Option<String>,
    /// Optional UTF-8 files shipped in the read-only /app directory.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpus: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pids: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub target: Option<String>,
    #[serde(default)]
    pub network: BuildNetwork,
    pub context: String,
    #[serde(flatten)]
    pub source: BuildSource,
    #[serde(default)]
    pub args: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum BuildNetwork {
    #[default]
    Default,
    None,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildRequest {
    pub target: Option<String>,
    pub network: BuildNetwork,
    pub tag: String,
    #[serde(flatten)]
    pub source: BuildSource,
    pub args: BTreeMap<String, String>,
    /// Relative context paths with base64 file data, or None for directories.
    pub entries: BTreeMap<String, Option<String>>,
    pub no_cache: bool,
}
/// Maximum complete framed request retained for a live cache check.
pub const LIVE_CHECK_LIMIT: usize = 256 * 1024;
pub const CONTEXT_LIMIT: u64 = 32 * 1024 * 1024;

impl Build {
    pub fn local_tag(project: &str, service: &str) -> String {
        format!("locker-local/{project}-{service}:latest")
    }
}

pub fn local_path(path: &str) -> bool {
    let s = path.strip_prefix("./").unwrap_or(path);
    s == "."
        || (!s.is_empty()
            && !s.contains([':', '\\'])
            && !s.chars().any(char::is_control)
            && s.split('/')
                .all(|p| !matches!(p, "" | "." | "..") && !p.ends_with(['.', ' '])))
}

pub const BUNDLE_LIMIT: u64 = 2 * 1024 * 1024;
pub const PREVIEW_LIMIT: u64 = BUNDLE_LIMIT * 2;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Port {
    pub host: u16,
    pub container: u16,
}

impl TryFrom<String> for Port {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        let parse = |s: &str| {
            s.parse::<u16>()
                .ok()
                .filter(|&n| n > 0 && !s.starts_with('+'))
        };
        if let Some((host, target)) = value.split_once(':')
            && let (Some(host), Some(container)) = (parse(host), parse(target))
        {
            return Ok(Self { host, container });
        }
        Err("expected HOST:CONTAINER with TCP ports from 1 to 65535")
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Volume {
    pub name: String,
    pub target: String,
    pub read_only: bool,
}

impl Volume {
    fn valid(&self) -> bool {
        (valid_name(&self.name) || (self.bind() && local_path(&self.name)))
            && self.target.starts_with('/')
            && !self.target.contains([':', '\\'])
            && !self.target.chars().any(char::is_control)
            && !self.target[1..]
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
    }
    pub fn bind(&self) -> bool {
        self.name == "." || self.name.starts_with("./")
    }
}

impl TryFrom<String> for Volume {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        let read_only = value.ends_with(":ro");
        let spec = value
            .strip_suffix(":ro")
            .or_else(|| value.strip_suffix(":rw"))
            .unwrap_or(&value);
        let (name, target) = spec
            .split_once(':')
            .ok_or("expected NAME:/path or NAME:/path:ro")?;
        let name = if name.starts_with("./") {
            name.trim_end_matches('/')
        } else {
            name
        };
        let target = target.trim_end_matches('/');
        let volume = Self {
            name: name.to_owned(),
            target: target.to_owned(),
            read_only,
        };
        if !volume.valid() {
            return Err("use a named volume and a clean absolute path, e.g. data:/var/lib/data");
        }
        Ok(volume)
    }
}

/// Normalized workload and its derived, deterministic execution graph.
#[derive(Deserialize)]
#[serde(try_from = "Workload")]
pub struct Project {
    workload: Workload,
    expanded: Option<BTreeMap<String, Service>>,
    waves: Vec<Vec<String>>,
}

impl Project {
    pub fn workload(&self) -> &Workload {
        &self.workload
    }

    pub fn validate_execution(&self) -> Result<()> {
        if self.bridged() {
            let count = self.services().len()
                + self
                    .workload
                    .services
                    .values()
                    .filter(|s| s.pooled())
                    .map(|s| usize::from(s.replicas) + 1)
                    .sum::<usize>();
            ensure!(
                count <= 253,
                "replicas, standby addresses and service endpoints exceed the 253-address project pool"
            );
        }
        for (name, s) in &self.workload.services {
            if s.pooled() {
                ensure!(
                    s.volumes.iter().all(|v| v.read_only),
                    "[{name}] replicas and rolling updates require read-only mounts to avoid concurrent writers"
                );
            }
        }
        Ok(())
    }

    pub fn bridged(&self) -> bool {
        self.workload
            .services
            .values()
            .any(|s| s.pooled() || s.egress || s.isolated || !s.networks.is_empty())
    }
    pub fn has_binds(&self) -> bool {
        self.workload
            .services
            .values()
            .flat_map(|s| &s.volumes)
            .any(Volume::bind)
    }
}
impl TryFrom<Workload> for Project {
    type Error = anyhow::Error;
    fn try_from(mut workload: Workload) -> Result<Self> {
        ensure!(
            workload.version == VERSION,
            "unsupported workload version {}",
            workload.version
        );
        let name = &workload.name;
        let services = &mut workload.services;
        ensure!(
            valid_name(name),
            "use -p to give the project a name with 1–63 lowercase letters, digits, underscores or interior hyphens"
        );
        ensure!(
            !services.is_empty(),
            "add a service such as [web] with an image"
        );
        let mut ports = BTreeMap::new();
        // Order is meaningful for argv, but changing the declaration order
        // of independent bindings must not recreate a running service.
        let bridged = services
            .values()
            .any(|s| s.pooled() || s.egress || s.isolated || !s.networks.is_empty());
        for service in services.values_mut() {
            ensure!(service.alias.is_none(), "unexpected instance alias");
            if bridged && !service.isolated && service.networks.is_empty() {
                service.networks.insert("default".into(), Vec::new());
            }
            service.after.sort();
            service.files.sort();
            service.ports.sort_by_key(|port| port.host);
            service.volumes.sort_by(|a, b| a.target.cmp(&b.target));
            ensure!(
                !service.isolated
                    || (!service.egress && service.networks.is_empty() && service.ports.is_empty()),
                "[{name}] network_mode none cannot use networks, ports or egress"
            );
            for (net, aliases) in &mut service.networks {
                ensure!(
                    valid_name(net) && aliases.iter().all(|a| valid_name(a) && a != "localhost"),
                    "invalid network name or alias"
                );
                aliases.sort();
                aliases.dedup();
            }
            if let Some(build) = &mut service.build {
                let normalize = |path: &mut String| -> Result<()> {
                    let trimmed = path.trim_end_matches('/');
                    ensure!(
                        local_path(trimmed),
                        "build paths must stay inside the project"
                    );
                    *path = trimmed.strip_prefix("./").unwrap_or(trimmed).into();
                    Ok(())
                };
                normalize(&mut build.context)?;
                match &mut build.source {
                    BuildSource::Dockerfile(path) => normalize(path)?,
                    BuildSource::Native(stages) => {
                        ensure!(
                            build.args.is_empty(),
                            "use a stage env table for native builds"
                        );
                        build::validate_native(stages, build.target.as_deref(), build.network)?;
                    }
                }
            }
        }
        for (name, service) in services.iter() {
            service
                .validate(name)
                .with_context(|| format!("invalid service [{name}]"))?;
            for dep in &service.wait_healthy {
                ensure!(
                    service.after.contains(dep)
                        && services.get(dep).is_some_and(|s| s.healthcheck.is_some()),
                    "[{name}] requires [{dep}] in its dependencies with a healthcheck"
                );
            }
            for dep in &service.wait_completed {
                ensure!(
                    service.after.contains(dep) && !service.wait_healthy.contains(dep),
                    "[{name}] waits for [{dep}] to finish, so list it once in its dependencies"
                );
                // A job runs once. One that is restarted whenever it exits, or
                // that runs as several copies, never finishes.
                ensure!(
                    services.get(dep).is_some_and(|job| !job.pooled()
                        && matches!(job.restart, Restart::No | Restart::OnFailure(_))),
                    "[{name}] waits for [{dep}] to finish, so [{dep}] needs one replica and restart no or on-failure"
                );
            }
            for port in &service.ports {
                if let Some(other) = ports.insert(port.host, name) {
                    bail!(
                        "host port {} is requested twice by [{other}] and [{name}]",
                        port.host
                    );
                }
            }
        }
        workload.validate_networks(bridged)?;
        let mut waves = startup_order(&workload.services)?;
        let expanded = workload.expand()?;
        if let Some(members) = &expanded {
            waves = startup_order(members)?;
        }
        Ok(Self {
            workload,
            expanded,
            waves,
        })
    }
}

impl Project {
    pub fn name(&self) -> &str {
        &self.workload.name
    }
    pub fn services(&self) -> &BTreeMap<String, Service> {
        self.expanded.as_ref().unwrap_or(&self.workload.services)
    }
    pub fn logical<'a>(&'a self, instance: &'a str) -> &'a str {
        self.services()[instance]
            .alias
            .as_deref()
            .unwrap_or(instance)
    }
    pub fn waves(&self) -> &[Vec<String>] {
        &self.waves
    }

    /// Suitable for CLI/desktop previews. Never includes command arguments or env values.
    pub fn plan(&self) -> Plan<'_> {
        let steps = self
            .waves
            .iter()
            .map(|names| {
                names
                    .iter()
                    .map(|name| {
                        let svc = &self.services()[name];
                        PlannedService {
                            name,
                            service: svc.alias.as_deref().unwrap_or(name),
                            replicas: svc.replicas,
                            rolling: svc.pooled(),
                            after: &svc.after,
                            image: &svc.image,
                            ports: &svc.ports,
                            volumes: &svc.volumes,
                            env_keys: svc.env.keys().map(String::as_str).collect(),
                            files: &svc.files,
                            memory_mb: svc.memory_mb,
                            cpus: svc.cpus,
                            pids: svc.pids,
                            networks: &svc.networks,
                            read_only: svc.read_only,
                            egress: svc.egress,
                            isolated: svc.isolated,
                            build_stages: svc.build.as_ref().and_then(Build::planned_stages),
                            build_target: svc.build.as_ref().and_then(|b| b.target.as_deref()),
                            build_network: svc.build.as_ref().map(|b| b.network),
                            build: svc.build.as_ref().map(|b| b.context.as_str()),
                            restart: &svc.restart,
                            healthcheck: svc.healthcheck.is_some(),
                            wait_healthy: &svc.wait_healthy,
                            wait_completed: &svc.wait_completed,
                        }
                    })
                    .collect()
            })
            .collect();
        Plan {
            version: VERSION,
            project: self.name(),
            blockers: self
                .validate_execution()
                .err()
                .map(|e| e.to_string())
                .into_iter()
                .collect(),
            steps,
        }
    }
}

#[derive(Serialize)]
pub struct Plan<'a> {
    pub version: u16,
    pub blockers: Vec<String>,
    pub project: &'a str,
    pub steps: Vec<Vec<PlannedService<'a>>>,
}

#[derive(Serialize)]
pub struct PlannedService<'a> {
    pub service: &'a str,
    pub rolling: bool,
    pub replicas: u16,
    pub after: &'a [String],
    pub read_only: bool,
    pub egress: bool,
    pub isolated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_stages: Option<Vec<build::PlannedStage<'a>>>,
    pub build_target: Option<&'a str>,
    pub build_network: Option<BuildNetwork>,
    pub networks: &'a BTreeMap<String, Vec<String>>,
    pub build: Option<&'a str>,
    pub restart: &'a Restart,
    pub healthcheck: bool,
    pub wait_healthy: &'a BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub wait_completed: &'a BTreeSet<String>,
    pub name: &'a str,
    pub image: &'a str,
    pub ports: &'a [Port],
    pub volumes: &'a [Volume],
    pub env_keys: Vec<&'a str>,
    pub files: &'a [String],
    pub memory_mb: Option<u32>,
    pub cpus: Option<f64>,
    pub pids: Option<u32>,
}

pub fn valid_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'))
}

pub(crate) fn valid_image(image: &str) -> bool {
    !image.is_empty()
        && !image.starts_with(['-', '/', '.'])
        && !image.ends_with([':', '@', '/'])
        && !image.contains("://")
        && image
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._/-:@[]".contains(&b))
}

impl Service {
    pub fn pooled(&self) -> bool {
        self.replicas > 1 || self.rolling
    }
    fn validate(&self, name: &str) -> Result<()> {
        ensure!(
            valid_name(name),
            "names must be 1–63 lowercase letters, digits, underscores or interior hyphens"
        );
        ensure!(
            valid_image(&self.image),
            "expected an image reference, e.g. nginx:alpine"
        );
        ensure!(
            (1..=64).contains(&self.replicas),
            "replicas must be between 1 and 64"
        );
        ensure!(
            self.ports.iter().all(|p| p.host > 0 && p.container > 0),
            "ports must be positive"
        );
        for (key, value) in &self.env {
            ensure!(
                !key.is_empty()
                    && !key.as_bytes()[0].is_ascii_digit()
                    && key.bytes().all(|c| c == b'_' || c.is_ascii_alphanumeric()),
                "invalid environment key"
            );
            ensure!(!value.contains('\0'), "NUL in environment value for {key}");
        }
        ensure!(
            !self
                .command
                .iter()
                .chain(self.entrypoint.iter().flatten())
                .any(|arg| arg.contains('\0')),
            "NUL in command"
        );
        ensure!(
            self.working_dir
                .as_ref()
                .is_none_or(|p| p.starts_with('/') && !p.contains('\0')),
            "working_dir must be absolute"
        );
        if let Some(check) = &self.healthcheck {
            check.validate()?;
        }
        ensure!(
            self.memory_mb.is_none_or(|n| (8..=1_048_576).contains(&n)),
            "memory_mb must be between 8 and 1048576"
        );
        ensure!(
            self.cpus.is_none_or(|n| (0.01..=256.0).contains(&n)),
            "cpus must be between 0.01 and 256"
        );
        ensure!(
            self.pids.is_none_or(|n| (4..=1_000_000).contains(&n)),
            "pids must be between 4 and 1000000"
        );
        let mut files = BTreeSet::new();
        for file in &self.files {
            ensure!(
                files.insert(file)
                    && (1..=128).contains(&file.len())
                    && !file.starts_with('.')
                    && !file.ends_with('.')
                    && file
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c)),
                "files must be unique filenames in the project directory"
            );
        }
        let mut targets = BTreeSet::new();
        for volume in &self.volumes {
            ensure!(volume.valid(), "invalid volume name or target");
            let first = volume.target[1..].split('/').next().unwrap();
            ensure!(
                !matches!(first, "proc" | "dev" | "sys" | "tmp" | "etc")
                    && (first != "app" || self.files.is_empty()),
                "reserved volume target {}",
                volume.target
            );
            ensure!(
                targets.insert(volume.target.as_str()),
                "duplicate mount target {}",
                volume.target
            );
        }
        for target in &targets {
            let prefix = format!("{target}/");
            ensure!(
                !targets
                    .range(prefix.as_str()..)
                    .next()
                    .is_some_and(|p| p.starts_with(&prefix)),
                "nested volume targets are not supported"
            );
        }
        Ok(())
    }
}

// Kahn's algorithm, retaining independent services in the same batch.
fn startup_order(services: &BTreeMap<String, Service>) -> Result<Vec<Vec<String>>> {
    let mut remaining = BTreeMap::new();
    let mut dependents = BTreeMap::<&str, Vec<&str>>::new();
    let mut ready = BTreeSet::new();
    for (name, service) in services {
        let mut deps = BTreeSet::new();
        for dep in &service.after {
            ensure!(
                services.contains_key(dep),
                "[{name}] needs missing service [{dep}]"
            );
            ensure!(deps.insert(dep), "[{name}] declares [{dep}] twice in after");
            dependents.entry(dep).or_default().push(name);
        }
        if deps.is_empty() {
            ready.insert(name.as_str());
        }
        remaining.insert(name.as_str(), deps.len());
    }
    let mut waves = vec![];
    while !ready.is_empty() {
        let batch = std::mem::take(&mut ready);
        for &parent in &batch {
            for &child in dependents.get(parent).into_iter().flatten() {
                let n = remaining.get_mut(child).unwrap();
                *n -= 1;
                if *n == 0 {
                    ready.insert(child);
                }
            }
        }
        waves.push(batch.into_iter().map(str::to_owned).collect());
    }
    let blocked: Vec<_> = remaining
        .into_iter()
        .filter_map(|(k, v)| (v != 0).then_some(k))
        .collect();
    ensure!(
        blocked.is_empty(),
        "dependency cycle blocks {}",
        blocked.join(", ")
    );
    Ok(waves)
}

#[cfg(all(test, feature = "inputs"))]
mod tests {
    use super::*;

    #[test]
    fn plans_parallel_work_in_dependency_order() {
        let p = Project::parse(
            "box",
            r#"
            [web]
            image = "ghcr.io/org/web:1"
            after = ["cache", "db"]
            ports = ["8000:80"]
            [db]
            image = "db"
            volumes = ["data:/var/lib/db:ro"]
            [cache]
            image = "redis"
        "#,
        )
        .unwrap();
        assert_eq!(p.waves(), &[vec!["cache", "db"], vec!["web"]]);
        assert!(p.services()["db"].volumes[0].read_only);
        assert_eq!(
            p.plan().steps[1][0].ports[0],
            Port {
                host: 8000,
                container: 80
            }
        );
    }

    #[test]
    fn root_mode_is_independent_of_volume_mode() {
        let toml = Project::parse(
            "demo",
            "[app]\nimage='alpine'\nread_only=true\nvolumes=['state:/data']",
        )
        .unwrap();
        let compose=Project::from_compose("services: {app: {image: alpine, read_only: true, volumes: ['state:/data']}}\nvolumes: {state: {}}",None,"demo").unwrap();
        for project in [toml, compose] {
            let plan = project.plan();
            assert!(plan.steps[0][0].read_only);
            assert!(!plan.steps[0][0].volumes[0].read_only);
        }
        assert!(
            !Project::parse("demo", "[app]\nimage='alpine'")
                .unwrap()
                .services()["app"]
                .read_only
        );
    }

    #[test]
    fn rejects_typos_collisions_and_invalid_inputs() {
        for extra in [
            "port = ['80:80']",
            "ports = ['0:80']",
            "ports = ['80:65536']",
            "ports = ['9000:80','9000:90']",
            "after = ['web']",
            "after = ['missing']",
            "volumes = ['../:/etc']",
            "volumes = ['data:/var/../etc']",
            "volumes = ['data:/db','other:/db']",
            "env = { '1PORT' = 'val' }",
            "after = ['db']\n[db]\nimage='db'\nafter=['web']",
            "ports = ['1234:80']\n[db]\nimage='db'\nports=['1234:81']",
            "ports = ['1234:80']\n[db]\nimage='db'\nports=['1235:80']",
            "volumes = ['a:/db/child', 'b:/db-other', 'c:/db']",
        ] {
            assert!(
                Project::parse("box", &format!("[web]\nimage='web'\n{extra}")).is_err(),
                "{extra}"
            );
        }
        for bad in [
            "",
            "[web]",
            "[Web]\nimage='nginx'",
            "[x]\nimage='https://example.org'",
        ] {
            assert!(Project::parse("box", bad).is_err());
        }
    }
}

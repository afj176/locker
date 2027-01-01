//! The locker.toml adapter. File conveniences stay out of the runtime protocol.
use super::build::{BuildSource, CopySpec, Stage, Step};
use super::{
    Build, BuildNetwork, HealthCheck, Port, Project, Restart, Service, Volume, Workload,
    lifecycle::deserialize_health,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Replicated,
    Global,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Native {
    mode: Mode,
    image: Option<String>,
    build: Option<toml::Value>,
    replicas: Option<u16>,
    rolling: bool,
    command: Vec<String>,
    entrypoint: Option<Vec<String>>,
    working_dir: Option<String>,
    env: BTreeMap<String, String>,
    files: Vec<String>,
    ports: Vec<String>,
    volumes: Vec<String>,
    read_only: bool,
    egress: bool,
    isolated: bool,
    networks: BTreeMap<String, Vec<String>>,
    after: Vec<String>,
    wait_healthy: BTreeSet<String>,
    wait_completed: BTreeSet<String>,
    restart: Option<Restart>,
    #[serde(default, deserialize_with = "deserialize_health")]
    healthcheck: Option<HealthCheck>,
    memory_mb: Option<u32>,
    cpus: Option<f64>,
    pids: Option<u32>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Options {
    context: Option<String>,
    dockerfile: Option<String>,
    target: Option<String>,
    network: BuildNetwork,
    args: BTreeMap<String, String>,
    stages: Option<Vec<StageTable>>,
    from: Option<String>,
    workdir: Option<String>,
    env: Option<BTreeMap<String, String>>,
    steps: Option<Vec<Operation>>,
    command: Option<Vec<String>>,
    entrypoint: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StageTable {
    name: String,
    from: String,
    workdir: Option<String>,
    env: Option<BTreeMap<String, String>>,
    steps: Option<Vec<Operation>>,
    command: Option<Vec<String>>,
    entrypoint: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Strings {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Operation {
    run: Option<Strings>,
    network: Option<BuildNetwork>,
    copy: Option<Strings>,
    to: Option<String>,
    from: Option<String>,
    mode: Option<String>,
}

impl Operation {
    fn lower(self, network: BuildNetwork) -> Result<Step> {
        match (self.run, self.copy) {
            (Some(cmd), None) => {
                ensure!(
                    self.to.is_none() && self.from.is_none() && self.mode.is_none(),
                    "run cannot have copy options"
                );
                let argv = match cmd {
                    Strings::One(script) => {
                        ensure!(!script.trim().is_empty(), "empty run script");
                        vec!["/bin/sh".into(), "-c".into(), script]
                    }
                    Strings::Many(args) => args,
                };
                Ok(Step::Run {
                    argv,
                    network: self.network.unwrap_or(network),
                })
            }
            (None, Some(file)) => {
                ensure!(self.network.is_none(), "copy cannot set a network");
                let mut sources = match file {
                    Strings::One(path) => vec![path],
                    Strings::Many(paths) => paths,
                };
                if self.from.is_none() {
                    for path in &mut sources {
                        let p = path.trim_end_matches('/');
                        ensure!(super::local_path(p), "copy source must stay inside context");
                        *path = p.strip_prefix("./").unwrap_or(p).to_owned();
                    }
                }
                let mode = self
                    .mode
                    .map(|n| u32::from_str_radix(&n, 8))
                    .transpose()
                    .context("copy mode must be octal")?;
                Ok(Step::Copy(CopySpec {
                    sources,
                    from: self.from,
                    destination: self.to.unwrap_or_else(|| "./".into()),
                    mode,
                }))
            }
            _ => bail!("each build step needs exactly one of copy or run"),
        }
    }
}

impl StageTable {
    fn lower(self, network: BuildNetwork) -> Result<Stage> {
        let mut steps = vec![];
        if let Some(dir) = self.workdir {
            steps.push(Step::Workdir(dir));
        }
        if let Some(env) = self.env {
            steps.push(Step::Env(env.into_iter().collect()));
        }
        for (i, step) in self.steps.unwrap_or_default().into_iter().enumerate() {
            steps.push(
                step.lower(network)
                    .with_context(|| format!("stage {} step {}", self.name, i + 1))?,
            );
        }
        if let Some(args) = self.entrypoint {
            steps.push(Step::Entrypoint(args));
        }
        if let Some(args) = self.command {
            steps.push(Step::Command(args));
        }
        Ok(Stage {
            name: self.name,
            base: self.from,
            steps,
        })
    }
}

fn recipe(value: toml::Value) -> Result<Build> {
    let opts: Options = match value {
        toml::Value::String(dir) => Options {
            context: Some(dir),
            ..Default::default()
        },
        other => other
            .try_into()
            .map_err(|e: toml::de::Error| anyhow::anyhow!("invalid build: {}", e.message()))?,
    };
    let inline = opts.from.is_some()
        || opts.workdir.is_some()
        || opts.env.is_some()
        || opts.steps.is_some()
        || opts.command.is_some()
        || opts.entrypoint.is_some();
    let source = if inline || opts.stages.is_some() {
        ensure!(
            opts.dockerfile.is_none() && opts.args.is_empty(),
            "native builds cannot specify dockerfile or args"
        );
        let stages = if let Some(stages) = opts.stages {
            ensure!(
                !inline,
                "put from, workdir, env, steps and commands inside each stage"
            );
            stages
        } else {
            vec![StageTable {
                name: "main".into(),
                from: opts.from.context("native build needs from")?,
                workdir: opts.workdir,
                env: opts.env,
                steps: opts.steps,
                command: opts.command,
                entrypoint: opts.entrypoint,
            }]
        };
        BuildSource::Native(
            stages
                .into_iter()
                .map(|s| s.lower(opts.network))
                .collect::<Result<_>>()?,
        )
    } else {
        BuildSource::Dockerfile(opts.dockerfile.unwrap_or_else(|| "Dockerfile".into()))
    };
    Ok(Build {
        context: opts.context.unwrap_or_else(|| ".".into()),
        source,
        target: opts.target,
        network: opts.network,
        args: opts.args,
    })
}

impl Native {
    fn translate(mut self, project: &str, name: &str) -> Result<Service> {
        let image = self
            .image
            .or_else(|| self.build.as_ref().map(|_| Build::local_tag(project, name)))
            .context("expected image or build")?;
        // A readiness dependency is also a startup dependency.
        for dep in self.wait_healthy.iter().chain(&self.wait_completed) {
            if !self.after.contains(dep) {
                self.after.push(dep.clone());
            }
        }
        Ok(Service {
            image,
            build: self.build.map(recipe).transpose()?,
            replicas: self.replicas.unwrap_or(1),
            rolling: self.rolling,
            command: self.command,
            entrypoint: self.entrypoint,
            working_dir: self.working_dir,
            env: self.env,
            files: self.files,
            read_only: self.read_only,
            ports: self
                .ports
                .into_iter()
                .map(Port::try_from)
                .collect::<Result<_, _>>()
                .map_err(anyhow::Error::msg)?,
            volumes: self
                .volumes
                .into_iter()
                .map(Volume::try_from)
                .collect::<Result<_, _>>()
                .map_err(anyhow::Error::msg)?,
            egress: self.egress,
            isolated: self.isolated,
            networks: self.networks,
            after: self.after,
            wait_healthy: self.wait_healthy,
            wait_completed: self.wait_completed,
            restart: self
                .restart
                .unwrap_or(if self.rolling || self.replicas.unwrap_or(1) > 1 {
                    Restart::Always
                } else {
                    Restart::No
                }),
            healthcheck: self.healthcheck,
            memory_mb: self.memory_mb,
            cpus: self.cpus,
            pids: self.pids,
            alias: None,
        })
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Resources {
    pub cpu_millis: Option<u32>,
    pub memory_mb: Option<u32>,
    pub labels: BTreeSet<String>,
}

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Protection {
    #[serde(default = "default_retention")]
    pub keep: usize,
    pub backup_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_seconds: Option<u64>,
}
fn default_retention() -> usize {
    3
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StoragePolicy {
    pub replicas: Option<usize>,
    pub compression: bool,
    pub gc_seconds: u64,
    pub batch_kib: u32,
    pub checkpoint_entries: usize,
    pub min_free_mib: u64,
    pub prefer_local: bool,
    pub scrub_seconds: u64,
    pub scrub_batch: usize,
    pub adaptive_scrub: bool,
    pub repair_mib_per_sec: u32,
    pub write_hedge_ms: u64,
    pub adaptive_recovery: bool,
    pub write_target_us: u64,
    pub failover_ms: u64,
    pub adaptive_failover: bool,
    pub predictive_standbys: bool,
    pub warm_standbys: usize,
    pub write_retry_ms: u64,
    pub recovery_min_mib_per_sec: Option<u32>,
    pub pressure_gc_seconds: u64,
    pub resume_free_mib: Option<u64>,
}
impl Default for StoragePolicy {
    fn default() -> Self {
        Self {
            replicas: None,
            compression: true,
            gc_seconds: 300,
            batch_kib: 1024,
            checkpoint_entries: 512,
            min_free_mib: 0,
            prefer_local: true,
            scrub_seconds: 300,
            scrub_batch: 32,
            adaptive_scrub: true,
            repair_mib_per_sec: 32,
            write_hedge_ms: 12,
            adaptive_recovery: true,
            write_target_us: 2000,
            failover_ms: 3000,
            adaptive_failover: false,
            predictive_standbys: false,
            warm_standbys: 0,
            write_retry_ms: 9000,
            recovery_min_mib_per_sec: None,
            pressure_gc_seconds: 10,
            resume_free_mib: None,
        }
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageNode {
    pub domain: Option<String>,
    pub priority: u16,
    pub capacity_mib: Option<u64>,
}

/// Only the explicit local chaos command consumes this test plan.
#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chaos {
    pub scenarios: Vec<String>,
    pub load_seconds: u64,
    pub max_failover_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_file: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Balance {
    #[default]
    RoundRobin,
    LeastConnections,
    Adaptive,
}

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Autoscale {
    pub min: u16,
    pub max: u16,
    pub target_connections: u16,
    pub scale_up_seconds: u64,
    pub scale_down_seconds: u64,
}

/// Local application test plan, excluded from deployed revisions.
#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Availability {
    pub service: String,
    pub path: String,
    pub next_release: String,
    pub connections: u16,
    pub hold_seconds: u64,
    pub timeout_ms: u64,
}

/// Bare node names use SSH. A peer map selects native voting nodes.
#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cluster {
    pub nodes: BTreeMap<String, u16>,
    /// Logical service names. Individual node assignments live in the Raft revision.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub global: BTreeSet<String>,
    #[serde(default)]
    pub peers: BTreeMap<String, std::net::SocketAddr>,
    #[serde(default)]
    pub capacity: BTreeMap<String, Resources>,
    #[serde(default)]
    pub requests: BTreeMap<String, Resources>,
    #[serde(default)]
    pub storage_policy: StoragePolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chaos: Option<Chaos>,
    #[serde(default)]
    pub balance: Balance,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ingress: Option<crate::ingress::Ingress>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub autoscale: BTreeMap<String, Autoscale>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability: Option<Availability>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub storage_nodes: BTreeMap<String, StorageNode>,
    /// Per-volume limits in KiB for replicated native volumes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub storage: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub protection: BTreeMap<String, Protection>,
}

impl Cluster {
    pub fn reservation(&self, service: &str, s: &Service) -> (Resources, u32, u32) {
        let req = self.requests.get(service).cloned().unwrap_or_default();
        let cpu = req
            .cpu_millis
            .or_else(|| s.cpus.map(|n| (n * 1000.).ceil() as u32))
            .unwrap_or(100);
        let ram = req.memory_mb.or(s.memory_mb).unwrap_or(16);
        (req, cpu, ram)
    }

    // Include offline members here so a rejoin cannot exceed a project limit.
    fn global_count(&self, name: &str, s: &Service) -> usize {
        let (req, cpu, ram) = self.reservation(name, s);
        self.nodes
            .keys()
            .filter(|n| {
                let cap = self.capacity.get(*n).cloned().unwrap_or_default();
                req.labels.is_subset(&cap.labels)
                    && cap.cpu_millis.is_none_or(|n| cpu <= n)
                    && cap.memory_mb.is_none_or(|n| ram <= n)
            })
            .count()
    }

    pub fn validate(&self, project: &Project) -> Result<()> {
        ensure!(
            (1..=32).contains(&self.nodes.len()),
            "configure 1–32 cluster nodes"
        );
        for (node, slots) in &self.nodes {
            ensure!(
                super::valid_name(node) && !node.starts_with('_'),
                "invalid node name {node:?}"
            );
            ensure!((1..=64).contains(slots), "expected 1–64 slots for {node}");
        }
        ensure!(
            !self.peers.is_empty()
                || (self.balance == Balance::RoundRobin
                    && self.autoscale.is_empty()
                    && self.availability.is_none()),
            "traffic policies require native cluster.peers"
        );
        if let Some(edge) = &self.ingress {
            ensure!(
                !self.peers.is_empty(),
                "ingress requires native cluster.peers"
            );
            edge.validate(project)?;
            ensure!(
                edge.http
                    .iter()
                    .chain(&edge.https)
                    .chain(edge.gateways.values())
                    .all(|a| !self.peers.values().any(|p| p.port() == a.port())),
                "ingress port conflicts with a peer"
            );
        }
        let mut total = project.services().len();
        for name in &self.global {
            let s = project
                .workload()
                .services
                .get(name)
                .context("unknown global service")?;
            ensure!(
                !self.peers.is_empty(),
                "[{name}] global mode requires native cluster.peers"
            );
            ensure!(
                s.replicas == 1 && !self.autoscale.contains_key(name),
                "[{name}] global services cannot use replicas or autoscaling"
            );
            ensure!(
                s.volumes.is_empty(),
                "[{name}] global services cannot share a single-writer volume"
            );
            total = total - 1 + self.global_count(name, s);
        }
        let mut max_total = total;
        for (name, a) in &self.autoscale {
            let svc = project
                .workload()
                .services
                .get(name)
                .with_context(|| format!("unknown autoscale service {name}"))?;
            ensure!(
                a.min >= 1
                    && a.max <= 64
                    && a.min < a.max
                    && (a.min..=a.max).contains(&svc.replicas)
                    && (1..=4096).contains(&a.target_connections)
                    && (1..=300).contains(&a.scale_up_seconds)
                    && (1..=3600).contains(&a.scale_down_seconds),
                "autoscale.{name} requires 1 <= min < max <= 64, replicas in range, target_connections 1..4096, scale_up_seconds 1..300 and scale_down_seconds 1..3600"
            );
            ensure!(
                svc.volumes.is_empty() && !svc.ports.is_empty() && svc.healthcheck.is_some(),
                "autoscale.{name} requires a stateless published service with a healthcheck"
            );
            max_total += usize::from(a.max - svc.replicas);
        }
        ensure!(max_total <= 64, "autoscaling would exceed 64 replicas");
        if let Some(a) = &self.availability {
            ensure!(
                self.autoscale.contains_key(&a.service)
                    && super::valid_name(&a.next_release)
                    && a.path.starts_with('/')
                    && a.path.len() <= 512
                    && a.path.bytes().all(|b| b.is_ascii_graphic())
                    && (1..=64).contains(&a.connections)
                    && (1..=120).contains(&a.hold_seconds)
                    && (100..=30000).contains(&a.timeout_ms),
                "invalid cluster.availability service, path, release, concurrency or timing"
            );
        }
        let p = self.storage_policy;
        ensure!(
            !p.predictive_standbys || p.warm_standbys > 0,
            "predictive_standbys requires warm_standbys"
        );
        if let Some(plan) = &self.chaos {
            ensure!(
                (1..=12).contains(&plan.scenarios.len())
                    && (1..=60).contains(&plan.load_seconds)
                    && (100..=30000).contains(&plan.max_failover_ms),
                "cluster.chaos needs 1..12 scenarios, load_seconds 1..60 and max_failover_ms 100..30000"
            );
            ensure!(
                plan.probe_file.as_deref().is_none_or(super::valid_name),
                "expected a root-level chaos probe filename"
            );
            for case in &plan.scenarios {
                ensure!(
                    matches!(
                        case.as_str(),
                        "jitter" | "partition" | "writer" | "cascade" | "leader_writer"
                    ),
                    "unknown chaos scenario {case:?}"
                );
            }
        }
        ensure!(
            matches!(p.batch_kib, 128 | 256 | 512 | 1024)
                && (2..=86400).contains(&p.gc_seconds)
                && p.replicas
                    .is_none_or(|n| (2..=self.peers.len()).contains(&n))
                && (!self.storage.is_empty() || p == StoragePolicy::default()),
            "cluster.storage_policy needs storage, batch_kib of 128/256/512/1024, gc_seconds 2..86400 and replicas 2..voter count"
        );
        ensure!(
            (64..=2048).contains(&p.checkpoint_entries),
            "checkpoint_entries must be 64..2048"
        );
        ensure!(
            p.min_free_mib == 0 || p.replicas.is_some(),
            "min_free_mib requires an explicit replica count"
        );
        ensure!(
            (2..=86400).contains(&p.scrub_seconds)
                && (1..=128).contains(&p.scrub_batch)
                && (2..=3600).contains(&p.pressure_gc_seconds),
            "scrub_seconds must be 2..86400, scrub_batch 1..128 and pressure_gc_seconds 2..3600"
        );
        ensure!(
            p.repair_mib_per_sec <= 4096 && p.write_hedge_ms <= 1000,
            "repair_mib_per_sec must be 0..4096 and write_hedge_ms 0..1000"
        );
        ensure!(
            (300..=3000).contains(&p.failover_ms),
            "failover_ms must be 300..3000"
        );
        ensure!(
            p.warm_standbys == 0
                || (p.warm_standbys < self.peers.len()
                    && p.warm_standbys <= 4
                    && !self.storage.is_empty()),
            "warm_standbys needs native storage and 0..4 standby nodes, fewer than the voter count"
        );
        ensure!(
            (2 * p.failover_ms..=10000).contains(&p.write_retry_ms),
            "write_retry_ms must be at least twice failover_ms and no more than 10000"
        );
        ensure!(
            (100..=1_000_000).contains(&p.write_target_us),
            "write_target_us must be 100..1000000"
        );
        ensure!(
            p.recovery_min_mib_per_sec
                .is_none_or(|v| p.adaptive_recovery && v > 0 && v <= p.repair_mib_per_sec),
            "recovery_min_mib_per_sec requires adaptive_recovery and a value from 1 through repair_mib_per_sec"
        );
        ensure!(
            p.resume_free_mib
                .is_none_or(|v| p.min_free_mib > 0 && v > p.min_free_mib),
            "resume_free_mib requires a positive min_free_mib and must exceed it"
        );
        for (n, storage) in &self.storage_nodes {
            ensure!(
                storage
                    .capacity_mib
                    .is_none_or(|m| m > 0 && p.min_free_mib > 0),
                "storage_nodes.{n}.capacity_mib needs a positive value and min_free_mib"
            );
            ensure!(
                self.peers.contains_key(n)
                    && !self.storage.is_empty()
                    && storage.domain.as_deref().is_none_or(super::valid_name),
                "storage_nodes.{n} needs a native storage peer and valid domain"
            );
        }
        for (n, policy) in &self.protection {
            ensure!(
                self.storage.contains_key(n)
                    && (1..=16).contains(&policy.keep)
                    && policy
                        .every_seconds
                        .is_none_or(|s| (2..=31_536_000).contains(&s))
                    && !policy.backup_dir.is_empty()
                    && policy
                        .backup_dir
                        .split('/')
                        .all(|p| !matches!(p, "" | "." | "..")
                            && p.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))),
                "[cluster.protection.{n}] specify a declared volume, keep=1..16, optional every_seconds=2..31536000 and a project-relative backup_dir"
            );
        }
        if self.peers.is_empty() {
            ensure!(
                self.capacity.is_empty() && self.requests.is_empty() && self.storage.is_empty(),
                "storage and resource reservations require native cluster.peers"
            );
        } else {
            ensure!(
                self.peers.len() >= 3 && self.peers.keys().eq(self.nodes.keys()),
                "native clusters require 3–32 peers matching cluster.nodes"
            );
            ensure!(!self.nodes.contains_key("operator"), "operator is reserved");
            for (name, s) in &project.workload().services {
                ensure!(
                    name != "localhost",
                    "localhost is reserved in native discovery"
                );
                for port in &s.ports {
                    ensure!(
                        !self.peers.values().any(|a| a.port() == port.host),
                        "published port {} conflicts with a native peer",
                        port.host
                    );
                }
            }
            ensure!(
                self.peers.values().collect::<BTreeSet<_>>().len() == self.peers.len()
                    && self.peers.values().all(|a| a.port() != 0
                        && !a.ip().is_unspecified()
                        && !a.ip().is_multicast()),
                "expected unique peer IP:port addresses"
            );
            ensure!(
                self.capacity.keys().all(|k| self.nodes.contains_key(k))
                    && self
                        .requests
                        .keys()
                        .all(|k| project.workload().services.contains_key(k)),
                "unknown capacity node or service request"
            );
            for r in self.capacity.values().chain(self.requests.values()) {
                ensure!(
                    r.cpu_millis != Some(0)
                        && r.memory_mb != Some(0)
                        && r.labels.iter().all(|l| super::valid_name(l)),
                    "invalid resource budget or label"
                );
            }
            ensure!(
                project
                    .workload()
                    .services
                    .values()
                    .map(|s| s.ports.len())
                    .sum::<usize>()
                    <= 64,
                "use at most 64 native service ports"
            );
        }
        ensure!(
            total <= 64,
            "cluster projects support up to 64 replicas in total"
        );
        ensure!(
            total <= self.nodes.values().copied().sum::<u16>() as usize,
            "insufficient cluster slots for {total} replicas"
        );
        ensure!(
            self.storage.len() <= 16
                && self
                    .storage
                    .iter()
                    .all(|(n, k)| super::valid_name(n) && (1..=super::storage::MAX_KIB).contains(k))
                && self.storage.values().sum::<u32>() <= super::storage::MAX_KIB
                && self
                    .storage
                    .values()
                    .map(|k| super::storage::page_budget(*k as usize * 1024))
                    .sum::<usize>()
                    <= super::storage::MAX_PAGES,
            "cluster.storage allows up to 16 named volumes, 2097152 KiB and 65536 reserved blocks total"
        );
        let mut writers = BTreeSet::new();
        for (name, svc) in &project.workload().services {
            ensure!(
                svc.build.is_none(),
                "[{name}] cluster replicas require a prebuilt image"
            );
            if !svc.volumes.is_empty() {
                ensure!(
                    !self.peers.is_empty()
                        && svc.volumes.len() == 1
                        && svc.replicas == 1
                        && !svc.rolling,
                    "[{name}] a native stateful service needs one replica, one named volume and rolling disabled"
                );
                let v = &svc.volumes[0];
                ensure!(
                    !v.bind() && !v.read_only && self.storage.contains_key(&v.name),
                    "[{name}] declare the writable named volume in cluster.storage (KiB)"
                );
                ensure!(
                    writers.insert(&v.name),
                    "only one service may own volume {}",
                    v.name
                );
            }
            ensure!(
                (svc.after.is_empty() || !self.peers.is_empty())
                    && svc
                        .networks
                        .iter()
                        .all(|(net, aliases)| net == "default" && aliases.is_empty()),
                "[{name}] use native peers for dependencies. Custom cluster networks are unsupported"
            );
            ensure!(
                svc.wait_completed.is_empty(),
                "[{name}] a cluster service cannot wait for a job to finish"
            );
            ensure!(
                svc.ports.len() <= 16,
                "[{name}] use at most 16 published ports"
            );
            ensure!(
                !svc.env.contains_key("LOCKER_NODE") && !svc.env.contains_key("LOCKER_REPLICA"),
                "[{name}] LOCKER_NODE and LOCKER_REPLICA are supplied by the cluster"
            );
        }
        Ok(())
    }
}

impl Project {
    /// Parse the placement envelope separately from the portable workload.
    /// A plain service called "cluster" is still a valid local service.
    pub fn parse_document(name: &str, input: &str) -> Result<(Self, Option<Cluster>)> {
        if input.contains("cluster")
            && let Ok(mut table) = toml::from_str::<toml::Table>(input)
            && table.get("cluster").and_then(|v| v.get("nodes")).is_some()
        {
            let mut cluster: Cluster =
                table
                    .remove("cluster")
                    .unwrap()
                    .try_into()
                    .map_err(|e: toml::de::Error| {
                        anyhow::anyhow!("invalid cluster: {}", e.message())
                    })?;
            ensure!(
                cluster.global.is_empty(),
                "set mode = \"global\" on the service"
            );
            let mut definitions: BTreeMap<String, Native> = toml::Value::Table(table)
                .try_into()
                .map_err(|e: toml::de::Error| {
                    anyhow::anyhow!("invalid service: {}", e.message())
                })?;
            for (key, definition) in &mut definitions {
                if std::mem::take(&mut definition.mode) == Mode::Global {
                    ensure!(
                        definition.replicas.is_none(),
                        "[{key}] global mode sets one replica per eligible node. Omit replicas"
                    );
                    cluster.global.insert(key.clone());
                }
            }
            let project = Self::from_native(name, definitions)?;
            cluster.validate(&project)?;
            return Ok((project, Some(cluster)));
        }
        Ok((Self::parse(name, input)?, None))
    }

    pub fn parse(name: &str, input: &str) -> Result<Self> {
        let definitions: BTreeMap<String, Native> = toml::from_str(input).map_err(|err| {
            // Don't echo source lines containing environment values.
            let line = err
                .span()
                .map(|s| input[..s.start].bytes().filter(|&b| b == b'\n').count() + 1);
            anyhow::anyhow!(
                "invalid Locker file{}: {}",
                line.map(|n| format!(" on line {n}")).unwrap_or_default(),
                err.message()
            )
        })?;
        Self::from_native(name, definitions)
    }

    fn from_native(name: &str, definitions: BTreeMap<String, Native>) -> Result<Self> {
        let mut services = BTreeMap::new();
        for (key, def) in definitions {
            ensure!(
                def.mode != Mode::Global,
                "[{key}] global mode requires native cluster.peers"
            );
            let service = def
                .translate(name, &key)
                .with_context(|| format!("invalid service [{key}]"))?;
            services.insert(key, service);
        }
        Workload::new(name, services).try_into()
    }
}

//! Deliberately narrow local execution of image-based Compose and stack files.
//! Any directive we can't honour is a hard error, never a silent downgrade.
use super::{Build, BuildNetwork, HealthCheck, Restart, lifecycle::deserialize_health};
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, de::IgnoredAny};
use serde_yaml_ng::{Mapping, Value};

use super::{Port, Project, Service, Volume, Workload, valid_name};

/// Service keys Compose knows and Locker refuses, with what Locker does.
/// Anything else it cannot read is reported as an unknown key.
const REFUSED: &[(&[&str], &str)] = &[
    (
        &["cap_add", "devices", "device_cgroup_rules", "gpus"],
        "Containers run without Linux capabilities or host devices",
    ),
    (
        &[
            "sysctls",
            "ulimits",
            "shm_size",
            "ipc",
            "pid",
            "uts",
            "cgroup",
            "cgroup_parent",
            "userns_mode",
            "runtime",
            "isolation",
        ],
        "Locker sets up each container's isolation itself",
    ),
    (
        &[
            "cpu_shares",
            "cpu_quota",
            "cpu_period",
            "cpuset",
            "mem_reservation",
            "memswap_limit",
            "mem_swappiness",
            "oom_kill_disable",
            "oom_score_adj",
            "blkio_config",
            "storage_opt",
        ],
        "Locker limits memory, CPUs and process count with mem_limit, cpus and pids_limit",
    ),
    (
        &["hostname", "domainname", "mac_address"],
        "Each container's hostname is its service name",
    ),
    (
        &["extra_hosts", "dns", "dns_search", "dns_opt"],
        "Locker writes each container's hosts file and resolver",
    ),
    (
        &["links", "external_links"],
        "Services on the same network already reach each other by name",
    ),
    (&["volumes_from"], "List the volumes on each service"),
    (
        &["logging"],
        "Locker keeps each service's output itself. Read it with locker logs",
    ),
    (
        &["secrets", "configs"],
        "Mount a file from the project folder read-only instead",
    ),
    (
        &["tmpfs"],
        "Each container already has a private in-memory /tmp",
    ),
    (
        &["stop_signal", "stop_grace_period"],
        "Locker stops a service with SIGTERM and waits four seconds",
    ),
    (&["pull_policy"], "Choose with --pull on the command line"),
    (&["extends"], "Merge files with more than one -f instead"),
    (&["develop"], "Locker does not watch files"),
    (
        &["group_add"],
        "Every container runs as user and group 1000",
    ),
];

/// The same for sections at the top of the file.
const REFUSED_SECTIONS: &[(&str, &str)] = &[
    (
        "secrets",
        "Mount a file from the project folder read-only instead",
    ),
    (
        "configs",
        "Mount a file from the project folder read-only instead",
    ),
    ("include", "Name each file with -f instead"),
];

/// Keys that start with `x-` are the author's own. Compose ignores them.
fn extensions(map: &mut Mapping) {
    map.retain(|key, _| !key.as_str().is_some_and(|key| key.starts_with("x-")));
}

/// Drop what Compose itself ignores and name what Locker refuses, before the
/// strict reading below turns every other surprise into an unknown key.
fn admit(doc: &mut Value) -> Result<()> {
    let root = doc
        .as_mapping_mut()
        .context("expected settings at the top of the file")?;
    extensions(root);
    for (section, instead) in REFUSED_SECTIONS {
        ensure!(
            !root.contains_key(*section),
            "Locker does not support the {section} section. {instead}"
        );
    }
    for section in ["networks", "volumes"] {
        for (_, item) in root
            .get_mut(section)
            .and_then(Value::as_mapping_mut)
            .into_iter()
            .flatten()
        {
            if let Some(item) = item.as_mapping_mut() {
                extensions(item);
            }
        }
    }
    for (name, service) in root
        .get_mut("services")
        .and_then(Value::as_mapping_mut)
        .into_iter()
        .flatten()
    {
        let Some(service) = service.as_mapping_mut() else {
            continue;
        };
        extensions(service);
        let name = name.as_str().unwrap_or_default();
        for (keys, instead) in REFUSED {
            for key in *keys {
                ensure!(
                    !service.contains_key(*key),
                    "[{name}] Locker does not support {key}. {instead}"
                );
            }
        }
        for part in ["build", "deploy", "healthcheck"] {
            if let Some(part) = service.get_mut(part).and_then(Value::as_mapping_mut) {
                extensions(part);
            }
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Compose {
    name: Option<String>,
    #[serde(rename = "version", default, deserialize_with = "number_or_text")]
    _version: Option<String>,
    services: BTreeMap<String, Definition>,
    #[serde(default)]
    networks: BTreeMap<String, Option<Network>>,
    #[serde(default)]
    volumes: BTreeMap<String, Option<Store>>,
}

/// A named volume. Locker keeps each one in its project, on this machine.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Store {
    driver: Option<String>,
    #[serde(rename = "labels")]
    _labels: Option<IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    image: Option<String>,
    build: Option<BuildSpec>,
    #[serde(default)]
    networks: Networks,
    network_mode: Option<String>,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    ports: Vec<Publication>,
    #[serde(default)]
    volumes: Vec<Mount>,
    command: Option<Command>,
    entrypoint: Option<Command>,
    working_dir: Option<String>,
    #[serde(default)]
    depends_on: Dependencies,
    #[serde(default, deserialize_with = "deserialize_health")]
    healthcheck: Option<HealthCheck>,
    restart: Option<Restart>,
    #[serde(default, deserialize_with = "number_or_text")]
    mem_limit: Option<String>,
    pids_limit: Option<u32>,
    #[serde(default, deserialize_with = "number_or_text")]
    cpus: Option<String>,
    #[serde(default)]
    environment: Environment,
    #[serde(default)]
    deploy: Deploy,
    container_name: Option<String>,
    scale: Option<u16>,
    #[serde(default)]
    profiles: Vec<String>,
    #[serde(default)]
    expose: Vec<Value>,
    #[serde(rename = "labels")]
    _labels: Option<IgnoredAny>,
    // Locker starts every container this way already.
    #[serde(rename = "init")]
    _init: Option<bool>,
    #[serde(rename = "cap_drop", default)]
    _cap_drop: Vec<String>,
    #[serde(default)]
    security_opt: Vec<String>,
    // Only the value Locker already uses is accepted.
    #[serde(default)]
    privileged: bool,
    #[serde(default)]
    tty: bool,
    #[serde(default)]
    stdin_open: bool,
    #[serde(default, deserialize_with = "number_or_text")]
    user: Option<String>,
    platform: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Network {
    driver: Option<String>,
    internal: Option<bool>,
    #[serde(rename = "labels")]
    _labels: Option<IgnoredAny>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Attachment {
    #[serde(default)]
    aliases: Vec<String>,
}
#[derive(Deserialize, Default)]
#[serde(untagged)]
enum Networks {
    Short(Vec<String>),
    Long(BTreeMap<String, Option<Attachment>>),
    #[default]
    Implicit,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Mount {
    Short(String),
    Long(LongMount),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LongMount {
    #[serde(rename = "type")]
    kind: String,
    source: String,
    target: String,
    #[serde(default)]
    read_only: bool,
    // A hint for Docker Desktop's file sharing.
    #[serde(rename = "consistency")]
    _consistency: Option<String>,
}
impl Mount {
    fn volume(&self) -> Result<Volume> {
        let entry = match self {
            Self::Short(v) => {
                // SOURCE:TARGET[:OPTIONS]. Only read-only changes the mount:
                // the others label files for SELinux or tune Docker Desktop.
                let mut parts = v.splitn(3, ':');
                let (source, target) = (parts.next().unwrap_or_default(), parts.next());
                let mut read_only = false;
                for option in parts.next().into_iter().flat_map(|o| o.split(',')) {
                    match option {
                        "ro" => read_only = true,
                        "rw" | "z" | "Z" | "cached" | "delegated" | "consistent" => {}
                        _ => bail!("unsupported mount option {option} in {v}"),
                    }
                }
                let target = target.with_context(|| {
                    format!("{v} has no name. Use NAME:/path with a volume declared under volumes")
                })?;
                ensure!(
                    !source.starts_with(['/', '~']) && !source.starts_with(".."),
                    "{v} is outside the project. Locker mounts named volumes and paths inside the project folder"
                );
                format!("{source}:{target}{}", if read_only { ":ro" } else { "" })
            }
            Self::Long(m) => format!(
                "{}:{}{}",
                m.source,
                m.target,
                if m.read_only { ":ro" } else { "" }
            ),
        };
        let v = Volume::try_from(entry).map_err(anyhow::Error::msg)?;
        if let Self::Long(m) = self {
            ensure!(
                m.kind == if v.bind() { "bind" } else { "volume" },
                "expected a relative bind source or a named volume"
            );
        }
        Ok(v)
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Publication {
    Short(String),
    Long(LongPort),
    // A bare number names the container's port and leaves the host's to Docker.
    Number(u64),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LongPort {
    #[serde(deserialize_with = "number_or_text")]
    target: Option<String>,
    #[serde(default, deserialize_with = "number_or_text")]
    published: Option<String>,
    host_ip: Option<String>,
    protocol: Option<String>,
    mode: Option<String>,
    #[serde(rename = "name")]
    _name: Option<String>,
    #[serde(rename = "app_protocol")]
    _app_protocol: Option<String>,
}
impl Publication {
    fn port(&self) -> Result<Port> {
        let loopback = "Locker publishes ports on 127.0.0.1 only";
        let tcp = "Locker publishes TCP ports only";
        let pair = match self {
            Self::Number(port) => {
                bail!("publish port {port} as HOST:CONTAINER. Locker does not choose a host port")
            }
            Self::Short(entry) => {
                let (mapping, protocol) = entry.rsplit_once('/').unwrap_or((entry, "tcp"));
                ensure!(protocol == "tcp", "{tcp}: {entry}");
                let mapping = mapping.strip_prefix("127.0.0.1:").unwrap_or(mapping);
                ensure!(mapping.matches(':').count() < 2, "{loopback}: {entry}");
                mapping.to_owned()
            }
            Self::Long(port) => {
                ensure!(port.protocol.as_deref().unwrap_or("tcp") == "tcp", "{tcp}");
                ensure!(
                    port.host_ip.as_deref().unwrap_or("127.0.0.1") == "127.0.0.1",
                    "{loopback}"
                );
                ensure!(
                    matches!(port.mode.as_deref(), None | Some("host" | "ingress")),
                    "unsupported port mode"
                );
                format!(
                    "{}:{}",
                    port.published
                        .as_deref()
                        .context("a port needs published. Locker does not choose a host port")?,
                    port.target.as_deref().context("a port needs target")?
                )
            }
        };
        Port::try_from(pair).map_err(anyhow::Error::msg)
    }
}

/// `expose` documents ports for other services. Every port of a service is
/// already open to the services on its networks, so only the spelling is checked.
fn exposed(entry: &Value) -> bool {
    let text = match entry {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => return false,
    };
    let range = text
        .strip_suffix("/tcp")
        .or_else(|| text.strip_suffix("/udp"))
        .unwrap_or(&text);
    let (first, last) = range.split_once('-').unwrap_or((range, range));
    matches!((first.parse::<u16>(), last.parse::<u16>()), (Ok(a), Ok(b)) if a > 0 && a <= b)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum BuildSpec {
    Short(String),
    Long(Recipe),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recipe {
    target: Option<String>,
    #[serde(default)]
    network: BuildNetwork,
    context: Option<String>,
    dockerfile: Option<String>,
    #[serde(default)]
    args: Environment,
    #[serde(rename = "labels")]
    _labels: Option<IgnoredAny>,
}
impl BuildSpec {
    fn resolve(&self) -> Result<Build> {
        let (context, dockerfile, args, target, network) = match self {
            Self::Short(dir) => (
                dir.as_str(),
                "Dockerfile",
                BTreeMap::new(),
                None,
                BuildNetwork::Default,
            ),
            Self::Long(b) => (
                b.context.as_deref().unwrap_or("."),
                b.dockerfile.as_deref().unwrap_or("Dockerfile"),
                b.args.pairs()?,
                b.target.clone(),
                b.network,
            ),
        };
        Ok(Build {
            target,
            network,
            context: context.trim_end_matches('/').into(),
            source: super::BuildSource::Dockerfile(dockerfile.into()),
            args,
        })
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Deploy {
    replicas: Option<u16>,
    mode: Option<String>,
    #[serde(default)]
    resources: Resources,
    restart_policy: Option<Policy>,
    #[serde(rename = "labels")]
    _labels: Option<IgnoredAny>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Resources {
    #[serde(default)]
    limits: Limits,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Limits {
    #[serde(default, deserialize_with = "number_or_text")]
    cpus: Option<String>,
    #[serde(default, deserialize_with = "number_or_text")]
    memory: Option<String>,
    pids: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    condition: Option<String>,
    max_attempts: Option<u32>,
}

impl Policy {
    fn translate(&self) -> Result<Restart> {
        let policy = match self.condition.as_deref().unwrap_or("any") {
            "none" => Restart::No,
            "any" => Restart::Always,
            "on-failure" => Restart::OnFailure(self.max_attempts.filter(|n| *n > 0)),
            _ => bail!("unsupported deploy restart condition"),
        };
        ensure!(
            self.max_attempts.is_none() || matches!(policy, Restart::OnFailure(Some(_))),
            "max_attempts needs the on-failure restart condition and a positive count"
        );
        Ok(policy)
    }
}

fn consistent<T: PartialEq>(
    name: &str,
    field: &str,
    service: Option<T>,
    deploy: Option<T>,
) -> Result<Option<T>> {
    ensure!(
        service.is_none() || deploy.is_none() || service == deploy,
        "[{name}] conflicting {field} and deploy settings"
    );
    Ok(service.or(deploy))
}

#[derive(Deserialize, Default)]
#[serde(untagged)]
enum Environment {
    Map(BTreeMap<String, String>),
    Pairs(Vec<String>),
    #[default]
    Empty,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Command {
    String(String),
    Exec(Vec<String>),
}

impl Command {
    fn argv(&self) -> Result<Vec<String>> {
        let args = match self {
            Self::Exec(v) => v.clone(),
            Self::String(s) => shlex::split(s).context("unterminated quote in command")?,
        };
        Ok(args)
    }
}

#[derive(Deserialize, Default)]
#[serde(untagged)]
enum Dependencies {
    Short(Vec<String>),
    Long(BTreeMap<String, Dependency>),
    #[default]
    None,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dependency {
    #[serde(default)]
    condition: Condition,
    #[serde(default)]
    restart: bool,
    required: Option<bool>,
}
#[derive(Deserialize, Default, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Condition {
    #[default]
    ServiceStarted,
    ServiceHealthy,
    ServiceCompletedSuccessfully,
}

fn number_or_text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    use serde_yaml_ng::Value;
    match Option::<Value>::deserialize(d)? {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(Value::Number(value)) => Ok(Some(value.to_string())),
        _ => Err(serde::de::Error::custom("expected a number or string")),
    }
}

fn memory_mb(value: &str) -> Result<u32> {
    let lower = value.to_ascii_lowercase();
    let split = lower
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(lower.len());
    let scale: u64 = match &lower[split..] {
        "" | "b" => 1,
        "k" | "kb" => 1024,
        "m" | "mb" => 1 << 20,
        "g" | "gb" => 1 << 30,
        _ => bail!("unsupported mem_limit unit"),
    };
    let bytes = lower[..split]
        .parse::<u64>()?
        .checked_mul(scale)
        .context("invalid memory limit")?;
    ensure!(
        bytes.is_multiple_of(1 << 20),
        "mem_limit must be an exact number of MiB"
    );
    Ok((bytes >> 20).try_into()?)
}

impl Environment {
    fn pairs(&self) -> Result<BTreeMap<String, String>> {
        match self {
            Self::Map(map) => Ok(map.clone()),
            Self::Pairs(pairs) => {
                let mut env = BTreeMap::new();
                for pair in pairs {
                    let (name, value) = pair
                        .split_once('=')
                        .context("environment entries need explicit NAME=value pairs")?;
                    ensure!(
                        env.insert(name.to_owned(), value.to_owned()).is_none(),
                        "duplicate environment key"
                    );
                }
                Ok(env)
            }
            Self::Empty => Ok(BTreeMap::new()),
        }
    }
}

/// Whether a service with these `profiles` runs. `*` turns every profile on.
fn enabled(profiles: &[String], active: &[String]) -> bool {
    profiles.is_empty() || active.iter().any(|p| p == "*" || profiles.contains(p))
}

impl Project {
    pub fn from_compose(input: &str, project: Option<&str>, inferred: &str) -> Result<Self> {
        let mut doc: Value =
            serde_yaml_ng::from_str(input).context("invalid Compose or stack YAML")?;
        doc.apply_merge()?;
        Self::from_compose_value(doc, project, inferred, &[])
    }

    /// `profiles` are the profiles turned on for this run. A service that
    /// names profiles is left out unless one of them is on.
    pub fn from_compose_value(
        mut input: Value,
        project: Option<&str>,
        inferred: &str,
        profiles: &[String],
    ) -> Result<Self> {
        admit(&mut input)?;
        Self::translate(
            serde_yaml_ng::from_value(input)
                .context("unsupported or invalid Compose or stack file")?,
            project,
            inferred,
            profiles,
        )
    }

    fn translate(
        file: Compose,
        project: Option<&str>,
        inferred: &str,
        profiles: &[String],
    ) -> Result<Self> {
        let project_name = project.or(file.name.as_deref()).unwrap_or(inferred);
        for (name, definition) in &file.networks {
            ensure!(valid_name(name), "invalid network name");
            if let Some(n) = definition {
                ensure!(
                    n.driver.as_deref().unwrap_or("bridge") == "bridge",
                    "only local bridge networks are supported"
                );
            }
        }
        for (name, definition) in &file.volumes {
            ensure!(
                definition
                    .as_ref()
                    .and_then(|v| v.driver.as_deref())
                    .unwrap_or("local")
                    == "local",
                "volume {name}: only local volumes are supported"
            );
        }
        let running = |name: &str| {
            file.services
                .get(name)
                .is_some_and(|svc| enabled(&svc.profiles, profiles))
        };
        ensure!(
            file.services.is_empty() || file.services.keys().any(|name| running(name)),
            "every service belongs to a profile. Turn one on with --profile NAME"
        );
        let mut services = BTreeMap::new();
        for (name, svc) in &file.services {
            if !running(name) {
                continue;
            }
            let mut after = Vec::new();
            let mut wait_healthy = BTreeSet::new();
            let mut wait_completed = BTreeSet::new();
            let started = Dependency {
                condition: Condition::ServiceStarted,
                restart: false,
                required: None,
            };
            let deps: Vec<_> = match &svc.depends_on {
                Dependencies::None => vec![],
                Dependencies::Short(deps) => deps.iter().map(|dep| (dep, &started)).collect(),
                Dependencies::Long(deps) => deps.iter().collect(),
            };
            for (dep, rule) in deps {
                ensure!(
                    !rule.restart,
                    "[{name}] depends_on restart is unsupported. Locker restarts a service only when its own settings change"
                );
                // An optional dependency may belong to a profile that is off.
                if rule.required == Some(false) && !running(dep) {
                    continue;
                }
                ensure!(
                    running(dep) || !file.services.contains_key(dep),
                    "[{name}] depends on [{dep}], whose profile is off. Turn it on with --profile NAME"
                );
                after.push(dep.clone());
                match rule.condition {
                    Condition::ServiceStarted => {}
                    Condition::ServiceHealthy => {
                        wait_healthy.insert(dep.clone());
                    }
                    Condition::ServiceCompletedSuccessfully => {
                        wait_completed.insert(dep.clone());
                    }
                }
            }
            ensure!(
                !svc.privileged,
                "[{name}] Locker never runs privileged containers. Remove privileged"
            );
            ensure!(
                !svc.tty && !svc.stdin_open,
                "[{name}] a Locker service has no terminal or input. Remove tty and stdin_open"
            );
            ensure!(
                matches!(svc.user.as_deref(), None | Some("1000" | "1000:1000")),
                "[{name}] Locker runs every container as user 1000. Remove user"
            );
            for option in &svc.security_opt {
                ensure!(
                    matches!(
                        option.as_str(),
                        "no-new-privileges" | "no-new-privileges:true" | "no-new-privileges=true"
                    ),
                    "[{name}] unsupported security_opt {option}. Locker's isolation cannot be changed"
                );
            }
            if let Some(platform) = &svc.platform {
                let native = if cfg!(target_arch = "aarch64") {
                    "linux/arm64"
                } else {
                    "linux/amd64"
                };
                ensure!(
                    platform == native || (native == "linux/arm64" && platform == "linux/arm64/v8"),
                    "[{name}] Locker runs {native} images on this machine, not {platform}"
                );
            }
            for entry in &svc.expose {
                ensure!(
                    exposed(entry),
                    "[{name}] expose takes ports such as 8080 or 8000-8010"
                );
            }
            let env = svc.environment.pairs()?;
            let build = svc.build.as_ref().map(BuildSpec::resolve).transpose()?;
            let image = match (&svc.image, &build) {
                (Some(image), _) => image.clone(),
                (None, Some(_)) => Build::local_tag(project_name, name),
                _ => bail!("[{name}] needs image or build"),
            };
            let isolated = match svc.network_mode.as_deref() {
                None => false,
                Some("none") => {
                    ensure!(
                        matches!(svc.networks, Networks::Implicit),
                        "[{name}] cannot combine network_mode and networks"
                    );
                    true
                }
                Some(mode) => bail!("[{name}] unsupported network_mode {mode}"),
            };
            let mut networks: BTreeMap<String, Vec<String>> = match &svc.networks {
                Networks::Implicit => BTreeMap::new(),
                Networks::Short(list) => list.iter().map(|n| (n.clone(), vec![])).collect(),
                Networks::Long(map) => map
                    .iter()
                    .map(|(n, v)| {
                        (
                            n.clone(),
                            v.as_ref().map(|v| v.aliases.clone()).unwrap_or_default(),
                        )
                    })
                    .collect(),
            };
            if networks.is_empty() && !isolated {
                networks.insert("default".into(), vec![]);
            }
            let replicas = consistent(name, "replicas", svc.scale, svc.deploy.replicas)?;
            // Docker also answers to a container's name on its networks.
            if let Some(alias) = svc.container_name.as_ref().filter(|alias| *alias != name) {
                ensure!(
                    valid_name(alias),
                    "[{name}] container_name {alias} cannot be a network name. Use lowercase letters, digits, underscores or hyphens, or remove it"
                );
                ensure!(
                    replicas.unwrap_or(1) == 1,
                    "[{name}] container_name needs a single replica"
                );
                for aliases in networks.values_mut() {
                    if !aliases.contains(alias) {
                        aliases.push(alias.clone());
                    }
                }
            }
            let egress = networks.keys().any(|net| {
                file.networks
                    .get(net)
                    .and_then(Option::as_ref)
                    .and_then(|n| n.internal)
                    != Some(true)
            });
            for net in networks.keys() {
                ensure!(
                    net == "default" || file.networks.contains_key(net),
                    "[{name}] undeclared network {net}"
                );
            }
            let command = svc
                .command
                .as_ref()
                .map(Command::argv)
                .transpose()?
                .unwrap_or_default();
            ensure!(
                svc.command.is_none() || !command.is_empty(),
                "empty Compose commands are unsupported"
            );
            let entrypoint = svc.entrypoint.as_ref().map(Command::argv).transpose()?;
            ensure!(
                svc.deploy.mode.as_deref().unwrap_or("replicated") == "replicated",
                "[{name}] only replicated deploy mode is supported"
            );
            let limits = &svc.deploy.resources.limits;
            let mut volumes = vec![];
            for entry in &svc.volumes {
                let v = entry
                    .volume()
                    .with_context(|| format!("[{name}] volumes"))?;
                ensure!(
                    v.bind() || file.volumes.contains_key(&v.name),
                    "[{name}] volume {} is undeclared",
                    v.name
                );
                volumes.push(v);
            }
            let mut ports = vec![];
            for entry in &svc.ports {
                ports.push(entry.port().with_context(|| format!("[{name}] ports"))?);
            }
            let service = Service {
                read_only: svc.read_only,
                egress,
                isolated,
                files: vec![],
                replicas: replicas.unwrap_or(1),
                rolling: false,
                memory_mb: consistent(
                    name,
                    "memory",
                    svc.mem_limit.as_deref().map(memory_mb).transpose()?,
                    limits.memory.as_deref().map(memory_mb).transpose()?,
                )?,
                cpus: consistent(
                    name,
                    "cpus",
                    svc.cpus.as_deref().map(str::parse).transpose()?,
                    limits.cpus.as_deref().map(str::parse).transpose()?,
                )?,
                pids: consistent(name, "pids", svc.pids_limit, limits.pids)?,
                restart: consistent(
                    name,
                    "restart",
                    svc.restart,
                    svc.deploy
                        .restart_policy
                        .as_ref()
                        .map(Policy::translate)
                        .transpose()?,
                )?
                .unwrap_or(if replicas.unwrap_or(1) > 1 {
                    crate::Restart::Always
                } else {
                    crate::Restart::No
                }),
                healthcheck: svc.healthcheck.clone(),
                wait_healthy,
                wait_completed,
                entrypoint,
                working_dir: svc.working_dir.clone(),
                networks,
                build,
                image,
                command,
                env,
                after,
                ports,
                volumes,
                alias: None,
            };
            services.insert(name.clone(), service);
        }
        Workload::new(project_name, services).try_into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_short_forms_and_local_replicas() {
        let p = Project::from_compose(
            r#"
name: app
services:
  cache:
    image: redis
    deploy:
      replicas: 2
  web:
    image: nginx
    ports: ["127.0.0.1:8080:80/tcp"]
    volumes: ["data:/data:ro"]
    environment: ["MODE=a=b"]
    depends_on: [cache]
volumes:
  data: {}
"#,
            None,
            "fallback",
        )
        .unwrap();
        assert_eq!(p.name(), "app");
        assert_eq!(p.waves(), &[vec!["cache-1", "cache-2"], vec!["web"]]);
        assert_eq!(p.services()["cache-2"].alias.as_deref(), Some("cache"));
        assert_eq!(p.services()["web"].env["MODE"], "a=b");
        assert!(p.services()["web"].volumes[0].read_only);
    }

    #[test]
    fn distinguishes_build_egress_from_service_egress() {
        let project = Project::from_compose(
            r#"
services:
  api:
    build: {context: ., target: prod, network: none}
    networks: [front, back]
  db: {image: redis, networks: [back]}
  offline: {image: alpine, network_mode: none}
  implicit: {image: alpine}
networks:
  front: {}
  back: {internal: true}
  default: {internal: true}
"#,
            None,
            "test",
        )
        .unwrap();
        let members = project.services();
        assert!(members["api"].egress);
        let recipe = members["api"].build.as_ref().unwrap();
        assert_eq!(recipe.network, BuildNetwork::None);
        assert_eq!(recipe.target.as_deref(), Some("prod"));
        assert!(!members["db"].egress);
        assert!(!members["implicit"].egress);
        assert!(!members["offline"].egress && members["offline"].isolated);
        assert!(members["offline"].networks.is_empty());
        let plain = Project::from_compose("services: {web: {image: test, build: .}}", None, "test")
            .unwrap();
        assert!(plain.services()["web"].egress);
        assert_eq!(
            plain.services()["web"].build.as_ref().unwrap().network,
            BuildNetwork::Default
        );
    }

    #[test]
    fn never_drops_unsupported_semantics() {
        for spec in [
            "build: ../other",
            "build: {network: host}",
            "network_mode: host",
            "network_mode: none\n    networks: [default]",
            "network_mode: none\n    ports: ['8000:80']",
            "privileged: true",
            "deploy: {placement: {}}",
            "environment: [TOKEN]",
            "volumes: ['unknown:/data']",
            "ports: ['123:80/udp']",
            "command: 'echo \"oops'",
            "restart: sometimes",
            "healthcheck: {test: [CMD]}",
            "depends_on: [missing]",
            "deploy: {replicas: 65}\n    ports: ['8000:80']",
            "tty: true",
            "stdin_open: true",
            "user: root",
            "user: '1000:0'",
            "security_opt: ['seccomp:unconfined']",
            "platform: linux/s390x",
            "expose: ['http']",
            "ports: [8080]",
            "ports: ['0.0.0.0:8080:80']",
            "ports: [{target: 80}]",
            "ports: [{target: 80, published: 8080, protocol: udp}]",
            "ports: [{target: 80, published: 8080, host_ip: 0.0.0.0}]",
            "volumes: ['/var/lib/data']",
            "volumes: ['~/data:/data']",
            "volumes: ['./data:/data:shared']",
            "container_name: My.App",
            "container_name: api\n    scale: 2",
            "scale: 2\n    deploy: {replicas: 3}",
            "depends_on: {app: {condition: service_started, restart: true}}",
            "deploy: {restart_policy: {condition: any, max_attempts: 3}}",
            "not_a_compose_key: 1",
        ] {
            let yaml = format!("services:\n  app:\n    image: test\n    {spec}");
            assert!(
                Project::from_compose(&yaml, None, "sample").is_err(),
                "{spec}"
            );
        }
    }

    fn refusal(yaml: &str) -> String {
        format!(
            "{:#}",
            Project::from_compose(yaml, None, "sample").err().unwrap()
        )
    }

    #[test]
    fn refusals_say_what_locker_does_instead() {
        for (spec, expected) in [
            ("privileged: true", "never runs privileged containers"),
            ("user: postgres", "runs every container as user 1000"),
            ("cap_add: [NET_ADMIN]", "does not support cap_add"),
            ("logging: {driver: json-file}", "locker logs"),
            ("hostname: box", "hostname is its service name"),
            ("stop_grace_period: 1m", "waits four seconds"),
            ("volumes: ['/srv/data:/data']", "outside the project"),
            ("ports: ['53:53/udp']", "TCP ports only"),
            ("ports: ['0.0.0.0:80:80']", "127.0.0.1 only"),
        ] {
            let text = refusal(&format!("services:\n  app:\n    image: test\n    {spec}"));
            assert!(text.contains("[app]") && text.contains(expected), "{text}");
        }
        let text = refusal("services: {app: {image: test}}\nsecrets: {token: {file: t}}");
        assert!(text.contains("secrets section"), "{text}");
    }

    #[test]
    fn accepts_what_compose_ignores_or_locker_already_does() {
        let p = Project::from_compose(
            r#"
x-defaults: &defaults
  read_only: true
  labels: {com.example.team: crew}
services:
  api:
    <<: *defaults
    image: test
    x-note: kept out
    container_name: backend
    expose: [8080, "9000-9010/tcp"]
    init: true
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    privileged: false
    user: "1000:1000"
    scale: 1
    build: {context: ., labels: [a=b], x-cache: warm}
    ports:
      - {target: 80, published: "8080", protocol: tcp, mode: host}
      - "127.0.0.1:8081:81/tcp"
    volumes:
      - "./src:/src:ro,z"
      - "data:/data:cached"
      - {type: volume, source: logs, target: /logs, consistency: delegated}
    deploy:
      labels: {tier: web}
      restart_policy: {condition: on-failure, max_attempts: 4}
    networks: [front]
networks:
  front: {labels: {zone: edge}, x-owner: crew}
volumes:
  data: {driver: local, labels: [keep=yes]}
  logs:
"#,
            None,
            "sample",
        )
        .unwrap();
        let api = &p.services()["api"];
        assert!(api.read_only);
        assert_eq!(api.networks["front"], ["backend"]);
        assert_eq!(api.restart, Restart::OnFailure(Some(4)));
        let ports: Vec<_> = api.ports.iter().map(|p| (p.host, p.container)).collect();
        assert_eq!(ports, [(8080, 80), (8081, 81)]);
        let mounts: Vec<_> = api
            .volumes
            .iter()
            .map(|v| (v.name.as_str(), v.read_only))
            .collect();
        assert_eq!(mounts, [("data", false), ("logs", false), ("./src", true)]);
        // The image's platform is this machine's, spelled the way Compose does.
        let native = if cfg!(target_arch = "aarch64") {
            "linux/arm64/v8"
        } else {
            "linux/amd64"
        };
        Project::from_compose(
            &format!("services: {{app: {{image: test, platform: {native}}}}}"),
            None,
            "sample",
        )
        .unwrap();
    }

    #[test]
    fn profiles_choose_services_and_optional_dependencies_follow() {
        let yaml = r#"
services:
  web:
    image: test
    depends_on:
      debug: {condition: service_started, required: false}
  debug: {image: test, profiles: [tools]}
  seed: {image: test, profiles: [tools, data], depends_on: [debug]}
"#;
        let names = |active: &[&str]| -> Vec<String> {
            let active: Vec<String> = active.iter().map(|p| p.to_string()).collect();
            Project::from_compose_value(
                serde_yaml_ng::from_str(yaml).unwrap(),
                None,
                "sample",
                &active,
            )
            .map(|p| p.services().keys().cloned().collect())
            .unwrap_or_else(|e| vec![format!("{e:#}")])
        };
        assert_eq!(names(&[]), ["web"]);
        assert_eq!(names(&["tools"]), ["debug", "seed", "web"]);
        assert_eq!(names(&["*"]), ["debug", "seed", "web"]);
        // seed needs debug, whose only profile is off.
        assert!(names(&["data"])[0].contains("profile is off"));
        let web = |active: &[String]| {
            Project::from_compose_value(
                serde_yaml_ng::from_str(yaml).unwrap(),
                None,
                "sample",
                active,
            )
            .unwrap()
            .services()["web"]
                .after
                .clone()
        };
        assert!(web(&[]).is_empty());
        assert_eq!(web(&["tools".into()]), ["debug"]);
        let hidden = "services: {job: {image: test, profiles: [once]}}";
        assert!(refusal(hidden).contains("--profile"));
    }

    #[test]
    fn a_service_can_wait_for_a_job_to_finish() {
        let job = |extra: &str| {
            Project::from_compose(
                &format!(
                    r#"
services:
  migrate: {{image: test{extra}}}
  web:
    image: test
    depends_on:
      migrate: {{condition: service_completed_successfully}}
"#
                ),
                None,
                "sample",
            )
        };
        let p = job("").unwrap();
        assert_eq!(p.waves(), &[vec!["migrate"], vec!["web"]]);
        assert!(p.services()["web"].wait_completed.contains("migrate"));
        assert!(job(", restart: on-failure").is_ok());
        // A job that is always restarted, or runs as copies, never finishes.
        assert!(job(", restart: always").is_err());
        assert!(job(", restart: unless-stopped").is_err());
        assert!(job(", deploy: {replicas: 2}").is_err());
        // Earlier releases read a workload without jobs unchanged.
        let plain =
            Project::from_compose("services: {web: {image: test}}", None, "sample").unwrap();
        assert!(
            !serde_json::to_string(&plain)
                .unwrap()
                .contains("wait_completed")
        );
        assert!(
            serde_json::to_string(&p)
                .unwrap()
                .contains("wait_completed")
        );
    }
}

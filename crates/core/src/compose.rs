//! Deliberately narrow local execution of image-based Compose and stack files.
//! Any directive we can't honour is a hard error, never a silent downgrade.
use super::{Build, BuildNetwork, HealthCheck, Restart, lifecycle::deserialize_health};
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

use super::{Port, Project, Service, Volume, Workload, valid_name};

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
    volumes: BTreeMap<String, Option<Empty>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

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
    ports: Vec<String>,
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
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Network {
    driver: Option<String>,
    internal: Option<bool>,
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
}
impl Mount {
    fn volume(&self) -> Result<Volume> {
        let entry = match self {
            Self::Short(v) => v.clone(),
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
    condition: String,
}

impl Policy {
    fn translate(&self) -> Result<Restart> {
        Ok(match self.condition.as_str() {
            "none" => Restart::No,
            "any" => Restart::Always,
            "on-failure" => Restart::OnFailure(None),
            _ => bail!("unsupported deploy restart condition"),
        })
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
    condition: Condition,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Condition {
    ServiceStarted,
    ServiceHealthy,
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

impl Project {
    pub fn from_compose(input: &str, project: Option<&str>, inferred: &str) -> Result<Self> {
        Self::translate(
            serde_yaml_ng::from_str(input).context("invalid Compose or stack YAML")?,
            project,
            inferred,
        )
    }

    pub fn from_compose_value(
        input: serde_yaml_ng::Value,
        project: Option<&str>,
        inferred: &str,
    ) -> Result<Self> {
        Self::translate(
            serde_yaml_ng::from_value(input)
                .context("unsupported or invalid Compose or stack file")?,
            project,
            inferred,
        )
    }

    fn translate(file: Compose, project: Option<&str>, inferred: &str) -> Result<Self> {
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
        let mut services = BTreeMap::new();
        for (name, svc) in &file.services {
            let mut after = Vec::new();
            let mut wait_healthy = BTreeSet::new();
            let deps: Vec<_> = match &svc.depends_on {
                Dependencies::None => vec![],
                Dependencies::Short(deps) => deps.iter().map(|dep| (dep, false)).collect(),
                Dependencies::Long(deps) => deps
                    .iter()
                    .map(|(dep, item)| (dep, matches!(item.condition, Condition::ServiceHealthy)))
                    .collect(),
            };
            for (dep, healthy) in deps {
                after.push(dep.clone());
                if healthy {
                    wait_healthy.insert(dep.clone());
                }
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
                let v = entry.volume()?;
                ensure!(
                    v.bind() || file.volumes.contains_key(&v.name),
                    "[{name}] volume {} is undeclared",
                    v.name
                );
                volumes.push(v);
            }
            let mut ports = vec![];
            for entry in &svc.ports {
                let mapping = entry.strip_prefix("127.0.0.1:").unwrap_or(entry);
                let tcp = mapping.strip_suffix("/tcp").unwrap_or(mapping);
                ports.push(Port::try_from(tcp.to_owned()).map_err(anyhow::Error::msg)?);
            }
            let service = Service {
                read_only: svc.read_only,
                egress,
                isolated,
                files: vec![],
                replicas: svc.deploy.replicas.unwrap_or(1),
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
                .unwrap_or(if svc.deploy.replicas.unwrap_or(1) > 1 {
                    crate::Restart::Always
                } else {
                    crate::Restart::No
                }),
                healthcheck: svc.healthcheck.clone(),
                wait_healthy,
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
            "depends_on: {db: {condition: service_completed_successfully}}",
            "depends_on: [missing]",
            "deploy: {replicas: 65}\n    ports: ['8000:80']",
        ] {
            let yaml = format!("services:\n  app:\n    image: test\n    {spec}");
            assert!(
                Project::from_compose(&yaml, None, "sample").is_err(),
                "{spec}"
            );
        }
    }
}

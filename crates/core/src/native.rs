//! The locker.toml adapter. File conveniences stay out of the runtime protocol.
use super::build::{BuildSource, CopySpec, Stage, Step};
use super::{
    Build, BuildNetwork, HealthCheck, Port, Project, Restart, Service, Volume, Workload,
    lifecycle::deserialize_health,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Native {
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
        for dep in &self.wait_healthy {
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

impl Project {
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
        let mut services = BTreeMap::new();
        for (key, def) in definitions {
            let service = def
                .translate(name, &key)
                .with_context(|| format!("invalid service [{key}]"))?;
            services.insert(key, service);
        }
        Workload::new(name, services).try_into()
    }
}

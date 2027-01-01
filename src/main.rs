mod apparmor;
mod cluster;
mod compose_env;
mod context;
#[cfg(windows)]
mod direct;
mod local;
mod release;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use locker_core::{
    BUNDLE_LIMIT, Build, BuildNetwork, Bundle, PREVIEW_LIMIT, Project,
    changes::{Action, ChangePlan, Layer, PreviewRequest},
    valid_name,
};

const STARTER: &str = include_str!("../examples/hello/locker.toml");
const RUNTIME: &str = "/usr/local/bin/locker-runtime-v1";
const IMAGES: &str = "/usr/local/bin/locker-images";
const PROJECT: &str = "/usr/local/bin/locker-project";

#[derive(Parser)]
#[command(
    version,
    about = "Locker  /  Tiny crew. Real containers.",
    after_help = "First shift\n  locker run alpine:3.22 cat /etc/alpine-release\n  locker up -f examples/counter/locker.toml\n  locker ps -p counter\n  locker down -p counter"
)]
struct Cli {
    /// Override the project's default .env interpolation file
    #[arg(long, global = true)]
    env_file: Option<PathBuf>,
    /// Turn on a Compose profile. Repeat for more, or use * for all
    #[arg(long, global = true, value_name = "NAME")]
    profile: Vec<String>,
    #[command(subcommand)]
    command: Operation,
}

#[derive(Clone, Copy, ValueEnum)]
enum Network {
    Default,
    None,
}

#[derive(Clone, Copy, ValueEnum)]
enum Pull {
    Missing,
    Always,
    Never,
}

#[derive(Clone, Copy, ValueEnum)]
enum ServiceAction {
    Start,
    Stop,
    Restart,
}

#[derive(clap::Args)]
struct Target {
    /// Project name (defaults to the directory name)
    #[arg(short = 'p', long)]
    project: Option<String>,
}

impl Target {
    fn name(&self, dir: &Path) -> Result<String> {
        let name = self.project.clone().unwrap_or_else(|| {
            dir.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase()
        });
        ensure!(
            valid_name(&name),
            "specify a lowercase project name with -p NAME"
        );
        Ok(name)
    }
}

#[derive(Subcommand)]
enum CacheCommand {
    /// Remove unused build data, oldest first. Keeps tagged and active images.
    Prune {
        /// Report the estimated impact without removing anything
        #[arg(long)]
        dry_run: bool,
        /// Keep this many MiB of unused build cache
        #[arg(long, default_value_t = 0)]
        keep_mb: u32,
    },
}

#[derive(Subcommand)]
enum Operation {
    /// Manage this runtime's projects, image references, named volumes and bridges
    Local {
        #[command(subcommand)]
        command: local::Command,
    },
    /// Snapshot, back up and restore native fleet volumes
    Volume(cluster::fleet::archive::Volume),
    /// Create enrollment credentials or forward a native cluster's services
    Fleet {
        #[command(subcommand)]
        action: cluster::fleet::Fleet,
    },
    /// Enroll or run a native Linux worker and manager
    Node {
        #[command(subcommand)]
        action: cluster::fleet::Node,
    },
    #[command(hide = true, name = "__locker_cluster")]
    ClusterManager { project: String },
    /// Verify the signed release, install Locker and optionally start a project
    Install(release::Install),
    /// Check or install a signed release, or control automatic updates
    Update(release::Update),
    /// Remove the installed CLI and updates, keeping workloads and volumes
    Uninstall,
    /// Print the script for root that lets Locker make user namespaces on Ubuntu
    Apparmor,
    #[command(hide = true, name = "__locker_update")]
    AutoUpdate,
    #[command(hide = true, name = "__locker_node_release")]
    NodeRelease {
        #[arg(long, requires = "release")]
        arch: Option<String>,
        #[arg(long, requires = "arch")]
        release: Option<String>,
    },
    #[command(hide = true, name = "__locker_register")]
    Register,
    /// Inspect build cache, or prune unused entries
    Cache {
        #[command(subcommand)]
        command: Option<CacheCommand>,
    },
    /// Build project images from locker.toml or import a Dockerfile with -t TAG
    Build {
        #[arg(default_value = ".")]
        context: PathBuf,
        #[arg(short = 't', long)]
        tag: Option<String>,
        /// Project file, or a Dockerfile path relative to a standalone context.
        /// Repeat to lay Compose files over one another
        #[arg(short = 'f', long)]
        file: Vec<PathBuf>,
        /// Select a single service from a project
        #[arg(long)]
        service: Option<String>,
        #[command(flatten)]
        project: Target,
        #[arg(long = "build-arg")]
        build_args: Vec<String>,
        /// Publish only this named or numbered build stage
        #[arg(long)]
        target: Option<String>,
        /// Outbound IPv4 and DNS for standalone Dockerfile builds
        #[arg(long, value_enum)]
        network: Option<Network>,
        #[arg(long)]
        no_cache: bool,
        #[arg(long, value_enum, default_value = "missing")]
        pull: Pull,
    },
    /// Compare a workload to its live services without pulling, building or starting
    Preview {
        /// Project file. Repeat to lay Compose files over one another
        #[arg(short = 'f', long)]
        file: Vec<PathBuf>,
        #[command(flatten)]
        target: Target,
        #[arg(long, value_enum, default_value = "missing")]
        pull: Pull,
        #[arg(long)]
        json: bool,
    },
    /// Start or update a Locker workload
    Up {
        /// Force all selected build steps to execute again
        #[arg(long, conflicts_with = "dry_run")]
        no_cache: bool,
        /// Show the same read-only comparison as locker preview
        #[arg(long)]
        dry_run: bool,
        #[arg(long, requires = "dry_run")]
        json: bool,
        /// Project file. Repeat to lay Compose files over one another
        #[arg(short = 'f', long)]
        file: Vec<PathBuf>,
        #[command(flatten)]
        target: Target,
        #[arg(long, value_enum, default_value = "missing")]
        pull: Pull,
    },
    /// Show a running project's services, usage and limits
    Ps {
        #[command(flatten)]
        target: Target,
    },
    /// Snapshot local instances and cgroup counters as JSON, optionally with log tails
    Inspect {
        #[command(flatten)]
        target: Target,
        #[arg(long)]
        logs: bool,
    },
    /// Control a local service instance without changing the project file
    Service {
        action: ServiceAction,
        instance: String,
        #[command(flatten)]
        target: Target,
    },
    /// Read the last 64 KiB of one service's output
    Logs {
        #[command(flatten)]
        target: Target,
        service: String,
    },
    /// Stop a project and release its ports, keeping named volumes
    Down {
        #[command(flatten)]
        target: Target,
    },
    /// Refresh an image from its registry and validate its native Linux layers
    Pull { image: String },
    /// Sign in to a registry for its private images
    ///
    /// Locker asks for the token or password and hides the typing. A script
    /// pipes it in instead. Prefer a token that can only read packages.
    Login {
        /// The registry's host, such as ghcr.io or docker.io
        registry: String,
        /// The account's user name
        #[arg(short, long)]
        username: String,
    },
    /// Forget the sign-in kept for a registry
    Logout {
        /// The registry's host, such as ghcr.io or docker.io
        registry: String,
    },
    /// List cached image references and their platform manifest digests
    Images,
    /// Recheck cached metadata, layer blobs and the extracted tree offline
    Verify { image: String },
    /// Run a trusted image in Locker's isolated Linux runtime
    Run {
        /// Name visible in the private UTS namespace
        #[arg(long, default_value = "locker")]
        hostname: String,
        /// Choose when to contact the image's registry
        #[arg(long, value_enum, default_value = "missing")]
        pull: Pull,
        /// Opt in to isolated IPv4 and DNS with --network default
        #[arg(long, value_enum, default_value = "none", conflicts_with = "builtin")]
        network: Network,
        /// Mount the image root read-only. Volumes and /tmp are independent.
        #[arg(long)]
        read_only: bool,
        /// Use the built-in test filesystem and treat the first argument as a command
        #[arg(long, conflicts_with = "pull")]
        builtin: bool,
        /// IMAGE [COMMAND [ARG...]] or a command with --builtin
        #[arg(required=true,trailing_var_arg=true,num_args=1..,value_name="IMAGE_OR_COMMAND")]
        command: Vec<OsString>,
    },
    /// Create a starter locker.toml without overwriting a file
    Init,
    /// Validate locker.toml, Compose or stack YAML and show startup order offline
    Plan {
        /// Project file. Repeat to lay Compose files over one another
        #[arg(short = 'f', long = "file", value_name = "FILE")]
        file: Vec<PathBuf>,
        #[arg(short = 'p', long)]
        project: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    #[cfg(windows)]
    if direct::is_helper() {
        return if direct::worker().is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    match run(Cli::parse()) {
        Ok(code) => code.into(),
        Err(error) => {
            eprintln!("locker: {error:#}");
            125.into()
        }
    }
}

fn run(cli: Cli) -> Result<u8> {
    let env_file = cli.env_file.as_deref();
    let source = Source {
        env_file,
        profiles: &cli.profile,
    };
    if matches!(
        cli.command,
        Operation::Up { dry_run: false, .. }
            | Operation::Ps { .. }
            | Operation::Images
            | Operation::Inspect { .. }
    ) {
        release::schedule();
    }
    match cli.command {
        Operation::Local { command } => local::run(command),
        Operation::Volume(action) => cluster::fleet::archive::run(action),
        Operation::Fleet { action } => cluster::fleet::fleet(action),
        Operation::Node { action } => cluster::fleet::node(action),
        Operation::ClusterManager { project } => cluster::serve(&project),
        Operation::Install(args) => release::install(args),
        Operation::Update(args) => release::update(args),
        Operation::Uninstall => release::uninstall(),
        Operation::Apparmor => apparmor::run(),
        Operation::AutoUpdate => release::background(),
        Operation::NodeRelease { arch, release } => release::node_package(arch, release),
        Operation::Register => release::register(),
        Operation::Cache { command } => {
            let mut args = vec!["cache".into()];
            match command {
                None => args.push("report".into()),
                Some(CacheCommand::Prune { dry_run, keep_mb }) => {
                    args.push(if dry_run { "preview" } else { "prune" }.into());
                    args.push(keep_mb.to_string().into());
                }
            }
            launch(PROJECT, &args)
        }
        Operation::Build {
            context,
            tag,
            file,
            build_args,
            service,
            project,
            target,
            network,
            no_cache,
            pull,
        } => {
            let project_file_requested = file
                .first()
                .and_then(|f| f.extension())
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ["toml", "yaml", "yml"]
                        .iter()
                        .any(|e| ext.eq_ignore_ascii_case(e))
                });
            let native_directory = file.is_empty()
                && context.join("locker.toml").is_file()
                && !context.join("Dockerfile").is_file();
            if tag.is_none()
                || native_directory
                || project_file_requested
                || service.is_some()
                || project.project.is_some()
            {
                ensure!(
                    build_args.is_empty() && network.is_none(),
                    "set build arguments and network in the project file"
                );
                ensure!(
                    file.is_empty() || context == Path::new("."),
                    "pass either a project file or a directory"
                );
                let files = if file.is_empty() {
                    with_override(
                        discover(&context)
                            .context("no project found. Use -t TAG for a standalone Dockerfile")?,
                    )
                } else {
                    file
                };
                let (plan, cluster) = load_files(&files, project.project.as_deref(), &source)?;
                ensure!(cluster.is_none(), "cluster deployments use prebuilt images");
                let full = files[0].canonicalize()?;
                let dir = full.parent().context("missing project directory")?;
                let builds: Vec<_> = plan
                    .workload()
                    .services
                    .iter()
                    .filter(|(n, _)| service.as_ref().is_none_or(|key| key == *n))
                    .filter_map(|(_, svc)| svc.build.as_ref().map(|b| (b, &svc.image)))
                    .collect();
                ensure!(!builds.is_empty(), "no matching service with a build");
                ensure!(
                    builds.len() == 1 || (tag.is_none() && target.is_none()),
                    "select one --service for a tag or target override"
                );
                for (build, image) in builds {
                    let mut recipe = build.clone();
                    if target.is_some() {
                        recipe.target.clone_from(&target);
                    }
                    context::build(
                        &compose_env::scoped(dir, &recipe.context)?,
                        &recipe,
                        tag.as_ref().unwrap_or(image),
                        pull,
                        no_cache,
                    )?;
                }
                return Ok(0);
            }
            let tag = tag.context("provide -t TAG for standalone builds")?;
            ensure!(file.len() <= 1, "a standalone build reads one Dockerfile");
            let args = build_args
                .into_iter()
                .map(|pair| {
                    let (k, v) = pair
                        .split_once('=')
                        .context("expected --build-arg KEY=value")?;
                    Ok((k.to_owned(), v.to_owned()))
                })
                .collect::<Result<_>>()?;
            let build = Build {
                context: ".".into(),
                source: locker_core::BuildSource::Dockerfile(
                    file.first()
                        .map_or(Path::new("Dockerfile"), PathBuf::as_path)
                        .to_str()
                        .context("invalid Dockerfile path")?
                        .to_string(),
                ),
                args,
                target,
                network: match network.unwrap_or(Network::Default) {
                    Network::Default => BuildNetwork::Default,
                    Network::None => BuildNetwork::None,
                },
            };
            context::build(&context.canonicalize()?, &build, &tag, pull, no_cache)?;
            Ok(0)
        }
        Operation::Preview {
            file,
            target,
            pull,
            json,
        }
        | Operation::Up {
            file,
            target,
            pull,
            json,
            dry_run: true,
            ..
        } => update(
            &project_files(file)?,
            target,
            pull,
            &source,
            Some(json),
            false,
        ),
        Operation::Up {
            file,
            target,
            pull,
            no_cache,
            ..
        } => update(&project_files(file)?, target, pull, &source, None, no_cache),
        Operation::Down { target } => manage("down", target, None, env_file),
        Operation::Ps { target } => manage("ps", target, None, env_file),
        Operation::Inspect { target, logs } => manage(
            if logs { "inspect-logs" } else { "inspect" },
            target,
            None,
            env_file,
        ),
        Operation::Service {
            action,
            instance,
            target,
        } => manage(
            match action {
                ServiceAction::Start => "start",
                ServiceAction::Stop => "stop",
                ServiceAction::Restart => "restart",
            },
            target,
            Some(instance),
            env_file,
        ),
        Operation::Logs { target, service } => manage("logs", target, Some(service), env_file),
        Operation::Pull { image } => launch(IMAGES, &["pull".into(), image.into()]),
        Operation::Login { registry, username } => {
            launch(IMAGES, &["login".into(), registry.into(), username.into()])
        }
        Operation::Logout { registry } => launch(IMAGES, &["logout".into(), registry.into()]),
        Operation::Verify { image } => launch(IMAGES, &["verify".into(), image.into()]),
        Operation::Images => launch(IMAGES, &["images".into()]),
        Operation::Run {
            hostname,
            pull,
            builtin,
            read_only,
            network,
            command,
        } => {
            ensure!(
                (1..=63).contains(&hostname.len())
                    && hostname
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                "use 1–63 letters, digits or hyphens for the hostname"
            );
            let (program, mut args) = if builtin {
                (RUNTIME, vec![hostname.into()])
            } else {
                let policy = pull.to_possible_value().unwrap();
                (
                    IMAGES,
                    vec![
                        match network {
                            Network::Default => "run-online",
                            Network::None => "run",
                        }
                        .into(),
                        if read_only { "ro" } else { "rw" }.into(),
                        policy.get_name().into(),
                        hostname.into(),
                    ],
                )
            };
            args.extend(command);
            launch(program, &args)
        }
        Operation::Init => {
            File::create_new("locker.toml")
                .context("could not create locker.toml")?
                .write_all(STARTER.as_bytes())?;
            println!("Packed locker.toml. Run 'locker plan' to meet the crew.");
            Ok(0)
        }
        Operation::Plan {
            file,
            project,
            json,
        } => {
            let files = project_files(file)?;
            let (plan, cluster) = load_files(&files, project.as_deref(), &source)?;
            if let Some(spec) = cluster {
                return cluster::plan(&plan, &spec, json);
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&plan.plan())?);
            } else {
                show_plan(&plan);
            }
            Ok(0)
        }
    }
}

/// What a project file is read with, besides the files themselves.
struct Source<'a> {
    env_file: Option<&'a Path>,
    /// Compose profiles turned on with --profile.
    profiles: &'a [String],
}

/// The one project file a cluster command reads: the one named, or the
/// project found in this directory.
fn project_file(file: Option<PathBuf>) -> Result<PathBuf> {
    file.or_else(|| discover(Path::new(".")))
        .context("run 'locker init' or pass -f FILE")
}

/// The files to read a project from: the ones named with -f, or the project
/// found in this directory.
fn project_files(files: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    if !files.is_empty() {
        return Ok(files);
    }
    discover(Path::new("."))
        .map(with_override)
        .context("run 'locker init' or pass -f FILE")
}

/// Docker Compose lays an override file over the Compose file it finds by
/// itself. A file named with -f is read alone, as it is there.
fn with_override(found: PathBuf) -> Vec<PathBuf> {
    let main = found
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            [
                "compose.yaml",
                "compose.yml",
                "docker-compose.yaml",
                "docker-compose.yml",
            ]
            .contains(&name)
        });
    let over = [
        "compose.override.yaml",
        "compose.override.yml",
        "docker-compose.override.yaml",
        "docker-compose.override.yml",
    ]
    .into_iter()
    .map(|name| found.with_file_name(name))
    .find(|path| main && path.is_file());
    std::iter::once(found).chain(over).collect()
}

fn discover(dir: &Path) -> Option<PathBuf> {
    [
        "locker.toml",
        "compose.yaml",
        "compose.yml",
        "docker-compose.yaml",
        "docker-compose.yml",
        "stack.yaml",
        "stack.yml",
        "docker-stack.yaml",
        "docker-stack.yml",
    ]
    .into_iter()
    .map(|name| dir.join(name))
    .find(|p| p.is_file())
}

/// One project file, read by itself. The cluster commands take exactly one.
fn bundle_project(
    file: &Path,
    name: Option<&str>,
    env_file: Option<&Path>,
    validate: bool,
) -> Result<(Bundle, Option<locker_core::Cluster>, PathBuf)> {
    let source = Source {
        env_file,
        profiles: &[],
    };
    bundle_files(&[file.to_owned()], name, &source, validate)
}

fn bundle_files(
    files: &[PathBuf],
    name: Option<&str>,
    source: &Source,
    validate: bool,
) -> Result<(Bundle, Option<locker_core::Cluster>, PathBuf)> {
    let file = &files[0];
    let full = file
        .canonicalize()
        .with_context(|| format!("opening {}", file.display()))?;
    let dir = full.parent().context("missing project directory")?;
    let (project, cluster) = load_files(files, name, source)?;
    if validate {
        project.validate_execution()?;
    }
    let mut files = BTreeMap::new();
    let mut total = 0u64;
    for svc in project.workload().services.values() {
        for filename in &svc.files {
            if files.contains_key(filename) {
                continue;
            }
            let path = dir.join(filename);
            let meta = path
                .symlink_metadata()
                .with_context(|| format!("reading {}", path.display()))?;
            ensure!(
                meta.is_file() && path.canonicalize()?.parent() == Some(dir),
                "expected a regular sibling file: {filename}"
            );
            total += meta.len();
            ensure!(total <= BUNDLE_LIMIT, "project exceeds 2 MiB");
            files.insert(filename.clone(), fs::read_to_string(path)?);
        }
    }
    #[cfg(target_os = "macos")]
    ensure!(
        !project.has_binds(),
        "Mac guests have no host mounts. Use project files or named volumes."
    );
    let bind_root = if project.has_binds() {
        for v in project
            .services()
            .values()
            .flat_map(|s| &s.volumes)
            .filter(|v| v.bind())
        {
            compose_env::scoped(dir, &v.name)?;
        }
        let path = dir.to_str().context("invalid project path")?;
        Some(path.strip_prefix(r"\\?\").unwrap_or(path).to_string())
    } else {
        None
    };
    let bundle = Bundle {
        project,
        bind_root,
        files,
    };
    bundle.validate()?;
    Ok((bundle, cluster, dir.to_owned()))
}

fn update(
    files: &[PathBuf],
    target: Target,
    pull: Pull,
    source: &Source,
    preview: Option<bool>,
    no_cache: bool,
) -> Result<u8> {
    let (bundle, cluster, dir) =
        bundle_files(files, target.project.as_deref(), source, preview.is_none())?;
    let dir = dir.as_path();
    if let Some(spec) = cluster {
        ensure!(
            !no_cache && matches!(pull, Pull::Missing),
            "cluster replicas support --pull missing only"
        );
        if !spec.peers.is_empty() {
            return cluster::fleet::deploy(bundle, spec, preview);
        }
        return cluster::deploy(bundle, spec, preview);
    }
    if preview.is_none() {
        ensure!(
            !cluster::active(bundle.project.name())?,
            "a cluster already owns this project name. Use -p or run locker down"
        );
    }
    let request = serde_json::to_vec(&bundle)?;
    ensure!(
        request.len() <= BUNDLE_LIMIT as usize,
        "encoded project exceeds 2 MiB"
    );
    if let Some(json) = preview {
        let mut builds = BTreeMap::new();
        for (name, svc) in &bundle.project.workload().services {
            if let Some(build) = &svc.build {
                let result = context::inspect(
                    &compose_env::scoped(dir, &build.context)?,
                    build,
                    &svc.image,
                    pull,
                )?;
                builds.insert(name.clone(), result);
            }
        }
        let data = serde_json::to_vec(&PreviewRequest {
            bundle,
            builds,
            policy: pull.to_possible_value().unwrap().get_name().into(),
        })?;
        ensure!(
            data.len() as u64 <= PREVIEW_LIMIT,
            "preview request too large"
        );
        let plan: ChangePlan = serde_json::from_slice(&query(&["preview"], &data)?)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&plan)?);
        } else {
            show_changes(&plan);
        }
        return Ok(0);
    }
    // Stream one bounded request per build through the same WSL launch.
    // No plaintext project secrets or file contents on the command line.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let busy = busy_ports(&bundle.project)?;
        #[cfg(windows)]
        if !no_cache
            && !matches!(pull, Pull::Always)
            && bundle.bind_root.is_none()
            && !busy.is_empty()
            && let Ok(report) = direct::unchanged(&bundle, &request, dir, &busy)
        {
            print!("{report}");
            return Ok(0);
        }
        let mut cmd = linux_command(PROJECT, true)?;
        #[cfg(windows)]
        let link = direct::Pending::prepare(&bundle.project, &busy);
        #[cfg(windows)]
        let operation = if link.is_some() {
            cmd.stdout(Stdio::piped());
            "batch-link"
        } else {
            "batch"
        };
        #[cfg(not(windows))]
        let operation = "batch";
        cmd.args([operation, pull.to_possible_value().unwrap().get_name()]);
        if let Some(path) = &bundle.bind_root {
            cmd.arg(path);
        }
        let mut child = cmd.stdin(Stdio::piped()).spawn()?;
        #[cfg(windows)]
        let output = child.stdout.take().map(|out| {
            std::thread::spawn(move || -> std::io::Result<_> {
                use std::io::BufRead;
                let mut trailer = None;
                for line in std::io::BufReader::new(out).split(b'\n') {
                    let line = line?;
                    if let Some(t) = line.strip_prefix(b"LINK10 ") {
                        trailer = Some(String::from_utf8_lossy(t).into_owned());
                    } else {
                        std::io::stdout().write_all(&line)?;
                        println!();
                    }
                }
                Ok(trailer)
            })
        });
        let sent = (|| -> Result<()> {
            let mut input = child.stdin.take().unwrap();
            let budget = if bundle
                .project
                .workload()
                .services
                .values()
                .any(|s| s.build.is_some())
            {
                context::budget()?
            } else {
                0
            };
            input.write_all(&budget.to_le_bytes())?;
            input.write_all(&(busy.len() as u32).to_le_bytes())?;
            for port in &busy {
                input.write_all(&port.to_le_bytes())?;
            }
            let mut frame = |data: &[u8]| -> std::io::Result<()> {
                input.write_all(&(data.len() as u32).to_le_bytes())?;
                input.write_all(data)
            };
            frame(&request)?;
            for svc in bundle.project.workload().services.values() {
                if let Some(build) = &svc.build {
                    let path = compose_env::scoped(dir, &build.context)?;
                    frame(&context::encode(&path, build, &svc.image, no_cache)?)?;
                }
            }
            Ok(())
        })();
        let status = child.wait()?;
        #[cfg(windows)]
        if let Some(link) = link {
            let trailer = output.unwrap().join().expect("output reader")?;
            if status.success() && !trailer.is_some_and(|t| link.finish(&t).is_ok()) {
                eprintln!("  using WSL localhost forwarding");
            }
        }
        if status.code() == Some(75) && !busy.is_empty() {
            // The WSL localhost relay can linger briefly after down. No build
            // or project mutation has occurred when the port preflight fails.
            while busy_ports(&bundle.project)? == busy {
                ensure!(
                    std::time::Instant::now() < deadline,
                    "Windows port unavailable on 127.0.0.1: {busy:?}"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            continue;
        }
        if status.success()
            || sent.as_ref().is_err_and(|e| {
                e.downcast_ref::<std::io::Error>()
                    .is_none_or(|err| err.kind() != std::io::ErrorKind::BrokenPipe)
            })
        {
            sent?;
        }
        return Ok(status.code().and_then(|n| n.try_into().ok()).unwrap_or(125));
    }
}

fn busy_ports(project: &Project) -> Result<Vec<u16>> {
    #[cfg(not(windows))]
    {
        let _ = project;
        Ok(vec![])
    }
    #[cfg(windows)]
    {
        use std::net::{Ipv4Addr, TcpListener};
        let mut busy = Vec::new();
        for port in project.workload().services.values().flat_map(|s| &s.ports) {
            match TcpListener::bind((Ipv4Addr::LOCALHOST, port.host)) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => busy.push(port.host),
                Err(e) => {
                    return Err(e).with_context(|| {
                        format!("Windows port 127.0.0.1:{} is unavailable", port.host)
                    });
                }
            }
        }
        Ok(busy)
    }
}

fn manage(
    op: &str,
    target: Target,
    service: Option<String>,
    env_file: Option<&Path>,
) -> Result<u8> {
    let mut cluster_file = false;
    let local_only = matches!(
        op,
        "inspect" | "inspect-logs" | "start" | "stop" | "restart"
    );
    let name = if target.project.is_none()
        && let Ok(files) = project_files(vec![])
    {
        // Only the project's name is wanted, whichever profiles are running.
        let every = Source {
            env_file,
            profiles: &["*".to_owned()],
        };
        let (project, cluster) = load_files(&files, None, &every)?;
        ensure!(
            !local_only || cluster.is_none(),
            "this command is for local projects"
        );
        if cluster.as_ref().is_some_and(|c| !c.peers.is_empty()) {
            return cluster::fleet::manage(project.name(), op);
        }
        cluster_file = cluster.is_some();
        project.name().to_owned()
    } else {
        target.name(&std::env::current_dir()?)?
    };
    if !cluster_file && cluster::fleet::selected(&name)? {
        ensure!(!local_only, "this command is for local projects");
        return cluster::fleet::manage(&name, op);
    }
    if cluster_file || cluster::active(&name)? {
        ensure!(!local_only, "this command is for local projects");
        return cluster::manage(&name, op);
    }
    let mut args = vec![op.into(), name.into()];
    if let Some(service) = service {
        ensure!(valid_name(&service), "invalid service name");
        args.push(service.into());
    }
    launch(PROJECT, &args)
}

fn query(args: &[&str], request: &[u8]) -> Result<Vec<u8>> {
    let mut child = linux_command(PROJECT, false)?
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let sent = child.stdin.take().unwrap().write_all(request);
    let result = child.wait_with_output()?;
    ensure!(result.status.success(), "could not preview workload");
    sent?;
    Ok(result.stdout)
}

/// Windows setup can install Locker before WSL2 is ready. It leaves a note
/// and a copy of itself. The first command that needs the runtime, run by a
/// person, finishes the job. A program that calls Locker is told to ask one.
#[cfg(windows)]
fn runtime_ready() -> Result<()> {
    use std::io::IsTerminal;
    let exe = std::env::current_exe()?;
    let Some(base) = exe.parent().and_then(Path::parent) else {
        return Ok(());
    };
    let note = base.join("runtime-pending");
    if !note.is_file() {
        return Ok(());
    }
    let setup = base.join("finish-setup.exe");
    ensure!(
        setup.is_file(),
        "Locker's runtime is not set up. Run the Locker installer again"
    );
    // An installation of the command alone has no app to open. A script or a
    // CI job has no terminal either, so name what it can run.
    ensure!(
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
        "{}",
        runtime_waits(exe.with_file_name("locker-desktop.exe").is_file(), &setup)
    );
    eprintln!("Finishing Locker setup. Windows may ask for administrator approval.");
    let done = Command::new(&setup)
        .arg("--finish")
        .status()
        .context("could not start Locker setup")?;
    ensure!(done.success(), "Locker setup did not finish");
    ensure!(
        !note.is_file(),
        "Restart Windows to finish turning on WSL2, then run this command again"
    );
    let _ = std::fs::remove_file(setup);
    Ok(())
}

/// What a caller without a terminal is told while the runtime waits. `app`:
/// Locker Desktop is installed too.
#[cfg(windows)]
fn runtime_waits(app: bool, setup: &Path) -> String {
    let person = if app {
        "Open Locker Desktop, or run locker in a terminal, to finish"
    } else {
        "Run locker in a terminal to finish"
    };
    format!(
        "Locker's runtime is not set up yet. {person}. A script can run \"{}\" --finish instead",
        setup.display()
    )
}

fn linux_command(program: &str, bootstrap: bool) -> Result<Command> {
    // Do not route the user's arguments through PowerShell, cmd, or a Linux shell.
    #[cfg(windows)]
    {
        runtime_ready()?;
        let mut wsl = Command::new("wsl.exe");
        let packaged = format!(
            "/opt/locker/releases/{}/{}",
            env!("CARGO_PKG_VERSION"),
            program.rsplit('/').next().unwrap()
        );
        let program = if option_env!("LOCKER_WSL_DISTRO") == Some("Locker-Runtime") {
            &packaged
        } else {
            program
        };
        wsl.args([
            "--distribution",
            option_env!("LOCKER_WSL_DISTRO")
                .filter(|name| !name.is_empty())
                .unwrap_or("Locker"),
            "--user",
            if bootstrap { "root" } else { "locker" },
            "--cd",
            "/",
            "--exec",
            program,
        ]);
        Ok(wsl)
    }
    #[cfg(not(windows))]
    {
        let _ = bootstrap;
        let name = Path::new(program).file_name().unwrap();
        #[cfg(target_os = "macos")]
        {
            // Only a compile-time program name enters this fixed launcher.
            // Lima escapes each subsequent argument and carries binary stdin.
            let release = std::env::current_exe()
                .and_then(|path| path.canonicalize())
                .expect("installed Locker CLI");
            let mut vm = Command::new(release.with_file_name("lima/bin/limactl"));
            vm.env(
                "LIMA_HOME",
                PathBuf::from(std::env::var_os("HOME").expect("HOME")).join(".locker/lima"),
            );
            vm.args([
                "shell",
                "--start",
                "--workdir",
                "/",
                "locker",
                "/bin/sh",
                "-c",
                r#"exec "$HOME/.local/share/locker/current/$0" "$@""#,
            ])
            .arg(name);
            Ok(vm)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let path = std::env::current_exe()
                .expect("installed Locker CLI")
                .with_file_name(name);
            Ok(Command::new(path))
        }
    }
}

fn launch(program: &str, command: &[OsString]) -> Result<u8> {
    let mut runtime = linux_command(program, false)?;
    runtime.args(command);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(runtime.exec()).context("could not start the Linux runtime")
    }
    #[cfg(not(unix))]
    {
        let status = runtime
            .status()
            .context("could not launch the Locker distribution")?;
        Ok(status
            .code()
            .and_then(|c| u8::try_from(c).ok())
            .unwrap_or(125))
    }
}

/// One project file, read by itself.
fn load_project(
    file: &Path,
    name: Option<&str>,
    env_file: Option<&Path>,
) -> Result<(Project, Option<locker_core::Cluster>)> {
    let source = Source {
        env_file,
        profiles: &[],
    };
    load_files(&[file.to_owned()], name, &source)
}

/// Read a project from its files. The first one names the project folder. Any
/// others are Compose files laid over it in order.
fn load_files(
    files: &[PathBuf],
    name: Option<&str>,
    source: &Source,
) -> Result<(Project, Option<locker_core::Cluster>)> {
    let native = |file: &Path| {
        file.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
    };
    let read = |file: &Path| -> Result<String> {
        let size = file
            .metadata()
            .with_context(|| format!("opening {}", file.display()))?
            .len();
        ensure!(size <= BUNDLE_LIMIT, "{} exceeds 2 MiB", file.display());
        fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))
    };
    let file = &files[0];
    let full = file
        .canonicalize()
        .with_context(|| format!("opening {}", file.display()))?;
    let dir = full.parent().context("missing directory")?;
    let inferred = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if native(file) {
        ensure!(
            files.len() == 1,
            "a locker.toml project is one file. Only Compose files can be laid over one another"
        );
        ensure!(
            source.profiles.is_empty(),
            "profiles belong to Compose files"
        );
        let input = read(&full)?;
        return Project::parse_document(
            name.unwrap_or(&inferred),
            input.trim_start_matches('\u{feff}'),
        )
        .with_context(|| format!("loading {}", file.display()));
    }
    let mut sources = Vec::new();
    for file in files {
        ensure!(
            !native(file),
            "{} cannot be laid over a Compose file",
            file.display()
        );
        sources.push((file.display().to_string(), read(file)?));
    }
    let listed = files
        .iter()
        .map(|file| file.display().to_string())
        .collect::<Vec<_>>()
        .join(" and ");
    (|| {
        let prepared = compose_env::prepare(dir, &sources, source.env_file)?;
        let mut profiles = prepared.profiles;
        profiles.extend(source.profiles.iter().cloned());
        Project::from_compose_value(prepared.doc, name, &inferred, &profiles)
    })()
    .map(|project| (project, None))
    .with_context(|| format!("loading {listed}"))
}

fn show_plan(project: &Project) {
    let plan = project.plan();
    let count = project.services().len();
    let steps = plan.steps.len();
    println!(
        "Locker / {}    {count} service{}    {steps} startup step{}",
        plan.project,
        if count == 1 { "" } else { "s" },
        if steps == 1 { "" } else { "s" }
    );
    for blocker in &plan.blockers {
        println!("  blocked   {blocker}");
    }
    for (i, batch) in plan.steps.iter().enumerate() {
        for service in batch {
            println!("  {:02}   {:<15} {}", i + 1, service.name, service.image);
            if service.rolling {
                println!(
                    "       pool    {} · {} replica(s) · start first",
                    service.service, service.replicas
                );
            }
            if service.read_only {
                println!("       root    read-only");
            }
            if service.egress {
                println!("       network outbound IPv4 + DNS");
            }
            if service.isolated {
                println!("       network none");
            }
            if let Some(path) = service.build {
                let target = service.build_target.unwrap_or("last stage");
                let network = if service.build_network == Some(BuildNetwork::None) {
                    "none"
                } else {
                    "default"
                };
                let kind = if service.build_stages.is_some() {
                    "native"
                } else {
                    "Dockerfile"
                };
                println!("       build   {path}  {kind} target={target} network={network}");
                for stage in service.build_stages.iter().flatten() {
                    let state = if stage.selected {
                        stage.steps.join(" → ")
                    } else {
                        "skipped".into()
                    };
                    println!("         {}  from {}  {state}", stage.name, stage.base);
                }
            }
            for (net, aliases) in service.networks {
                println!("       network {net} {}", aliases.join(" "));
            }
            if service.healthcheck {
                println!("       healthcheck enabled");
            }
            if *service.restart != locker_core::Restart::No {
                println!("       restart {}", service.restart);
            }
            for dep in service.wait_healthy {
                println!("       wait for healthy {dep}");
            }
            for dep in service.wait_completed {
                println!("       wait for {dep} to finish");
            }
            for port in service.ports {
                println!("       127.0.0.1:{} -> {}/tcp", port.host, port.container);
            }
            for volume in service.volumes {
                println!(
                    "       {} -> {}{}",
                    volume.name,
                    volume.target,
                    if volume.read_only { " (read-only)" } else { "" }
                );
            }
            if let Some(mb) = service.memory_mb {
                println!("       memory  {mb} MiB");
            }
            if let Some(cpus) = service.cpus {
                println!("       CPU     {cpus} cores");
            }
            if let Some(pids) = service.pids {
                println!("       tasks   {pids}");
            }
            for file in service.files {
                println!("       {file} -> /app/{file} (read-only)");
            }
            if !service.env_keys.is_empty() {
                println!("       env  {}", service.env_keys.join(", "));
            }
        }
    }
}
fn show_changes(plan: &ChangePlan) {
    println!("Locker / {}    change preview", plan.project);
    for change in &plan.changes {
        let action = match change.action {
            Action::Create => "create",
            Action::Replace => "replace",
            Action::Keep => "keep",
            Action::Scale => "scale",
            Action::Remove => "remove",
            Action::Unknown => "unknown",
        };
        let mut notes = change.reasons.clone();
        if change.replicas > 1 {
            notes.push(format!("{} replicas", change.replicas));
        }
        if change.rolling && change.action == Action::Replace {
            notes.push("rolling update, start first".into());
        }
        if let Some(reason) = &change.unresolved {
            notes.push(reason.clone());
        }
        let layer = match change.layer {
            Layer::Discard => "discard private writes",
            Layer::Replace => "discard private writes and start fresh",
            Layer::Conditional => "private writes depend on image result",
            Layer::Retain => "retain private writes",
            Layer::Create => "new writable layer",
            Layer::None => "",
        };
        if !layer.is_empty() {
            notes.push(layer.to_string());
        }
        println!("  {action:<9} {:<15} {}", change.service, notes.join(" · "));
    }
    for volume in &plan.volumes.retain {
        let note = if plan.volumes.detach.contains(volume) {
            "named volume, no longer mounted"
        } else {
            "named volume"
        };
        println!("  retain    {volume:<15} {note}");
    }
    for volume in &plan.volumes.attach {
        println!("  attach    {volume:<15} named volume, reuse if present");
    }
    for blocker in &plan.blockers {
        println!("  blocked   {blocker}");
    }
}

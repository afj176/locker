use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use locker_compat::{Action, Invocation, Target};
use locker_core::Project;
use locker_engine::{Engine, Event};

const STARTER: &str = include_str!("../../../examples/hello/locker.toml");

#[derive(Parser)]
#[command(
    version,
    about = "Locker  /  Tiny crew. Real containers.",
    after_help = "First shift\n  locker init\n  locker plan\n  locker up\n\nOther projects\n  locker -f compose.yaml up\n  locker --swarm -p demo -f stack.yml plan"
)]
struct Cli {
    /// Use a Locker TOML file, or repeat for Compose/Swarm overlays
    #[arg(short = 'f', long = "file", global = true, value_name = "FILE")]
    files: Vec<PathBuf>,

    /// Override the project name (required for a Swarm stack)
    #[arg(short = 'p', long, global = true, value_name = "NAME")]
    project: Option<String>,

    /// Target a Swarm stack using Docker's stack commands
    #[arg(long, global = true)]
    swarm: bool,

    /// Preview an operation without contacting Docker or writing files
    #[arg(long, global = true)]
    dry_run: bool,

    #[command(subcommand)]
    command: Operation,
}

#[derive(Subcommand)]
enum Operation {
    /// Create a starter locker.toml without overwriting existing files
    Init,
    /// Show native startup order or validate an existing Compose/Swarm file
    Plan {
        /// Print a machine-readable native plan with environment values omitted
        #[arg(long)]
        json: bool,
    },
    /// Start services in the background
    Up,
    /// List this project's containers or stack tasks
    Ps,
    /// Show recent output for one service
    Logs {
        service: String,
        #[arg(long, default_value_t = 100)]
        tail: u32,
    },
    /// Stop and remove the project, retaining named volumes
    Down,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("locker: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let action = match &cli.command {
        Operation::Init => {
            ensure!(
                !cli.swarm && cli.files.is_empty() && cli.project.is_none(),
                "run locker init in your project directory without -f, -p or --swarm"
            );
            if cli.dry_run {
                println!("Would create locker.toml");
            } else {
                File::create_new("locker.toml")
                    .context("could not create locker.toml")?
                    .write_all(STARTER.as_bytes())?;
                println!("Packed locker.toml. Run 'locker plan' to meet the crew.");
            }
            return Ok(());
        }
        Operation::Plan { .. } => Action::Plan,
        Operation::Up => Action::Up,
        Operation::Ps => Action::Ps,
        Operation::Logs { service, tail } => Action::Logs {
            service,
            tail: *tail,
        },
        Operation::Down => Action::Down,
    };
    let json = matches!(cli.command, Operation::Plan { json: true });
    if let Some(file) = native_file(&cli)? {
        let project = load_project(&file, cli.project.as_deref())?;
        if matches!(action, Action::Plan) {
            if json {
                println!("{}", serde_json::to_string_pretty(&project.plan())?);
            } else {
                show_plan(&project);
            }
        } else if cli.dry_run {
            let verb = match action {
                Action::Up => "start",
                Action::Down => "remove containers and network for",
                Action::Ps => "list containers for",
                Action::Logs { .. } => "read logs for",
                Action::Plan => unreachable!(),
            };
            println!("Would {verb} native project '{}'", project.name());
            if matches!(action, Action::Up) {
                show_plan(&project);
            }
        } else {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(execute(&project, action))?;
        }
        return Ok(());
    }
    ensure!(!json, "--json is available for native Locker plans");
    let target = if cli.swarm {
        Target::Swarm {
            stack: cli
                .project
                .as_deref()
                .context("name the Swarm stack with -p NAME")?,
        }
    } else {
        Target::Compose {
            project: cli.project.as_deref(),
        }
    };
    let command = Invocation::new(target, &cli.files, action)?;
    if cli.dry_run {
        println!("{}", command.preview());
    } else {
        command.run()?;
        if cli.swarm && matches!(action, Action::Plan) {
            println!("Stack configuration accepted by Docker.");
        }
    }
    Ok(())
}

fn native_file(cli: &Cli) -> Result<Option<PathBuf>> {
    for path in &cli.files {
        ensure!(path.is_file(), "file not found: {}", path.display());
    }
    if cli.files.iter().any(|f| {
        f.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
    }) {
        ensure!(!cli.swarm, "Swarm requires a Docker stack file");
        ensure!(cli.files.len() == 1, "use a single Locker TOML file");
        return Ok(Some(cli.files[0].clone()));
    }
    if cli.swarm || !cli.files.is_empty() {
        return Ok(None);
    }
    if Path::new("locker.toml").is_file() {
        return Ok(Some("locker.toml".into()));
    }
    // Leave implicit overlays and project naming to the Compose plugin.
    ensure!(
        [
            "compose.yaml",
            "compose.yml",
            "docker-compose.yaml",
            "docker-compose.yml"
        ]
        .iter()
        .any(|name| Path::new(name).is_file())
            || std::env::var_os("COMPOSE_FILE").is_some(),
        "no project here. Run 'locker init' or pass -f FILE"
    );
    Ok(None)
}

fn load_project(file: &Path, name: Option<&str>) -> Result<Project> {
    let full = file
        .canonicalize()
        .with_context(|| format!("opening {}", file.display()))?;
    let inferred = full
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let input = fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    Project::parse(
        name.unwrap_or(&inferred),
        input.trim_start_matches('\u{feff}'),
    )
    .with_context(|| format!("loading {}", file.display()))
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
    for (i, batch) in plan.steps.iter().enumerate() {
        for service in batch {
            println!("  {:02}   {:<15} {}", i + 1, service.name, service.image);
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
            if !service.env_keys.is_empty() {
                println!("       env  {}", service.env_keys.join(", "));
            }
        }
    }
}

async fn execute(p: &Project, action: Action<'_>) -> Result<()> {
    let engine = Engine::connect().await?;
    let report = |event: Event<'_>| match event {
        Event::Pulling(image) => eprintln!("  pulling   {image}"),
        Event::Running(name) => eprintln!("  running   {name}"),
        Event::Started(name) => eprintln!("  started   {name}"),
        Event::Removed(name) => eprintln!("  removed   {name}"),
        Event::Rollback => eprintln!("  start failed, rolling back this run"),
    };
    match action {
        Action::Up => {
            engine.up(p, report).await?;
            for (name, svc) in p.services() {
                for port in &svc.ports {
                    println!("{name}  127.0.0.1:{} -> {}/tcp", port.host, port.container);
                }
            }
        }
        Action::Down => {
            engine.down(p, report).await?;
            println!("{} is packed away. Volumes retained.", p.name());
        }
        Action::Ps => {
            let containers = engine.ps(p).await?;
            println!("{:<18} {:<14} IMAGE", "SERVICE", "STATE");
            for item in containers.values() {
                println!("{:<18} {:<14} {}", item.service, item.state, item.image);
            }
        }
        Action::Logs { service, tail } => {
            let mut out = io::stdout().lock();
            engine
                .logs(p, service, tail, |bytes| Ok(out.write_all(bytes)?))
                .await?;
        }
        Action::Plan => unreachable!(),
    }
    Ok(())
}

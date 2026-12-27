//! One guest round trip, regardless of the number of open projects.
//! Resolve Desktop's saved paths on the host. Never transfer files or env
//! values to the guest just to display the project list.
mod transfer;
use super::{PROJECT, launch, linux_command, load_project};
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum Command {
    #[command(hide = true)]
    Pack { file: PathBuf },
    #[command(hide = true)]
    Receive {
        #[arg(long)]
        expect: Option<String>,
    },
    // Desktop retains only the revision internally, so an env_file edit
    // invalidates the review without disclosing the environment to the UI.
    #[command(hide = true)]
    Review { file: PathBuf },
    /// Desktop transport. Input is framed, never passed to a host shell.
    #[command(hide = true)]
    Tools {
        project: String,
        instance: String,
        launch: String,
        path: Option<String>,
    },
    /// Show the local workspace as JSON, optionally matching saved files
    List {
        #[arg(short = 'f', long = "file")]
        files: Vec<PathBuf>,
    },
    /// Internal streaming transport for named volumes over SSH.
    #[command(hide = true)]
    Protect {
        project: String,
        name: String,
        action: String,
        guard: String,
        point: String,
    },
    /// Create a named volume for a stopped project
    CreateVolume { project: String, name: String },
    /// Permanently remove a stopped project's volume using the identity from list
    RemoveVolume {
        project: String,
        name: String,
        #[arg(long)]
        expect: String,
    },
    /// Drop an idle reference only if its platform manifest still matches
    Untag {
        image: String,
        #[arg(long)]
        expect: String,
    },
    /// Pause or resume one project bridge using the revision from list
    Network {
        project: String,
        name: String,
        #[arg(value_parser = ["pause", "resume"])]
        action: String,
        #[arg(long)]
        expect: String,
    },
}

pub fn run(command: Command) -> Result<u8> {
    let args = match command {
        Command::Pack { file } => return transfer::pack(&file),
        Command::Receive { expect } => return transfer::receive(expect),
        Command::Tools {
            project,
            instance,
            launch,
            path,
        } => {
            let mut args = vec!["tools".into(), project, instance, launch];
            args.extend(path);
            args
        }
        Command::Review { file } => {
            let (p, cluster) = load_project(&file, None, None)?;
            ensure!(
                cluster.is_none(),
                "Open Remotes to connect with an operator identity and review a native cluster file. SSH fleet projects use the CLI."
            );
            let hash =
                ring::digest::digest(&ring::digest::SHA256, &serde_json::to_vec(p.workload())?);
            println!(
                "{}",
                json!({"version":1,"plan":p.plan(),"revision":hash.as_ref()})
            );
            return Ok(0);
        }
        Command::List { files } => {
            let output = linux_command(PROJECT, false)?
                .args(["local", "list"])
                .output()
                .context("starting Locker inventory")?;
            ensure!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
            let mut inventory: Value = serde_json::from_slice(&output.stdout)?;
            ensure!(inventory["version"] == 1, "unexpected inventory version");
            inventory["files"] = Value::Array(
                files
                    .into_iter()
                    .map(|file| match load_project(&file, None, None) {
                        Ok((p, None)) => json!({"project":p.name(), "services":p.services().len()}),
                        Ok(_) => json!({"error":"Cluster project"}),
                        Err(_) => json!({"error":"Check file"}),
                    })
                    .collect(),
            );
            println!("{inventory}");
            return Ok(0);
        }
        Command::Protect {
            project,
            name,
            action,
            guard,
            point,
        } => vec!["protect".into(), project, name, action, guard, point],
        Command::CreateVolume { project, name } => vec!["create-volume".into(), project, name],
        Command::RemoveVolume {
            project,
            name,
            expect,
        } => vec!["remove-volume".into(), project, name, expect],
        Command::Untag { image, expect } => vec!["untag".into(), image, expect],
        Command::Network {
            project,
            name,
            action,
            expect,
        } => vec!["network".into(), project, name, action, expect],
    };
    launch(
        PROJECT,
        &std::iter::once("local".into())
            .chain(args.into_iter().map(Into::into))
            .collect::<Vec<_>>(),
    )
}

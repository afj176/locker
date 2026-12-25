//! Project-scoped clusters with replicated membership and rolling placement.
pub(crate) mod archive;
mod blocks;
#[cfg(target_os = "linux")]
mod chaos;
mod checkpoint;
mod console;
mod coordination;
mod depot;
mod detector;
mod disk;
mod gateway;
mod identity;
mod journal;
mod locality;
mod maintenance;
mod membership;
mod packs;
mod quorum;
mod recovery;
mod scaling;
mod schedule;
#[cfg(target_os = "linux")]
mod standby;
mod state;
#[cfg(test)]
mod tests;
mod traffic;
mod wire;
mod worker;
use super::{Cluster, Deployment, Placement, Project, Row, Slot, report, slots};
use anyhow::{Context, Result, bail, ensure};
use identity::Transport;
use locker_core::Bundle;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    net::{IpAddr, Ipv4Addr},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::net::TcpListener;

const STALE: Duration = Duration::from_secs(3);
fn digest(bytes: &[u8]) -> String {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    URL_SAFE_NO_PAD.encode(ring::digest::digest(&ring::digest::SHA256, bytes))
}

#[derive(clap::Subcommand)]
pub(crate) enum Fleet {
    /// Read the operator dashboard or review and submit a guarded change as JSON
    Console(Box<console::Options>),
    /// Inspect live replica traffic and autoscaling decisions
    Traffic {
        #[arg(short = 'f', long)]
        file: Option<PathBuf>,
        #[arg(short = 'p', long)]
        project: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Exercise scaling and a rolling update with local HTTP clients
    Availability {
        #[arg(short = 'f', long)]
        file: Option<PathBuf>,
        #[arg(short = 'p', long)]
        project: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Run the configured failure drills on disposable local Linux voters
    Chaos {
        #[arg(short = 'f', long)]
        file: Option<PathBuf>,
        #[arg(short = 'p', long)]
        project: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Issue one private ticket per node and a separate operator credential
    Init {
        #[arg(short = 'f', long)]
        file: Option<PathBuf>,
        #[arg(short = 'p', long)]
        project: Option<String>,
        #[arg(long)]
        out: PathBuf,
    },
    /// Serve the committed HTTP and HTTPS routes on this gateway
    Ingress {
        /// Run one named gateway from cluster.ingress.gateways
        #[arg(long)]
        gateway: Option<String>,
        #[arg(short = 'f', long)]
        file: Option<PathBuf>,
        #[arg(short = 'p', long)]
        project: Option<String>,
    },
    /// Forward TCP ports on loopback and serve configured HTTP routes
    Forward {
        #[arg(short = 'f', long)]
        file: Option<PathBuf>,
        #[arg(short = 'p', long)]
        project: Option<String>,
    },
}
#[derive(clap::Subcommand)]
pub(crate) enum Node {
    /// Install a ticket from standard input and start its persistent Linux voter
    Provision,
    /// Release the listener of one already-removed Desktop-managed incarnation
    #[command(hide = true)]
    Retire,
    /// Install a provisioned identity into an empty state directory
    Join {
        #[arg(long)]
        ticket: PathBuf,
        #[arg(long)]
        state: PathBuf,
    },
    /// Run the worker and voter in the foreground, using persistent state
    Serve {
        #[arg(long)]
        state: PathBuf,
        /// Local interface override when the advertised IP is translated
        #[arg(long)]
        bind: Option<IpAddr>,
    },
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?)
}

pub(crate) fn node(op: Node) -> Result<u8> {
    match op {
        Node::Retire => {
            #[cfg(target_os = "linux")]
            return identity::retire_managed();
            #[cfg(not(target_os = "linux"))]
            bail!("Native worker nodes require Linux");
        }
        Node::Provision => {
            #[cfg(target_os = "linux")]
            return identity::start_managed();
            #[cfg(not(target_os = "linux"))]
            bail!("Native worker nodes require Linux");
        }
        Node::Join { ticket, state } => identity::join(&ticket, &state)?,
        Node::Serve { state, bind } => {
            ensure!(
                cfg!(target_os = "linux"),
                "native worker nodes require Linux"
            );
            #[cfg(target_os = "linux")]
            if std::env::var_os("LOCKER_LAB_CHILD").is_some() {
                chaos::watch_parent();
            }
            let t = Transport::load(&state.join("node.locker-id"), false)?;
            let lock = fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(false)
                .open(state.join("node.lock"))?;
            lock.try_lock().context("node already active")?;
            runtime()?.block_on(async {
                let mut addr = t.id.peers[&t.id.name];
                if let Some(ip) = bind {
                    addr.set_ip(ip);
                }
                let listener = TcpListener::bind(addr)
                    .await
                    .with_context(|| format!("binding {addr}"))?;
                let shared = state::Shared::default();
                let (tx, rx) = tokio::sync::mpsc::channel(128);
                let out = wire::links(&t, &shared);
                eprintln!("Locker / {}   node {}   {addr}", t.id.project, t.id.name);
                tokio::spawn(wire::serve(listener, t.clone(), shared.clone(), tx));
                tokio::spawn(worker::run(t.clone(), shared.clone()));
                if !state.join("desktop-managed").is_file() {
                    return quorum::run(t, &state, shared, rx, out).await;
                }
                let running = state.join("serving");
                let drain = state.join("drain-request");
                let ack = state.join("drain-ready");
                let restart = state.join("restart-request");
                for marker in [&drain, &ack, &restart] {
                    if marker.try_exists()? {
                        fs::remove_file(marker)?;
                    }
                }
                fs::write(
                    &running,
                    format!("{} {}", std::process::id(), env!("CARGO_PKG_VERSION")),
                )?;
                let run = quorum::run(t, &state, shared.clone(), rx, out);
                tokio::pin!(run);
                loop {
                    if let Ok(result) = tokio::time::timeout(Duration::from_secs(1), &mut run).await
                    {
                        return result;
                    }
                    if state.join("retired").is_file() {
                        return Ok(());
                    }
                    // The same write lock protects route admission and the
                    // count of already pinned streams. Abandoned drains expire.
                    let requested = fs::metadata(&drain)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|m| m.elapsed().ok())
                        .is_some_and(|age| age < Duration::from_secs(60));
                    let idle = {
                        let mut s = shared.write().unwrap();
                        s.upgrading = requested;
                        requested
                            && Arc::strong_count(&s.ingress) == 1
                            && s.local
                                .values()
                                .all(|l| Arc::strong_count(&l.endpoint) == 1)
                    };
                    if idle {
                        if restart.is_file() {
                            return Ok(());
                        }
                        if !ack.is_file() {
                            fs::write(&ack, [])?;
                        }
                    } else if ack.is_file() {
                        let _ = fs::remove_file(&ack);
                    }
                }
            })?;
        }
    }
    Ok(0)
}

pub(crate) fn fleet(op: Fleet) -> Result<u8> {
    let only_http = matches!(op, Fleet::Ingress { .. });
    let member = match &op {
        Fleet::Ingress { gateway, .. } => gateway.clone(),
        _ => None,
    };
    let (file, name, out) = match op {
        Fleet::Console(options) => return console::run(*options),
        Fleet::Traffic {
            file,
            project,
            json,
        } => {
            let (project, _) =
                crate::load_project(&crate::project_file(file)?, project.as_deref(), None)?;
            return execute(
                operator(project.name())?.as_ref(),
                Request::Traffic { json },
            );
        }
        Fleet::Availability {
            file,
            project,
            json,
        } => {
            let (project, spec) =
                crate::load_project(&crate::project_file(file)?, project.as_deref(), None)?;
            let spec = spec.context("expected a native cluster")?;
            #[cfg(target_os = "linux")]
            return runtime()?.block_on(chaos::availability::run(project, spec, json));
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (project, spec, json);
                bail!("run fleet availability inside Linux or WSL2 with Locker and /dev/net/tun");
            }
        }
        Fleet::Chaos {
            file,
            project,
            json,
        } => {
            let file = crate::project_file(file)?;
            let (project, spec) = crate::load_project(&file, project.as_deref(), None)?;
            let spec = spec.context("expected a native cluster")?;
            #[cfg(target_os = "linux")]
            return runtime()?.block_on(chaos::run(project, spec, json));
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (project, spec, json);
                bail!("run fleet chaos on Linux with Locker runtime and FUSE, including WSL2");
            }
        }
        Fleet::Init { file, project, out } => (file, project, Some(out)),
        Fleet::Forward { file, project } | Fleet::Ingress { file, project, .. } => {
            (file, project, None)
        }
    };
    let file = crate::project_file(file)?;
    let (project, cluster) = crate::load_project(&file, name.as_deref(), None)?;
    let spec = cluster.context("expected a native cluster")?;
    ensure!(!spec.peers.is_empty(), "missing cluster.peers");
    if let Some(dir) = out {
        schedule::place(&project, &spec, None, &Placement::new())?;
        identity::create(&dir, project.name(), &spec)?;
        println!(
            "Enrolled identities for {} in {}. Keep operator.locker-id private.",
            project.name(),
            dir.display()
        );
    } else {
        let t = operator(project.name())?;

        runtime()?.block_on(async {
            let mut leader = None;
            let initial = contact(&t, &Request::Status, &mut leader).await?;
            ensure!(
                spec.ingress.is_some() || !only_http,
                "add [cluster.ingress] to locker.toml"
            );
            let gateway = if let Some(config) = &spec.ingress {
                let dir = credentials().context("operator identity required")?;
                Some(gateway::start(t.clone(), config, initial, &dir, member).await?)
            } else {
                None
            };
            let peers = t.clone();
            let watcher = gateway.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(if watcher.is_some() {
                        400
                    } else {
                        1000
                    }))
                    .await;
                    if let Ok(Reply::Status { ingress, .. }) =
                        contact(&peers, &Request::Status, &mut leader).await
                        && let Some(g) = &watcher
                    {
                        g.install(ingress);
                    }
                }
            });
            if only_http {
                return std::future::pending::<Result<()>>().await;
            }
            let jobs = archive::jobs(&file, &spec)?;
            if !jobs.is_empty() {
                let op = operator(project.name())?;
                tokio::spawn(archive::watch(op, jobs, false));
            }
            let mut routes = vec![];
            for p in project.workload().services.values().flat_map(|s| &s.ports) {
                let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, p.host)).await?;
                println!("127.0.0.1:{} -> fleet", p.host);
                routes.push(tokio::spawn(wire::route(listener, p.host, t.clone(), None)));
            }
            let route = routes.pop().context("no published ports")?;
            route.await?;
            bail!("forwarding listener closed")
        })?;
    }
    Ok(0)
}

#[derive(Serialize, Deserialize)]
enum Request {
    Dashboard,
    TrafficDashboard,
    Operate {
        id: String,
        change: console::Proposal,
        expect: Option<String>,
        additions: membership::Additions,
    },
    CancelRollout {
        expect: String,
    },
    Coordinate(coordination::Action),
    Certificate,
    Traffic {
        json: bool,
    },
    Storage {
        json: bool,
    },
    Scrub,
    Vault {
        name: String,
        expect: Option<String>,
        id: String,
        change: Option<archive::Action>,
    },
    Protect {
        id: String,
        op: archive::Action,
    },
    Inspect {
        name: String,
        version: Option<u64>,
        list: bool,
    },
    Apply {
        id: String,
        deployment: Box<Deployment>,
        preview: Option<bool>,
        epoch: u64,
        additions: membership::Additions,
    },
    Down(String),
    Status,
}
#[derive(Serialize, Deserialize)]
enum Reply {
    Dashboard {
        roster: membership::Roster,
        data: serde_json::Value,
    },
    Granted(bool),
    Certificate(Box<coordination::Certificate>),
    Manifest(Box<locker_core::storage::Tree>),
    Redirect(Option<String>),
    Accepted,
    Error(String),
    Text(String),
    Status {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ingress: Option<Box<gateway::Snapshot>>,
        id: String,
        pending: bool,
        active: bool,
        gc: u64,
        roster: membership::Roster,
        awaiting_join: bool,
        error: Option<String>,
        text: String,
    },
}

fn rows(
    project: &Project,
    dest: &Placement,
    action: impl Fn(&Slot, &str) -> &'static str,
) -> Vec<Row> {
    dest.iter()
        .map(|(slot, node)| Row {
            slot: slot.clone(),
            node: node.clone(),
            action: action(slot, node),
            ports: project.workload().services[&slot.service]
                .ports
                .iter()
                .map(|p| p.host)
                .collect(),
        })
        .collect()
}

pub(super) fn plan(project: &Project, spec: &Cluster, json: bool) -> Result<u8> {
    let dest = schedule::place(project, spec, None, &Placement::new())?;
    println!(
        "{}",
        disk::preview(
            report(project.name(), &rows(project, &dest, |_, _| "place"), json)?,
            json,
            project,
            spec,
            None,
            &dest
        )?
    );
    Ok(0)
}

fn credentials() -> Option<PathBuf> {
    std::env::var_os("LOCKER_FLEET_IDENTITY").map(PathBuf::from)
}
fn operator(project: &str) -> Result<Arc<Transport>> {
    let file = credentials()
        .context("set LOCKER_FLEET_IDENTITY to the operator.locker-id from locker fleet init")?;
    let t = Transport::load(&file, true)?;
    ensure!(
        t.id.project == project,
        "operator identity belongs to project {}",
        t.id.project
    );
    Ok(t)
}
pub(crate) fn selected(project: &str) -> Result<bool> {
    match credentials() {
        Some(path) => Ok(Transport::load(&path, true)?.id.project == project),
        None => Ok(false),
    }
}

fn request_id() -> Result<String> {
    let mut bytes = [0; 16];
    super::random(&mut bytes)?;
    Ok(digest(&bytes))
}

async fn contact(t: &Transport, req: &Request, preferred: &mut Option<String>) -> Result<Reply> {
    let start = Instant::now();
    let mut last = "no elected leader".to_string();
    while start.elapsed() < Duration::from_secs(15) {
        let roster = t.directory();
        let mut names: Vec<_> = roster.voters().collect();
        names.sort_by_key(|n| Some(*n) != preferred.as_ref());
        for n in names {
            match wire::admin(t, n, req).await {
                Ok(Reply::Redirect(leader)) => {
                    *preferred = leader;
                }
                Ok(Reply::Error(s)) if s == "no live majority" => last = s,
                Ok(Reply::Error(s)) => bail!(s),
                Ok(r) => {
                    if let Reply::Status { roster, .. } | Reply::Dashboard { roster, .. } = &r {
                        t.install(roster.clone())?;
                    }
                    *preferred = Some(n.clone());
                    return Ok(r);
                }
                Err(e) => last = format!("{n}: {e:#}"),
            }
        }
        tokio::time::sleep(Duration::from_millis(220)).await;
    }
    bail!("cluster unavailable. {last}")
}

fn execute(t: &Transport, req: Request) -> Result<u8> {
    runtime()?.block_on(async {
        let mut preferred = None;
        let response = contact(t, &req, &mut preferred).await?;
        match response {
            Reply::Text(text) | Reply::Status { text, .. } => println!("{text}"),
            Reply::Accepted => {
                let (target, down) = match &req {
                    Request::Apply { id, .. } => (id, false),
                    Request::Down(id) => (id, true),
                    Request::Protect{id,..}=>(id,true),
                    _ => bail!("invalid manager response"),
                };
                let start = Instant::now();
                let mut seen = false;
                loop {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    if let Reply::Status {
                        id,
                        pending,
                        awaiting_join,
                        error,
                        text,
                        ..
                    } = contact(t, &Request::Status, &mut preferred).await?
                    {
                        if &id == target {
                            seen = true;
                            if let Some(err) = error {
                                bail!("rollout rolled back: {err}");
                            }
                            if awaiting_join {
                                println!("{text}\nWaiting for new machines. On each, run locker node join --ticket <ticket> --state <dir> and locker node serve --state <dir>. Rebalancing resumes automatically.");
                                break;
                            }
                            if !pending {
                                println!("{text}");
                                break;
                            }
                        } else {
                            ensure!(
                                !seen && start.elapsed() < Duration::from_secs(20),
                                "command superseded or unconfirmed. Check locker ps"
                            );
                        }
                    }
                    ensure!(
                        start.elapsed() < Duration::from_secs(if down { 25 } else { 8400 }),
                        "command timed out. Check locker ps"
                    );
                }
            }
            _ => bail!("unexpected manager response"),
        }
        Ok(0)
    })
}

pub(crate) fn deploy(bundle: Bundle, mut cluster: Cluster, preview: Option<bool>) -> Result<u8> {
    if preview.is_none() {
        // A test plan is operator-local and never changes a deployed revision.
        cluster.chaos = None;
        cluster.availability = None;
    }
    if let Some(json) = preview
        && credentials().is_none()
    {
        return plan(&bundle.project, &cluster, json);
    }
    let t = operator(bundle.project.name())?;
    runtime()?.block_on(contact(&t, &Request::Status, &mut None))?;
    let epoch = t.directory().epoch;
    let additions = if preview.is_none() {
        t.invite(&cluster)?
    } else {
        BTreeMap::new()
    };
    execute(
        &t,
        Request::Apply {
            id: request_id()?,
            epoch,
            additions,
            deployment: Box::new(Deployment { bundle, cluster }),
            preview,
        },
    )
}
pub(crate) fn manage(project: &str, op: &str) -> Result<u8> {
    let t = operator(project)?;
    execute(
        &t,
        match op {
            "ps" => Request::Status,
            "down" => Request::Down(request_id()?),
            _ => bail!("remote log collection is not supported yet"),
        },
    )
}

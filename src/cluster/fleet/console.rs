//! Operator dashboard. Never send the committed bundle, credentials or service
//! environment back to the webview. Changes use the normal leader admission path.
use super::*;
use membership::Roster;
use serde_json::{Value, json};
use state::Data;
pub(super) mod traffic;

#[derive(clap::Args)]
pub(crate) struct Options {
    /// Check a new project before issuing credentials
    #[arg(long, conflicts_with_all=["identity_info","file","scale","storage","cancel","add_node","remove_node","ticket","task"])]
    setup: Option<PathBuf>,
    #[arg(long,requires_all=["setup","expect"])]
    out: Option<PathBuf>,
    #[arg(long, requires = "pin", hide = true)]
    ticket: Option<String>,
    #[arg(long, requires = "ticket", hide = true)]
    serial: Option<u64>,
    #[arg(long,requires_all=["pin","node"],allow_hyphen_values=true,hide=true)]
    task: Option<String>,
    #[arg(long, requires = "task", hide = true)]
    node: Option<String>,
    #[arg(long, requires = "task", allow_hyphen_values = true, hide = true)]
    shell: Option<String>,
    #[arg(long,requires_all=["address","slots"],conflicts_with_all=["file","scale","remove_node","storage","cancel"])]
    add_node: Option<String>,
    #[arg(long, requires = "add_node")]
    address: Option<std::net::SocketAddr>,
    #[arg(long,requires="add_node",value_parser=clap::value_parser!(u16).range(1..=64))]
    slots: Option<u16>,
    #[arg(long,conflicts_with_all=["file","scale","storage","cancel"])]
    remove_node: Option<String>,
    /// Identify an operator file locally without contacting peers
    #[arg(long, conflicts_with_all=["storage","file","scale","cancel","expect"])]
    identity_info: bool,
    /// Require this enrolled operator fingerprint
    #[arg(long, allow_hyphen_values = true)]
    pin: Option<String>,
    /// Include fresh verification proofs from storage owners
    #[arg(long, conflicts_with_all=["file","scale","cancel","expect"])]
    storage: bool,
    #[arg(long,conflicts_with_all=["file","scale","cancel","expect","vault","storage","identity_info","setup","ticket","task","add_node","remove_node"])]
    traffic: bool,
    #[arg(long,hide=true,requires="pin",conflicts_with_all=["traffic","file","scale","cancel","vault","storage","identity_info","setup","ticket","task","add_node","remove_node"])]
    traffic_change: Option<String>,
    #[arg(long,hide=true,requires="pin",conflicts_with_all=["traffic","traffic_change","file","scale","cancel","expect","vault","storage","identity_info","setup","ticket","task","add_node","remove_node"])]
    listen: Option<String>,
    #[arg(long, hide = true, requires = "listen")]
    gateway: Option<String>,
    #[arg(long,hide=true,requires_all=["pin","volume","vault_action"],conflicts_with_all=["file","scale","storage","cancel","ticket","task","identity_info","setup","add_node","remove_node"])]
    vault: Option<PathBuf>,
    #[arg(long, hide = true, requires = "vault")]
    volume: Option<String>,
    #[arg(long, hide = true, requires = "vault")]
    vault_action: Option<String>,
    #[arg(long, hide = true, requires = "vault")]
    point: Option<String>,
    /// Review a native deployment, including membership changes
    #[arg(short, long, conflicts_with_all=["scale","cancel"])]
    file: Option<PathBuf>,
    /// Scale a stateless service from its committed configuration
    #[arg(long, requires = "replicas", conflicts_with = "cancel")]
    scale: Option<String>,
    #[arg(long, requires="scale", value_parser=clap::value_parser!(u16).range(1..=64))]
    replicas: Option<u16>,
    /// Submit precisely the preview with this review token
    #[arg(long, allow_hyphen_values = true)]
    expect: Option<String>,
    /// Roll back an in-progress update using its dashboard token
    #[arg(long, conflicts_with = "expect", allow_hyphen_values = true)]
    cancel: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Proposal {
    Deploy(Box<Deployment>),
    Traffic(Box<traffic::Edit>),
    Scale {
        service: String,
        replicas: u16,
    },
    Member {
        name: String,
        add: Option<(std::net::SocketAddr, u16)>,
    },
}

impl Proposal {
    pub fn resolve(self, s: &Data) -> Result<Box<Deployment>> {
        match self {
            Self::Deploy(d) => Ok(d),
            Self::Traffic(change) => change.resolve(s),
            Self::Member { name, add } => {
                let old = &s
                    .world
                    .active
                    .as_ref()
                    .context("Deploy a project first")?
                    .deployment;
                let mut cluster = old.cluster.clone();
                if let Some((addr, slots)) = add {
                    ensure!(
                        !cluster.nodes.contains_key(&name),
                        "Node already configured"
                    );
                    cluster.peers.insert(name.clone(), addr);
                    cluster.nodes.insert(name, slots);
                } else {
                    ensure!(cluster.nodes.remove(&name).is_some(), "Unknown node");
                    cluster.peers.remove(&name);
                    cluster.capacity.remove(&name);
                    cluster.storage_nodes.remove(&name);
                }
                cluster.validate(&old.bundle.project)?;
                Ok(Box::new(Deployment {
                    cluster,
                    bundle: Bundle {
                        project: scaling::resize(&old.bundle.project, &BTreeMap::new())?,
                        files: old.bundle.files.clone(),
                        bind_root: old.bundle.bind_root.clone(),
                    },
                }))
            }
            Self::Scale { service, replicas } => {
                let old = &s
                    .world
                    .active
                    .as_ref()
                    .context("No active deployment")?
                    .deployment;
                let spec = old
                    .bundle
                    .project
                    .workload()
                    .services
                    .get(&service)
                    .context("Unknown service")?;
                ensure!(
                    !old.cluster.global.contains(&service),
                    "A global service runs once per eligible node"
                );
                ensure!(spec.volumes.is_empty(), "A volume has a single writer");
                ensure!(
                    !old.cluster.autoscale.contains_key(&service),
                    "Change autoscaling bounds in locker.toml"
                );
                ensure!((1..=64).contains(&replicas), "Choose 1–64 replicas");
                ensure!(spec.replicas != replicas, "Already at {replicas} replicas");
                let project =
                    scaling::resize(&old.bundle.project, &BTreeMap::from([(service, replicas)]))?;
                Ok(Box::new(Deployment {
                    cluster: old.cluster.clone(),
                    bundle: Bundle {
                        project,
                        files: old.bundle.files.clone(),
                        bind_root: old.bundle.bind_root.clone(),
                    },
                }))
            }
        }
    }
}

// Index changes on promotions, placement and new deployments. Routine volume
// writes and ingress receipts must not invalidate a reviewed rollout.
pub(super) fn token(
    s: &Data,
    roster: &Roster,
    pin: &str,
    d: &Deployment,
    rows: &[Row],
) -> Result<String> {
    Ok(digest(&serde_json::to_vec(&(
        pin,
        s.term,
        roster.epoch,
        s.world.index,
        &s.world.id,
        d,
        rows,
    ))?))
}

pub(super) fn cancel_token(s: &Data, roster: &Roster, pin: &str) -> Option<String> {
    let w = &s.world;
    (w.next.is_some() && w.active.is_some() && !w.draining && w.goal.is_none()).then(|| {
        digest(
            format!(
                "rollback/{pin}/{}/{}/{}/{}",
                s.term, roster.epoch, w.index, w.id
            )
            .as_bytes(),
        )
    })
}

pub(super) fn snapshot(s: &Data, roster: &Roster, t: &Transport, problem: Option<&str>) -> Value {
    let w = &s.world;
    let desired = w.next.as_ref().or(w.active.as_ref());
    let mut nodes = Vec::new();
    let mut services = Vec::new();
    let mut tasks = Vec::new();
    let mut live_voters = 0usize;
    for (name, p) in &roster.members {
        let h = s.health(name);
        if p.voter && h.is_some() {
            live_voters += 1
        }
        let role = if !p.voter {
            "learner"
        } else if w.leaving(name) {
            "draining"
        } else {
            "voter"
        };
        let config = desired.map(|r| &r.deployment.cluster);
        nodes.push(json!({"name":name,"serial":p.id,"address":p.addr,"online":h.is_some(),"role":role,
            "leader":name==&t.id.name,"budget":h.map(|v|v.budget),"applied":h.map(|v|v.applied),
            "slots":config.and_then(|c|c.nodes.get(name)), "limits":config.and_then(|c|c.capacity.get(name)),
            "pressure":h.is_some_and(|v|v.budget.pressure),"integrity_alert":h.is_some_and(|v|v.storage.last_error.is_some())}));
    }
    if let Some(r) = desired {
        let d = &r.deployment;
        for (name, spec) in &d.bundle.project.workload().services {
            let policy = d.cluster.autoscale.get(name);
            services.push(json!({"name":name,"image":spec.image,"replicas":r.tasks.iter().filter(|t|t.slot.service==*name).count(),"global":d.cluster.global.contains(name),
                "ready":r.tasks.iter().filter(|task|task.slot.service==*name && s.ready(task)).count(),
                "ports":spec.ports.iter().map(|p|p.host).collect::<Vec<_>>(),
                "stateful":!spec.volumes.is_empty(),"probed":spec.healthcheck.is_some(),"autoscale":policy}));
        }
        for (i, task) in r.tasks.iter().enumerate() {
            let step = if w.next.is_none() {
                "active"
            } else if i < w.promoted {
                "promoted"
            } else if i == w.promoted {
                "checking"
            } else {
                "queued"
            };
            tasks.push(
                json!({"service":task.slot.service,"number":task.slot.number,
                "node":task.node,"key":task.key,"ready":s.ready(task),"step":step}),
            );
        }
    }
    let phase = if w.next.is_some() {
        "rolling"
    } else if w.goal.is_some() {
        "joining"
    } else if w.draining {
        "draining"
    } else if w.error.is_some() {
        "rolled back"
    } else if w.active.is_some() {
        "active"
    } else {
        "idle"
    };
    json!({"version":1,"project":t.id.project,"leader":t.id.name,"term":s.term,"epoch":roster.epoch,
        "revision":w.index,"commit":w.applied,"deployment":w.id,"phase":phase,
        "pending":w.next.is_some()||w.goal.is_some()||w.draining,"promoted":w.promoted,
        "cancel":cancel_token(s,roster,t.operator_pin()),"error":w.error,"problem":problem,
        "nodes":nodes,"voters":roster.voters().count(),"live_voters":live_voters,
        "services":services,"tasks":tasks,"volumes":s.disks.len()})
}

async fn query(t: &Transport, req: &Request, leader: &mut Option<String>) -> Result<Reply> {
    tokio::time::timeout(Duration::from_secs(8),contact(t,req,leader)).await
        .context("No response from a majority. Check connectivity and that the nodes support fleet console.")?
}

async fn run_connected(t: &Transport, options: Options) -> Result<Value> {
    let mut leader = None;
    let project = &t.id.project;
    if options.identity_info {
        return Ok(
            json!({"version":1,"project":project,"pin":t.operator_pin(),"peers":t.directory().addresses(),"serials":t.directory().members.iter().map(|(n,p)|(n,p.id)).collect::<BTreeMap<_,_>>()}),
        );
    }
    if let Some(expect) = options.cancel {
        ensure!(
            matches!(
                query(t, &Request::CancelRollout { expect }, &mut leader).await?,
                Reply::Accepted
            ),
            "Rollback was not acknowledged"
        );
        return Ok(json!({"version":1,"project":project,"submitted":"rollback"}));
    }
    let change = if let Some(raw) = options.traffic_change {
        ensure!(raw.len() <= 4096, "Traffic change too large");
        Proposal::Traffic(serde_json::from_str(&raw)?)
    } else if let Some(file) = options.file {
        ensure!(
            file.extension()
                .is_some_and(|v| v.eq_ignore_ascii_case("toml")),
            "Choose a native locker.toml"
        );
        let (bundle, spec, _) = crate::bundle_project(&file, None, None, true)?;
        ensure!(
            bundle.project.name() == project,
            "Project {} does not match this operator ({project})",
            bundle.project.name()
        );
        let mut cluster = spec.context("Select a native cluster file")?;
        ensure!(
            !cluster.peers.is_empty(),
            "Add cluster.peers for a native fleet"
        );
        cluster.chaos = None;
        cluster.availability = None;
        Proposal::Deploy(Box::new(Deployment { bundle, cluster }))
    } else if let Some(name) = options.add_node {
        Proposal::Member {
            name,
            add: Some((
                options.address.context("Enter a peer address")?,
                options.slots.context("Enter slot count")?,
            )),
        }
    } else if let Some(name) = options.remove_node {
        Proposal::Member { name, add: None }
    } else if let Some(service) = options.scale {
        Proposal::Scale {
            service,
            replicas: options.replicas.context("Choose a replica count")?,
        }
    } else {
        ensure!(options.expect.is_none(), "Select a change to submit");
        let request = if options.traffic {
            Request::TrafficDashboard
        } else {
            Request::Dashboard
        };
        let Reply::Dashboard { mut data, .. } = query(t, &request, &mut leader).await? else {
            bail!("Unexpected dashboard reply")
        };
        ensure!(
            data["project"] == *project && data["version"] == 1,
            "Wrong fleet or console version"
        );
        if options.storage {
            let Reply::Text(body) = query(t, &Request::Storage { json: true }, &mut leader).await?
            else {
                bail!("Unexpected storage reply")
            };
            let view: Value = serde_json::from_str(&body)?;
            ensure!(
                data["leader"] == view["leader"] && data["term"] == view["term"],
                "Leader changed during storage check. Refresh again."
            );
            data["storage"] = view;
        }
        return Ok(data);
    };
    let id = request_id()?;
    let mut req = Request::Operate {
        id: id.clone(),
        change,
        expect: None,
        additions: BTreeMap::new(),
    };
    // Verify before issuing any join tickets. The leader then checks the token
    // again while admitting the exact same in-memory bundle for commit.
    let Reply::Text(body) = query(t, &req, &mut leader).await? else {
        bail!("Unexpected preview reply")
    };
    let review: Value = serde_json::from_str(&body)?;
    let Some(token) = options.expect else {
        return Ok(review);
    };
    ensure!(
        review["review"] == token && review["changed"] == true,
        "Plan changed or already applied. Review again."
    );
    if let Request::Operate {
        change,
        expect,
        additions,
        ..
    } = &mut req
    {
        if matches!(change, Proposal::Deploy(_) | Proposal::Member { .. }) {
            query(t, &Request::Status, &mut leader).await?;
            ensure!(
                review["epoch"] == t.directory().epoch,
                "Membership changed. Review again."
            );
            *additions = t.invite_peers(&serde_json::from_value(review["peers"].clone())?)?;
        }
        *expect = Some(token);
    }
    ensure!(
        matches!(query(t, &req, &mut leader).await?, Reply::Accepted),
        "Deployment not acknowledged. Refresh the fleet."
    );
    Ok(json!({"version":1,"project":project,"submitted":id}))
}

pub(super) fn run(options: Options) -> Result<u8> {
    if let Some(file) = options.setup {
        ensure!(
            file.extension()
                .is_some_and(|v| v.eq_ignore_ascii_case("toml")),
            "Select a native locker.toml"
        );
        let (bundle, spec, _) = crate::bundle_project(&file, None, None, true)?;
        let spec = spec.context("Select a project with [cluster.nodes] and [cluster.peers]")?;
        ensure!(!spec.peers.is_empty(), "Add [cluster.peers] first");
        schedule::place(&bundle.project, &spec, None, &Placement::new())?;
        let review = digest(&serde_json::to_vec(&(&bundle, &spec))?);
        if let Some(out) = options.out {
            ensure!(
                options.expect.as_ref() == Some(&review),
                "Project changed. Preview setup again."
            );
            identity::create(&out, bundle.project.name(), &spec)?;
        }
        println!(
            "{}",
            json!({"version":1,"project":bundle.project.name(),"peers":spec.peers,"slots":spec.nodes,"review":review})
        );
        return Ok(0);
    }
    let file =
        credentials().context("Select an operator.locker-id or set LOCKER_FLEET_IDENTITY")?;
    let t = Transport::load(&file, true)?;
    ensure!(
        options
            .pin
            .as_ref()
            .is_none_or(|pin| pin == t.operator_pin()),
        "Operator identity changed. Reconnect the fleet."
    );
    if let Some(expected) = options.listen {
        runtime()?.block_on(traffic::serve(t, &file, &expected, options.gateway))?;
    } else if let Some(dir) = options.vault {
        let result = runtime()?.block_on(archive::desktop::operate(
            &t,
            &dir,
            &options.volume.context("Choose a volume")?,
            &options.vault_action.context("Choose an action")?,
            options.point.as_deref(),
            options.expect.as_deref(),
        ))?;
        println!("{result}");
    } else if let Some(name) = options.ticket {
        use std::io::Write;
        std::io::stdout()
            .write_all(&t.ticket(&name, options.serial.context("Missing ticket serial")?)?)?;
    } else if let Some(key) = options.task {
        if let Some(data) = runtime()?.block_on(wire::replica_tools(
            &t,
            &options.node.context("Missing node")?,
            &key,
            options.shell,
        ))? {
            println!(
                "{}",
                json!({"version":1,"project":t.id.project,"tools":data})
            );
        }
    } else {
        println!("{}", runtime()?.block_on(run_connected(&t, options))?);
    }
    Ok(0)
}

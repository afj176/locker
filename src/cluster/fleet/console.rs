//! Operator dashboard. Never send the committed bundle, credentials or service
//! environment back to the webview. Changes use the normal leader admission path.
use super::*;
use membership::Roster;
use serde_json::{Value, json};
use state::Data;

#[derive(clap::Args)]
pub(crate) struct Options {
    /// Identify an operator file locally without contacting peers
    #[arg(long, conflicts_with_all=["storage","file","scale","cancel","expect"])]
    identity_info: bool,
    /// Require this enrolled operator fingerprint
    #[arg(long, allow_hyphen_values = true)]
    pin: Option<String>,
    /// Include fresh verification proofs from storage owners
    #[arg(long, conflicts_with_all=["file","scale","cancel","expect"])]
    storage: bool,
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
    Scale { service: String, replicas: u16 },
}

impl Proposal {
    pub fn resolve(self, s: &Data) -> Result<Box<Deployment>> {
        match self {
            Self::Deploy(d) => Ok(d),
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
        nodes.push(json!({"name":name,"address":p.addr,"online":h.is_some(),"role":role,
            "leader":name==&t.id.name,"budget":h.map(|v|v.budget),"applied":h.map(|v|v.applied),
            "slots":config.and_then(|c|c.nodes.get(name)), "limits":config.and_then(|c|c.capacity.get(name)),
            "pressure":h.is_some_and(|v|v.budget.pressure),"integrity_alert":h.is_some_and(|v|v.storage.last_error.is_some())}));
    }
    if let Some(r) = desired {
        let d = &r.deployment;
        for (name, spec) in &d.bundle.project.workload().services {
            let policy = d.cluster.autoscale.get(name);
            services.push(json!({"name":name,"image":spec.image,"replicas":spec.replicas,
                "ready":r.tasks.iter().filter(|task|task.slot.service==*name && s.ready(task)).count(),
                "ports":spec.ports.iter().map(|p|p.host).collect::<Vec<_>>(),
                "stateful":!spec.volumes.is_empty(),"autoscale":policy}));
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
                "node":task.node,"ready":s.ready(task),"step":step}),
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
        return Ok(json!({"version":1,"project":project,"pin":t.operator_pin()}));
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
    let change = if let Some(file) = options.file {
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
    } else if let Some(service) = options.scale {
        Proposal::Scale {
            service,
            replicas: options.replicas.context("Choose a replica count")?,
        }
    } else {
        ensure!(options.expect.is_none(), "Select a change to submit");
        let Reply::Dashboard { mut data, .. } = query(t, &Request::Dashboard, &mut leader).await?
        else {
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
        if let Proposal::Deploy(d) = change {
            query(t, &Request::Status, &mut leader).await?;
            ensure!(
                review["epoch"] == t.directory().epoch,
                "Membership changed. Review again."
            );
            *additions = t.invite(&d.cluster)?;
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
    println!("{}", runtime()?.block_on(run_connected(&t, options))?);
    Ok(0)
}

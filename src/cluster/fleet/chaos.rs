//! Explicit local failure drills. A normal up, join or restart never runs a drill.
use super::*;
use lab::Lab;
use serde_json::{Value, json};
use tokio::time::sleep;
pub(super) mod availability;
mod lab;
mod probe;

// A lab child also exits if the CLI is interrupted before the Drop guard runs.
pub fn watch_parent() {
    std::thread::spawn(|| {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        std::process::exit(0);
    });
}

#[derive(Deserialize)]
struct Sample {
    leader: String,
    health: String,
    verified_owners: usize,
    nodes: BTreeMap<String, NodeStatus>,
    volumes: BTreeMap<String, Volume>,
    failure_detection: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct NodeStatus {
    online: bool,
    free_mib: Option<u64>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Volume {
    writer: Option<String>,
    writer_epoch: Option<u64>,
    writer_ready: bool,
    version: u64,
    warm_standbys: Vec<String>,
    promoted_from_standby: bool,
}

impl Volume {
    fn node(&self) -> Result<&str> {
        self.writer.as_deref().context("no assigned writer")
    }
}

struct Drill {
    name: String,
    file: Option<String>,
    warm: usize,
    load: u64,
    limit: u64,
    lab: Lab,
}

impl Drill {
    async fn settled(&mut self) -> Result<Sample> {
        let start = Instant::now();
        loop {
            let s = self.lab.sample().await?;
            if s.health == "healthy"
                && s.verified_owners == 3
                && s.nodes.values().all(|n| n.online)
                && s.volumes
                    .get(&self.name)
                    .is_some_and(|v| v.writer_ready && v.warm_standbys.len() == self.warm)
            {
                return Ok(s);
            }
            ensure!(
                start.elapsed() < Duration::from_secs(45),
                "local fleet failed to settle, health {}, verified {}, volume {}. Check image, FUSE and spare capacity",
                s.health,
                s.verified_owners,
                serde_json::to_string(&s.volumes)?
            );
            sleep(Duration::from_millis(100)).await;
        }
    }

    async fn pulse(&mut self) -> Result<Option<probe::Pulse>> {
        probe::read(&mut self.lab, &self.name, self.file.as_deref()).await
    }

    async fn load(&mut self) -> Result<(Sample, Value)> {
        let s = self.settled().await?;
        let v = &s.volumes[&self.name];
        let initial = self.pulse().await?;
        let start = Instant::now();
        let mut previous = v.version;
        let mut intervals = vec![];
        for _ in 0..self.load {
            sleep(Duration::from_secs(1)).await;
            let sample = self.lab.sample().await?;
            let next = sample
                .volumes
                .get(&self.name)
                .context("lost volume during load")?;
            ensure!(
                next.writer_epoch == v.writer_epoch && next.writer_ready && next.version > previous,
                "unexpected failover or no sustained writes"
            );
            intervals.push(next.version - previous);
            previous = next.version;
        }
        let end = self.pulse().await?;
        let elapsed = start.elapsed().as_secs_f64();
        let count = match (&initial, &end) {
            (Some(a), Some(b)) => {
                ensure!(
                    a.first_ns == b.first_ns && b.sequence > a.sequence,
                    "probe stalled or restarted during load"
                );
                Some(b.sequence - a.sequence)
            }
            _ => None,
        };
        let next = self.settled().await?;
        ensure!(
            next.volumes[&self.name].writer_epoch == v.writer_epoch,
            "unexpected writer change"
        );
        Ok((
            next,
            json!({"duration_ms": (elapsed * 1000.).round() as u64,
            "version_deltas":intervals,"writes":count,"writes_per_second":count.map(|n|(n as f64/elapsed).round() as u64)}),
        ))
    }

    async fn jitter(&mut self, before: &Sample) -> Result<Value> {
        let v = &before.volumes[&self.name];
        let target = v
            .warm_standbys
            .iter()
            .find(|n| **n != before.leader)
            .context("need a standby separate from the leader")?;
        let original = &before.failure_detection[target];
        let base = original["expiry_ms"].as_u64().context("no expiry")?;
        let pause = base * 2 / 3;
        self.lab.pause(target);
        sleep(Duration::from_millis(pause)).await;
        let blocked = self.lab.resume(target)?;
        let start = Instant::now();
        let mut peak = base;
        loop {
            let s = self.lab.sample().await?;
            let w = &s.volumes[&self.name];
            ensure!(
                w.writer_epoch == v.writer_epoch
                    && s.leader == before.leader
                    && s.nodes[target].online,
                "transient delay caused eviction or election"
            );
            let link = &s.failure_detection[target];
            peak = peak.max(link["expiry_ms"].as_u64().unwrap_or_default());
            if link["unstable"] == true
                && peak > base
                && !w.warm_standbys.contains(target)
                && w.warm_standbys.len() == self.warm
                && w.version > v.version
            {
                return Ok(json!({"peer":target,"pause_ms":pause,"held_reads":blocked,
                    "expiry_before_ms":base,"peak_expiry_ms":peak,
                    "before":v.warm_standbys,"after":w.warm_standbys,"writer_epoch":w.writer_epoch,
                    "version_delta":w.version-v.version}));
            }
            ensure!(
                start.elapsed() < Duration::from_secs(4),
                "delay did not widen expiry and move a standby, link {link} standbys {:?}",
                w.warm_standbys
            );
            sleep(Duration::from_millis(25)).await;
        }
    }

    async fn takeover(
        &mut self,
        before: &Sample,
        trigger: u64,
        previous: Option<&probe::Pulse>,
    ) -> Result<(Sample, Value)> {
        let old = &before.volumes[&self.name];
        loop {
            let s = self.lab.sample().await?;
            let w = s
                .volumes
                .get(&self.name)
                .context("missing assigned volume")?;
            let observed = (probe::now() - trigger) as f64 / 1e6;
            if w.writer_epoch > old.writer_epoch
                && w.writer != old.writer
                && w.writer_ready
                && w.version >= old.version + 3
            {
                ensure!(w.promoted_from_standby, "replacement used a cold start");
                let current = self.pulse().await?;
                let mut resumed = observed;
                if let (Some(a), Some(b)) = (previous, &current) {
                    ensure!(
                        b.first_ns > trigger
                            && b.first_sequence > a.sequence
                            && b.prior_ns >= a.last_ns,
                        "stale pulse or counter rollback"
                    );
                    resumed = (b.first_ns - trigger) as f64 / 1e6;
                }
                let evidence = json!({"from":old.node()?, "to":w.node()?, "leader_before":before.leader,
                    "leader_after":s.leader,"old_epoch":old.writer_epoch, "new_epoch":w.writer_epoch,
                    "warm":w.promoted_from_standby, "fault_ns":trigger,
                    "failover_ms":resumed, "observed_ready_ms":observed,
                    "ack_gap_ms":current.as_ref().map(probe::Pulse::gap_ms),
                    "pulse_before":previous,"pulse_after":current,"passed":resumed < self.limit as f64});
                return Ok((s, evidence));
            }
            ensure!(
                observed < 30000.,
                "timeout waiting for a ready writer and committed writes"
            );
            sleep(Duration::from_millis(20)).await;
        }
    }

    async fn trial(&mut self, case: &str) -> Result<Value> {
        let (mut before, load) = self.load().await?;
        let mut failures = vec![];
        let mut jitter = None;
        let mut held = None;
        let mut stopped = vec![];
        if case == "jitter" {
            jitter = Some(self.jitter(&before).await?);
            // Observe the cooldown without treating the link as a failed peer.
            sleep(Duration::from_secs(6)).await;
        } else {
            for _ in 0..if case == "cascade" { 2 } else { 1 } {
                let writer = before.volumes[&self.name].node()?.to_owned();
                let prior = self.pulse().await?;
                let trigger = probe::now();
                if case == "partition" {
                    self.lab.pause(&writer);
                } else {
                    if case == "leader_writer" {
                        ensure!(
                            before.leader != writer,
                            "leader and writer must be different voters for this fault"
                        );
                        self.lab.stop(&before.leader)?;
                        stopped.push(before.leader.clone());
                    }
                    self.lab.stop(&writer)?;
                    stopped.push(writer.clone());
                }
                let (next, event) = self.takeover(&before, trigger, prior.as_ref()).await?;
                failures.push(event);
                before = next;
                if case == "partition" {
                    held = Some(self.lab.resume(&writer)?);
                }
            }
            for node in &stopped {
                self.lab.start(node)?;
            }
        }
        let recovered = self.settled().await?;
        let end = &recovered.volumes[&self.name];
        if let Some(ref mut change) = jitter {
            let target = change["peer"].as_str().context("missing jitter target")?;
            let link = &recovered.failure_detection[target];
            ensure!(
                link["unstable"] == false
                    && link["expiry_ms"].as_u64() < change["peak_expiry_ms"].as_u64(),
                "jitter did not subside after the pause"
            );
            change["expiry_after_ms"] = link["expiry_ms"].clone();
        }
        ensure!(
            end.writer_epoch == before.volumes[&self.name].writer_epoch,
            "unnecessary writer move on heal"
        );
        let pulse = self.pulse().await?;
        if let (Some(previous), Some(p)) = (failures.last(), &pulse) {
            ensure!(
                previous["pulse_after"]["first_ns"] == p.first_ns
                    && previous["pulse_after"]["sequence"]
                        .as_u64()
                        .is_some_and(|n| p.sequence >= n),
                "probe restarted or rolled back on heal"
            );
        }
        let passed = failures.iter().all(|h| h["passed"] == true);
        Ok(
            json!({"scenario":case,"load":load,"jitter":jitter,"handoffs":failures,
            "partition_held_reads":held,"final":end,"health":recovered.health,
            "verified_owners":recovered.verified_owners,"pulse":pulse,"passed":passed}),
        )
    }
}

pub fn validate(project: &Project, spec: &Cluster) -> Result<()> {
    let plan = spec
        .chaos
        .as_ref()
        .context("add [cluster.chaos] to locker.toml")?;
    let p = spec.storage_policy;
    ensure!(
        spec.peers.len() == 5
            && p.replicas == Some(3)
            && p.warm_standbys == 2
            && spec.storage.len() == 1
            && project.services().len() == 1,
        "local chaos requires five peers, three copies, two standbys and a single isolated volume writer"
    );
    let svc = project
        .workload()
        .services
        .values()
        .next()
        .context("no writer")?;
    ensure!(
        svc.isolated
            && !svc.egress
            && svc.ports.is_empty()
            && svc.volumes.len() == 1
            && svc.files.is_empty(),
        "use an isolated named-volume writer without ports, egress or external files"
    );
    if plan.scenarios.iter().any(|s| s == "jitter") {
        ensure!(
            p.adaptive_failover && p.predictive_standbys && p.failover_ms >= 500,
            "jitter needs adaptive_failover, predictive_standbys and failover_ms >= 500"
        );
    }
    project.validate_execution()?;
    Ok(())
}

pub async fn run(project: Project, mut spec: Cluster, json: bool) -> Result<u8> {
    validate(&project, &spec)?;
    let plan = spec.chaos.take().unwrap();
    let assignment = schedule::place(&project, &spec, None, &Placement::new())?;
    let writer = assignment.values().next().context("no planned writer")?;
    let volume = spec.storage.keys().next().unwrap().clone();
    let mut lab = Lab::create(&project, &mut spec).await?;
    let mut names: Vec<_> = spec.peers.keys().collect();
    names.sort_by_key(|n| *n == writer);
    for name in &names[..3] {
        lab.start(name)?;
    }
    // Elect away from the intended writer before starting the other two voters.
    lab.sample().await?;
    for name in &names[3..] {
        lab.start(name)?;
    }
    let start = Instant::now();
    while lab
        .sample()
        .await?
        .nodes
        .values()
        .filter(|n| {
            n.online
                && n.free_mib
                    .is_some_and(|f| f >= spec.storage_policy.min_free_mib)
        })
        .count()
        != 5
    {
        ensure!(
            start.elapsed() < Duration::from_secs(20),
            "voters failed to join with sufficient free disk"
        );
        sleep(Duration::from_millis(75)).await;
    }
    let bundle = Bundle {
        project,
        files: BTreeMap::new(),
        bind_root: None,
    };
    let policy = spec.storage_policy;
    let request = Request::Apply {
        id: request_id()?,
        epoch: lab.operator.directory().epoch,
        additions: BTreeMap::new(),
        deployment: Box::new(Deployment {
            bundle,
            cluster: spec,
        }),
        preview: None,
    };
    ensure!(
        matches!(
            contact(&lab.operator, &request, &mut lab.leader).await?,
            Reply::Accepted
        ),
        "local lab deployment rejected"
    );
    let mut drill = Drill {
        name: volume,
        file: plan.probe_file,
        load: plan.load_seconds,
        warm: policy.warm_standbys,
        limit: plan.max_failover_ms,
        lab,
    };
    let mut trials = vec![];
    for case in plan.scenarios {
        eprintln!("Locker / local chaos   {case}   {}s load", drill.load);
        let result = drill
            .trial(&case)
            .await
            .with_context(|| format!("local chaos {case}"))?;
        if !json {
            println!(
                "{case}   {}   {} verified owners",
                result["health"], result["verified_owners"]
            );
            if let Some(j) = result["jitter"].as_object() {
                println!(
                    "  {} expiry {} -> {} ms   standbys {} -> {}",
                    j["peer"], j["expiry_before_ms"], j["peak_expiry_ms"], j["before"], j["after"]
                );
            }
            for h in result["handoffs"].as_array().unwrap() {
                println!(
                    "  {} -> {}   {} ms   warm {}   passed {}",
                    h["from"], h["to"], h["failover_ms"], h["warm"], h["passed"]
                );
            }
        }
        trials.push(result);
    }
    let passed = trials.iter().all(|t| t["passed"] == true);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &json!({"scope":"local-loopback","voters":5,"policy":policy,
            "max_failover_ms":drill.limit,"measurement":if drill.file.is_some() {"first_pwrite_ack"} else {"observed_ready_with_version_progress"},
            "trials":trials,"passed":passed})
            )?
        );
    }
    Ok(u8::from(!passed))
}

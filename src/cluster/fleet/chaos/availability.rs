//! Exercise a real published service through the same operator route as
//! fleet forward. The lab never loads credentials or addresses from a live fleet.
use super::*;
use locker_core::{Availability, Workload};
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::JoinSet,
    time::timeout,
};

const PHASES: [&str; 5] = ["scale_out", "steady", "rolling", "updated", "scale_in"];
const STOP: usize = PHASES.len();

struct Probe {
    plan: Availability,
    original: String,
    nodes: BTreeSet<String>,
    max: u16,
    endpoint: std::net::SocketAddr,
    phase: AtomicUsize,
    stats: Mutex<[Counts; 5]>,
}

#[derive(Default, Serialize)]
struct Counts {
    requests: u64,
    errors: BTreeMap<&'static str, u64>,
    releases: BTreeMap<String, u64>,
    replicas: BTreeMap<u16, u64>,
    nodes: BTreeMap<String, u64>,
    #[serde(skip)]
    latency: BTreeMap<u64, u64>,
}
impl Counts {
    fn percentile(&self, pct: u64) -> u64 {
        let mut n = (self.requests * pct).div_ceil(100);
        for (ms, count) in &self.latency {
            if n <= *count {
                return *ms;
            }
            n -= count;
        }
        0
    }
}

type Response = std::result::Result<(String, String, u16), &'static str>;

fn parse(bytes: &[u8], p: &Probe, phase: usize) -> Response {
    let s = std::str::from_utf8(bytes).map_err(|_| "encoding")?;
    let (header, body) = s.split_once("\r\n\r\n").ok_or("missing_headers")?;
    let mut lines = header.split("\r\n");
    let mut status = lines.next().unwrap_or_default().split_ascii_whitespace();
    if !matches!(status.next(), Some("HTTP/1.0" | "HTTP/1.1")) || status.next() != Some("200") {
        return Err("http_status");
    }
    for line in lines {
        if let Some((name, size)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
            && size.trim().parse::<usize>().ok() != Some(body.len())
        {
            return Err("truncated");
        }
    }
    let mut fields = body.split_ascii_whitespace();
    let release = fields.next().ok_or("empty_body")?;
    let node = fields.next().ok_or("missing_node")?;
    let slot = fields
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or("missing_replica")?;
    if fields.next().is_some() || !p.nodes.contains(node) || slot == 0 || slot > p.max {
        return Err("wrong_backend");
    }
    let acceptable =
        (phase <= 2 && release == p.original) || (phase >= 2 && release == p.plan.next_release);
    if !acceptable {
        return Err("wrong_release");
    }
    Ok((release.into(), node.into(), slot))
}

impl Probe {
    async fn request(&self, phase: usize) -> Response {
        let mut socket = TcpStream::connect(self.endpoint)
            .await
            .map_err(|_| "connect")?;
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
            self.plan.path
        );
        socket.write_all(req.as_bytes()).await.map_err(|_| "send")?;
        let mut bytes = Vec::with_capacity(512);
        socket
            .take(16385)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| "read")?;
        if bytes.len() > 16384 {
            return Err("oversize");
        }
        parse(&bytes, self, phase)
    }

    async fn client(self: Arc<Self>, index: u16) {
        loop {
            let phase = self.phase.load(Ordering::Acquire);
            if phase >= STOP || (phase == 4 && index > 0) {
                return;
            }
            let now = Instant::now();
            let reply = timeout(
                Duration::from_millis(self.plan.timeout_ms),
                self.request(phase),
            )
            .await
            .unwrap_or(Err("timeout"));
            let elapsed = now.elapsed().as_micros().div_ceil(1000) as u64;
            let failed = reply.is_err();
            {
                let stats = &mut self.stats.lock().unwrap()[phase];
                stats.requests += 1;
                *stats.latency.entry(elapsed).or_default() += 1;
                match reply {
                    Ok((release, node, slot)) => {
                        *stats.releases.entry(release).or_default() += 1;
                        *stats.nodes.entry(node).or_default() += 1;
                        *stats.replicas.entry(slot).or_default() += 1;
                    }
                    Err(kind) => *stats.errors.entry(kind).or_default() += 1,
                }
            }
            if failed || phase == 4 {
                sleep(Duration::from_millis(25)).await;
            }
        }
    }

    fn phase(&self, index: usize) {
        self.phase.store(index, Ordering::Release);
        eprintln!("Locker / HTTP   {}", PHASES[index]);
    }
}

async fn apply(lab: &mut Lab, deployment: Deployment) -> Result<String> {
    let id = request_id()?;
    let req = Request::Apply {
        id: id.clone(),
        epoch: lab.operator.directory().epoch,
        additions: BTreeMap::new(),
        preview: None,
        deployment: Box::new(deployment),
    };
    ensure!(
        matches!(
            contact(&lab.operator, &req, &mut lab.leader).await?,
            Reply::Accepted
        ),
        "expected a changed deployment"
    );
    Ok(id)
}

async fn wait_for(
    lab: &mut Lab,
    service: &str,
    count: u16,
    seconds: u64,
    deployment: &str,
) -> Result<Value> {
    let start = Instant::now();
    let mut steps = BTreeSet::new();
    loop {
        let Reply::Text(text) = contact(
            &lab.operator,
            &Request::Traffic { json: true },
            &mut lab.leader,
        )
        .await?
        else {
            bail!("traffic status missing")
        };
        let doc: Value = serde_json::from_str(&text)?;
        // An accepted proposal can still be waiting for a Raft majority.
        // Both releases may have the same number of ready replicas.
        if doc["deployment_id"] != deployment {
            ensure!(
                start.elapsed() < Duration::from_secs(seconds),
                "deployment did not commit"
            );
            sleep(Duration::from_millis(40)).await;
            continue;
        }
        ensure!(doc["error"].is_null(), "rollout failed: {}", doc["error"]);
        let active = &doc["services"][service];
        if doc["pending"] == true {
            steps.insert(doc["promoted"].as_u64().unwrap_or_default());
        }
        if doc["pending"] == false && active["replicas"] == count && active["ready"] == count {
            return Ok(
                json!({"elapsed_ms":start.elapsed().as_millis(),"steps":steps,"replicas":count,"service":active}),
            );
        }
        ensure!(
            start.elapsed() < Duration::from_secs(seconds),
            "waiting for {count} ready replicas timed out: {doc}"
        );
        sleep(Duration::from_millis(80)).await;
    }
}

fn deployment(project: Project, cluster: Cluster) -> Deployment {
    Deployment {
        bundle: Bundle {
            project,
            bind_root: None,
            files: BTreeMap::new(),
        },
        cluster,
    }
}

pub async fn run(project: Project, mut spec: Cluster, json: bool) -> Result<u8> {
    let plan = spec
        .availability
        .take()
        .context("add [cluster.availability] to locker.toml")?;
    spec.chaos = None;
    let svc = &project.workload().services[&plan.service];
    let policy = spec.autoscale[&plan.service].clone();
    let original = svc
        .env
        .get("RELEASE")
        .context("set RELEASE in service env")?
        .clone();
    ensure!(
        project.workload().services.len() == 1
            && svc.files.is_empty()
            && svc.ports.len() == 1
            && !svc.egress
            && svc.replicas == policy.min
            && spec.peers.len() <= 5
            && policy.max <= 16,
        "use a single stateless HTTP service at minimum replicas, one port, 3–5 voters, at most 16 replicas, no files or egress"
    );
    ensure!(
        locker_core::valid_name(&original) && original != plan.next_release,
        "use distinct release names"
    );
    ensure!(
        u32::from(plan.connections)
            > u32::from(policy.max - 1) * u32::from(policy.target_connections),
        "set enough connections to exercise the maximum replica count"
    );
    project.validate_execution()?;
    let port = svc.ports[0].host;
    let mut next = Workload::new(project.name(), project.workload().services.clone());
    next.services
        .get_mut(&plan.service)
        .unwrap()
        .env
        .insert("RELEASE".into(), plan.next_release.clone());
    let next = Project::try_from(next)?;
    let mut lab = Lab::create(&project, &mut spec).await?;
    for name in spec.peers.keys() {
        lab.start(name)?;
    }
    let start = Instant::now();
    while !lab.sample().await?.nodes.values().all(|n| n.online) {
        ensure!(
            start.elapsed() < Duration::from_secs(20),
            "voter join timeout"
        );
        sleep(Duration::from_millis(100)).await;
    }
    let original_id = apply(&mut lab, deployment(project, spec.clone())).await?;
    let initial = wait_for(&mut lab, &plan.service, policy.min, 130, &original_id).await?;
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let p = Arc::new(Probe {
        endpoint: listener.local_addr()?,
        plan,
        original,
        nodes: spec.peers.keys().cloned().collect(),
        max: policy.max,
        phase: AtomicUsize::new(0),
        stats: Mutex::default(),
    });
    let route = tokio::spawn(wire::route(listener, port, lab.operator.clone(), None));
    let mut clients = JoinSet::new();
    p.phase(0);
    let start = Instant::now();
    for i in 0..p.plan.connections {
        clients.spawn(p.clone().client(i));
    }
    let up = wait_for(
        &mut lab,
        &p.plan.service,
        policy.max,
        policy.scale_up_seconds + 60,
        &original_id,
    )
    .await?;
    p.phase(1);
    sleep(Duration::from_secs(p.plan.hold_seconds)).await;
    p.phase(2);
    let new_id = apply(&mut lab, deployment(next, spec)).await?;
    let update = wait_for(&mut lab, &p.plan.service, policy.max, 130, &new_id).await?;
    // Keep sampling while the commit reaches every ingress.
    sleep(Duration::from_millis(500)).await;
    p.phase(3);
    sleep(Duration::from_secs(p.plan.hold_seconds)).await;
    p.phase(4);
    let down = wait_for(
        &mut lab,
        &p.plan.service,
        policy.min,
        policy.scale_down_seconds + 60,
        &new_id,
    )
    .await?;
    sleep(Duration::from_millis(500)).await;
    p.phase.store(STOP, Ordering::Release);
    while let Some(done) = clients.join_next().await {
        done?;
    }
    route.abort();
    let stats = p.stats.lock().unwrap();
    let requests: u64 = stats.iter().map(|s| s.requests).sum();
    let errors: u64 = stats.iter().flat_map(|s| s.errors.values()).sum();
    let passed = errors == 0
        && stats.iter().all(|s| s.requests > 0)
        && stats[2].releases.len() == 2
        && update["steps"].as_array().is_some_and(|s| s.len() >= 2);
    let mut phases = BTreeMap::new();
    for (label, counts) in PHASES.iter().zip(stats.iter()) {
        let mut data = serde_json::to_value(counts)?;
        data["latency_ms"] = json!({"p50":counts.percentile(50),"p95":counts.percentile(95),
            "p99":counts.percentile(99),"max":counts.percentile(100)});
        phases.insert(label, data);
    }
    let result = json!({"scope":"local-loopback","passed":passed,"requests":requests,"errors":errors,
        "availability_percent":100.0*(requests-errors) as f64 / (requests.max(1) as f64),
        "duration_ms":start.elapsed().as_millis(),"plan":p.plan,"phases":phases,
        "initial":initial,"scale_out":up,"update":update,"scale_in":down});
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        println!(
            "{} -> {} -> {} ready replicas   {} requests   {} errors   passed {passed}",
            policy.min, policy.max, policy.min, requests, errors
        );
        for (label, c) in PHASES.iter().zip(stats.iter()) {
            println!(
                "  {label}   {} HTTP requests   p95 {} ms   releases {:?}   errors {:?}",
                c.requests,
                c.percentile(95),
                c.releases,
                c.errors
            );
        }
    }
    Ok(u8::from(!passed))
}

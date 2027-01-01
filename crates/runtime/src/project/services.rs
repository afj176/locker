//! The resident project owns the private network and child handles. Compare
//! normalized inputs before touching either. No PID files or global daemon.
use super::{Desired, STOP, bridge, limits::Group, network, tail};
use anyhow::{Context, Result, bail, ensure};
use locker_core::{
    PREVIEW_LIMIT, Service,
    changes::{self, Action, ChangePlan, Fault, Snapshot},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs::{self, File},
    io::{self, Read, Write},
    net::TcpStream,
    os::{
        fd::AsRawFd,
        unix::net::{UnixListener, UnixStream},
    },
    path::Path,
    process::{Child, Command, Stdio},
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};

pub(super) struct Slot {
    child: Option<Child>,
    tools: Option<tempfile::TempDir>,
    group: Group,
    backend: std::sync::Arc<network::Backend>,
    namespace: Option<File>,
    uplink: Option<locker_runtime::egress::Uplink>,
    state: &'static str,
    started: Instant,
    next: Option<Instant>,
    restarts: u32,
    consecutive: u32,
    exit: Option<std::process::ExitStatus>,
}

fn log_path(name: &str, console: Option<&Path>) -> std::path::PathBuf {
    console
        .map(|dir| dir.join("output.log"))
        .unwrap_or_else(|| format!("{name}.log").into())
}

/// A job is a service that another one waits for to finish. It runs once and
/// exits. Success leaves it `completed` until the next launch runs it again.
fn job(d: &Desired, name: &str) -> bool {
    d.project
        .services()
        .values()
        .any(|service| service.wait_completed.contains(name))
}

fn lease_console() -> Option<std::path::PathBuf> {
    std::env::var_os("LOCKER_LEASE_CONSOLE")
        .map(std::path::PathBuf::from)
        .filter(|_| !Path::new("control").exists())
}

impl Slot {
    pub(super) fn ready(&mut self) -> bool {
        self.backend.admitted()
            && matches!(self.state, "healthy" | "running")
            && self.child.is_some()
            && self
                .uplink
                .as_mut()
                .is_none_or(|link| link.alive().unwrap_or(false))
    }
    fn new(d: &Desired, name: &str, net: &network::Network) -> Result<Self> {
        let spec = &d.project.services()[name];
        let group_name = if spec.pooled() {
            static SERIAL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
            format!("{name}.{}", SERIAL.fetch_add(1, Ordering::Relaxed))
        } else {
            name.into()
        };
        let group = Group::new(d.project.name(), &group_name, spec)?;
        let (namespace, tap) = d.topology.attach(name, d.project.services()[name].egress)?;
        let uplink = tap.map(|tap| net.connect(tap)).transpose()?;
        let mut slot = Self {
            group,
            backend: d.backends[name].clone(),
            namespace,
            uplink,
            child: None,
            tools: None,
            state: "starting",
            started: Instant::now(),
            next: None,
            restarts: 0,
            consecutive: 0,
            exit: None,
        };
        slot.launch(d, name, false)?;
        Ok(slot)
    }

    fn launch(&mut self, d: &Desired, name: &str, restarting: bool) -> Result<()> {
        let spec = &d.project.services()[name];
        let local = Path::new("control").exists();
        let console = lease_console();
        let log = File::options()
            .write(true)
            .create(true)
            .append(restarting || spec.pooled())
            .truncate(!restarting && !spec.pooled())
            .open(log_path(name, console.as_deref()))?;
        let mut cmd = Command::new(locker_images::sibling("locker-runtime-v1")?);
        // Each launch has a private tools socket. A native worker owns
        // the parent directory for the lifetime of its lease.
        self.tools = if local || console.is_some() {
            let dir = tempfile::Builder::new()
                .prefix("desk-")
                .rand_bytes(24)
                .tempdir_in(console.unwrap_or(std::env::current_dir()?))?;
            cmd.arg("--tools").current_dir(dir.path());
            Some(dir)
        } else {
            cmd.current_dir("/");
            None
        };
        if let Some(layer) = d.layers.get(name) {
            cmd.arg("--layer")
                .arg(layer.path().file_name().context("missing layer name")?);
        }
        cmd.args([
            "--service",
            "--image",
            &d.images[d.project.logical(name)].to_string(),
            name,
        ])
        .args(&spec.command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log);
        self.group.attach(&mut cmd)?;
        bridge::join(&mut cmd, self.namespace.as_ref())?;
        self.child = Some(
            cmd.spawn()
                .context("entering service cgroup and executing runtime")?,
        );
        let child = self.child.as_mut().unwrap();
        let fd = child.stdout.as_ref().unwrap().as_raw_fd();
        // SAFETY: fd is the read end of our child's private status pipe.
        if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error().into());
        }
        child.stdin.take().unwrap().write_all(&d.wire)?;
        self.started = Instant::now();
        self.next = None;
        self.exit = None;
        self.state = "starting";
        self.backend.admit(false);
        if restarting {
            self.restarts = self.restarts.saturating_add(1);
        }
        Ok(())
    }

    fn tick(&mut self, d: &Desired, name: &str) -> Result<()> {
        let spec = &d.project.services()[name];
        if let Some(child) = &mut self.child {
            // If the waiter is gone all its events are already in the pipe.
            // Draining first could miss the start event of a fast exit.
            let exit = child.try_wait()?;
            let mut buf = [0u8; 128];
            loop {
                match child.stdout.as_mut().unwrap().read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        for event in &buf[..n] {
                            // Time the stability window from the guest's start
                            // event. A preceding dependency can consume the
                            // entire window before this member even launches.
                            if *event == b'S' {
                                self.started = Instant::now();
                            }
                            self.state = match event {
                                b'S' if spec.healthcheck.is_none() => "running",
                                b'S' => "checking",
                                b'H' => "healthy",
                                b'U' => "unhealthy",
                                _ => bail!("invalid runtime event from {name}"),
                            }
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e.into()),
                }
            }
            if let Some(status) = exit {
                self.child = None;
                self.tools = None;
                self.exit = Some(status);
                if self.started.elapsed() >= Duration::from_secs(10) {
                    self.consecutive = 0;
                }
                // A failed mount or missing executable never reached the guest
                // start event. Report setup failures instead of retrying them.
                if self.state != "starting"
                    && spec.restart.allows(status.success(), self.consecutive)
                {
                    self.state = "restarting";
                    let delay = Duration::from_millis(200u64 << self.consecutive.min(7));
                    self.next = Some(Instant::now() + delay);
                    self.consecutive = self.consecutive.saturating_add(1);
                } else {
                    self.uplink = None;
                    let finished = status.success() && self.state != "starting" && job(d, name);
                    self.state = if finished { "completed" } else { "exited" };
                }
                eprintln!("{name} exited ({status}), {}", self.state);
            }
        }
        if self.next.is_some_and(|at| at <= Instant::now()) {
            self.launch(d, name, true)?;
        }
        let eligible = self.state == "healthy"
            || (self.state == "running" && self.started.elapsed() >= Duration::from_millis(200));
        if !eligible {
            self.backend.admit(false);
        } else if !self.backend.admitted()
            && spec.ports.iter().all(|p| {
                TcpStream::connect_timeout(
                    &(d.topology.target(name), p.container).into(),
                    Duration::from_millis(100),
                )
                .is_ok()
            })
        {
            self.backend.admit(true);
        }
        Ok(())
    }

    fn maintain(&mut self, d: &Desired, name: &str) -> Result<()> {
        self.tick(d, name)?;
        let spec = &d.project.services()[name];
        if spec.pooled()
            && self.state == "unhealthy"
            && spec.restart.allows(false, self.consecutive)
        {
            // Runtime health has already exhausted its configured retries.
            // Reap through tick, which applies the same bounded exit backoff.
            if self.group.kill().is_err()
                && let Some(child) = &mut self.child
            {
                child.kill()?;
            }
            self.state = "stopping";
        }
        Ok(())
    }

    fn row(&mut self, name: &str, spec: &Service, mut networks: String) -> String {
        if spec.isolated {
            networks.push_str("none");
        } else if let Some(link) = &mut self.uplink {
            networks.push_str(if link.alive().unwrap_or(false) {
                " +egress"
            } else {
                " (uplink down)"
            });
        }
        let cpu = self
            .group
            .read("cpu.max")
            .split_whitespace()
            .next()
            .unwrap_or("max")
            .parse::<f64>()
            .map(|n| format!("{:.2}", n / 100000.))
            .unwrap_or("max".into());
        let mib = |key| {
            self.group
                .read(key)
                .parse::<u64>()
                .map(|n| format!("{:.1}", n as f64 / 1048576.))
                .unwrap_or("max".into())
        };
        let mem = format!("{}/{}", mib("memory.current"), mib("memory.max"));
        let tasks = format!(
            "{}/{}",
            self.group.read("pids.current"),
            self.group.read("pids.max")
        );
        let ports = spec
            .ports
            .iter()
            .map(|p| format!("127.0.0.1:{}->{}", p.host, p.container))
            .collect::<Vec<_>>()
            .join(",");
        let pid = self
            .child
            .as_ref()
            .map(|c| c.id().to_string())
            .unwrap_or_else(|| "-".into());
        format!(
            "{name:<15} {pid:<7} {:<11} {:<9} {cpu:<6} {mem:<16} {tasks:<10} {ports:<22} {networks}\n",
            self.state, self.restarts
        )
    }
    // An explicit stop parks the slot, retaining its namespace, layer and port.
    // No exit is fed to the automatic restart policy.
    fn halt(&mut self) {
        self.tools = None;
        self.backend.admit(false);
        self.next = None;
        self.state = "stopped";
        self.consecutive = 0;
        let Some(mut child) = self.child.take() else {
            return;
        };
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        // SAFETY: only the unreaped direct child owned by this slot is signalled.
        unsafe {
            libc::kill(child.id() as i32, libc::SIGTERM);
        }
        let start = Instant::now();
        while matches!(child.try_wait(), Ok(None)) {
            if start.elapsed() > Duration::from_secs(4) {
                if self.group.kill().is_err() {
                    let _ = child.kill();
                }
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        let _ = child.wait();
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        self.halt();
    }
}

pub(super) struct Supervisor {
    net: network::Network,
    discovery: network::Links,
    check: super::live::Check,
    bridges: bridge::Bridges,
    network_revision: u128,
    live: BTreeMap<String, Slot>,
    current: Option<Desired>,
}

impl Supervisor {
    pub fn new() -> Result<Self> {
        Ok(Self {
            check: super::live::Check::new()?,
            discovery: network::Links::new(),
            net: network::isolate().context("creating private project network")?,
            bridges: bridge::Bridges::default(),
            network_revision: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos(),
            live: BTreeMap::new(),
            current: None,
        })
    }

    pub(super) fn compare(&mut self, next: Snapshot<'_>) -> Result<ChangePlan> {
        let mut faults = BTreeMap::new();
        if let Some(old) = &self.current {
            for name in old.project.services().keys() {
                let issue = match self.live.get_mut(name) {
                    None => Fault::Missing,
                    Some(slot) if matches!(slot.state, "exited" | "stopped") => Fault::Exited,
                    Some(slot) if slot.state == "completed" => Fault::Finished,
                    Some(slot) => {
                        if let Some(link) = &mut slot.uplink
                            && !link.alive()?
                        {
                            Fault::Uplink
                        } else {
                            continue;
                        }
                    }
                };
                faults.insert(old.project.logical(name).to_owned(), issue);
            }
        }
        changes::plan(self.current.as_ref().map(Desired::snapshot), next, &faults)
    }

    pub(super) fn discovery(&mut self, links: network::Links) {
        self.discovery = links;
    }

    pub fn apply(&mut self, mut next: Desired) -> Result<String> {
        self.check.remember(&[]);
        let name = next.project.name();
        // Reconcile against the freshly resolved bytes and the slots we own.
        // Never accept an action list or digest from a previous preview.
        let plan = self.compare(next.snapshot())?;
        ensure!(plan.blockers.is_empty(), "{}", plan.blockers.join(", "));
        let mut keep = BTreeSet::new();
        let mut report = format!("{name}\n");
        for change in plan.changes {
            let instances = || {
                next.project
                    .services()
                    .keys()
                    .filter(|n| next.project.logical(n) == change.service)
            };
            let op = match change.action {
                Action::Keep => {
                    keep.extend(instances().cloned());
                    "unchanged"
                }
                Action::Scale => {
                    keep.extend(
                        instances()
                            .filter(|n| {
                                self.live.contains_key(*n)
                                    && self
                                        .current
                                        .as_ref()
                                        .is_some_and(|old| old.project.logical(n) == change.service)
                            })
                            .cloned(),
                    );
                    "scale"
                }
                Action::Remove => "remove",
                Action::Replace if next.project.workload().services[&change.service].pooled() => {
                    "roll"
                }
                Action::Replace => "recreate",
                Action::Create => "create",
                Action::Unknown => bail!("unresolved image during apply"),
            };
            write!(report, "  {op:<9} {}", change.service)?;
            if change.replicas > 1 {
                write!(report, " ×{}", change.replicas)?;
            }
            writeln!(report)?;
        }
        if keep.len() == next.project.services().len() && keep.len() == self.live.len() {
            return Ok(report);
        }
        ensure!(
            self.bridges.paused().is_empty(),
            "resume paused networks before applying changes"
        );
        next.topology = self.bridges.prepare(
            &next.project,
            self.current.as_ref().map(|d| &d.topology),
            &keep,
        )?;
        for member in next.project.services().keys() {
            let endpoint = if keep.contains(member) {
                self.live[member].backend.clone()
            } else {
                network::Backend::new(next.topology.target(member))
            };
            next.backends.insert(member.clone(), endpoint);
        }
        for service in next.project.services().keys() {
            next.topology.hosts(&next.project, service)?;
        }
        self.net.discover(&self.discovery)?;
        let pending = self.net.prepare(&next)?;
        for (name, service) in next.project.services() {
            if service.read_only {
                continue;
            }
            let layer = if keep.contains(name) {
                self.current
                    .as_ref()
                    .and_then(|old| old.layers.get(name))
                    .context("missing writable layer")?
                    .clone()
            } else {
                let layer = tempfile::Builder::new()
                    .prefix("locker-layer-")
                    .tempdir_in(std::env::current_dir()?)?;
                fs::create_dir(layer.path().join("upper"))?;
                fs::create_dir(layer.path().join("work"))?;
                std::sync::Arc::new(layer)
            };
            next.layers.insert(name.clone(), layer);
        }
        let prev = self.current.take();
        let mut retired = BTreeMap::new();
        if let Some(old) = &prev {
            // A standby keeps its own namespace, cgroup and layer. No writes
            // are shared with the new generation, even during rollback.
            for member in old.project.services().keys() {
                let logical = old.project.logical(member);
                if !keep.contains(member)
                    && (old.project.services()[member].pooled()
                        || next
                            .project
                            .workload()
                            .services
                            .get(logical)
                            .is_some_and(|s| s.pooled()))
                    && let Some(slot) = self.live.remove(member)
                {
                    retired.insert(member.clone(), slot);
                }
            }
            self.stop_except(old, &keep);
        }
        if let Err(e) = self.converge(&next, &keep, prev.as_ref(), &mut retired, &mut report) {
            if let Some(old) = &prev {
                self.net.restore(old);
            }
            drop(pending);
            self.drain(&next, &keep);
            self.stop_except(&next, &keep);
            if let Some(old) = prev {
                self.live.append(&mut retired);
                let rollback = self.converge(&old, &keep, None, &mut retired, &mut String::new());
                self.current = Some(old);
                if let Err(rollback) = rollback {
                    bail!("{e:#}. Rollback incomplete: {rollback:#}");
                }
                bail!("{e:#}. Restored the previous configuration");
            }
            return Err(e);
        }
        self.net.commit(pending, &next);
        if let Some(old) = &prev {
            self.drain(old, &keep);
        }
        drop(retired);
        for (name, spec) in &next.project.workload().services {
            for p in &spec.ports {
                writeln!(
                    report,
                    "  {name}   127.0.0.1:{} -> {}/tcp",
                    p.host, p.container
                )?;
            }
        }
        self.current = Some(next);
        self.network_revision += 1;
        Ok(report)
    }

    fn stop_except(&mut self, d: &Desired, keep: &BTreeSet<String>) {
        for name in d.project.waves().iter().rev().flatten() {
            if !keep.contains(name) {
                self.live.remove(name);
            }
        }
    }

    fn drain(&self, d: &Desired, keep: &BTreeSet<String>) {
        let until = Instant::now() + Duration::from_secs(10);
        while d
            .backends
            .iter()
            .any(|(name, b)| !keep.contains(name) && b.busy())
        {
            if Instant::now() >= until {
                eprintln!("connection drain deadline reached");
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    fn converge(
        &mut self,
        d: &Desired,
        keep: &BTreeSet<String>,
        previous: Option<&Desired>,
        retired: &mut BTreeMap<String, Slot>,
        report: &mut String,
    ) -> Result<()> {
        // A bind mount tracks this inode. Refresh service discovery without
        // restarting the other members when services are added or removed.
        for service in d.project.services().keys() {
            let hosts = if self.discovery.is_empty() {
                d.topology.hosts(&d.project, service)?
            } else {
                network::records(&self.discovery)
            };
            let path = format!("hosts-{service}");
            if fs::read_to_string(&path).ok().as_deref() != Some(&hosts) {
                use std::os::unix::fs::OpenOptionsExt;
                let mut file = File::options()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(&path)?;
                file.write_all(hosts.as_bytes())?;
                file.set_len(hosts.len() as u64)?;
            }
        }
        let start = Instant::now();
        let mut promoted = BTreeSet::new();
        loop {
            if let Some(old) = previous {
                for (name, slot) in retired.iter_mut() {
                    slot.maintain(old, name)?;
                }
            }
            let mut waiting = BTreeSet::new();
            ensure!(!STOP.load(Ordering::Relaxed), "project stopping");
            let mut ready = true;
            let mut unfinished = None;
            for name in d.project.waves().iter().flatten() {
                let spec = &d.project.services()[name];
                let service = d.project.logical(name);
                let rolling = spec.pooled() && retired.contains_key(name);
                if !self.live.contains_key(name) {
                    if rolling && waiting.contains(service) {
                        ready = false;
                        continue;
                    }
                    let deps_ready = spec.after.iter().all(|dep| {
                        self.live.get(dep).is_some_and(|s| {
                            if spec.wait_completed.contains(dep) {
                                s.state == "completed"
                            } else if spec.wait_healthy.contains(dep) {
                                s.state == "healthy"
                            } else {
                                matches!(
                                    s.state,
                                    "running" | "checking" | "healthy" | "unhealthy" | "completed"
                                )
                            }
                        })
                    });
                    if !deps_ready {
                        for dep in &spec.wait_healthy {
                            if self.live.get(dep).is_some_and(|s| s.state == "unhealthy") {
                                bail!("{name} requires healthy service {dep}");
                            }
                        }
                        ready = false;
                        continue;
                    }
                    self.live.insert(
                        name.clone(),
                        Slot::new(d, name, &self.net)
                            .with_context(|| format!("starting {name}"))?,
                    );
                }
                let slot = self.live.get_mut(name).unwrap();
                slot.tick(d, name)?;
                if keep.contains(name) {
                    continue;
                }
                if slot.state == "exited"
                    || (spec.pooled() && slot.state == "restarting" && slot.exit.is_some())
                {
                    bail!(
                        "{name} exited ({}): {}",
                        slot.exit.unwrap(),
                        tail(&log_path(name, lease_console().as_deref()))?
                    );
                }
                ensure!(
                    slot.state != "unhealthy",
                    "{name} is unhealthy. Check locker logs"
                );
                // A job is ready once it has finished, not once it is running.
                if job(d, name) {
                    if slot.state != "completed" {
                        ready = false;
                        unfinished = Some(name);
                    }
                    continue;
                }
                if !slot.backend.admitted() {
                    ready = false;
                    if rolling {
                        waiting.insert(service);
                    }
                } else if rolling && promoted.insert(name.clone()) {
                    let old = &retired[name];
                    if previous.is_some_and(|d0| {
                        d0.project.logical(name) == service
                            && d0.project.services()[name].ports == spec.ports
                    }) {
                        self.net.promote(&old.backend, &slot.backend);
                    }
                    writeln!(report, "  ready     {name}")?;
                }
            }
            if ready {
                return Ok(());
            }
            if start.elapsed() >= Duration::from_secs(120) {
                match unfinished {
                    Some(job) => bail!("{job} did not finish within two minutes"),
                    None => bail!("timed out waiting for project readiness"),
                }
            }
            // The guest status pipes signal readiness and termination. Retain a
            // timeout for restart timers, port probes and the stability window.
            let mut fds: Vec<_> = self
                .live
                .values()
                .filter_map(|slot| {
                    let out = slot.child.as_ref()?.stdout.as_ref()?;
                    Some(libc::pollfd {
                        fd: out.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    })
                })
                .collect();
            // SAFETY: the slots retain their pipes during this synchronous poll.
            if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, 40) } < 0 {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::Interrupted {
                    return Err(err.into());
                }
            }
        }
    }

    fn inspect(&self, d: &Desired) -> Result<String> {
        let rows = self
            .live
            .iter()
            .map(|(name, slot)| {
                let spec = &d.project.services()[name];
                let cpu_us = slot
                    .group
                    .read("cpu.stat")
                    .lines()
                    .find_map(|line| line.strip_prefix("usage_usec ")?.parse::<u64>().ok());
                serde_json::json!({
                    "name": name, "service": d.project.logical(name), "image": spec.image,
                    "manifest": d.images.get(d.project.logical(name)),
                    "addresses": d.topology.addresses(name), "aliases": spec.networks,
                    "isolated": spec.isolated, "egress": spec.egress,
                    "ports": spec.ports, "volumes": spec.volumes, "memory_mb": spec.memory_mb,
                    "cpus": spec.cpus, "pids": spec.pids, "state": slot.state,
                    "pid": slot.child.as_ref().map(Child::id), "restarts": slot.restarts,
                    "tools": slot.tools.as_ref().and_then(|dir| dir.path().file_name()?.to_str()),
                    "cpu_us": cpu_us,
                    "memory_bytes": slot.group.read("memory.current").parse::<u64>().ok(),
                    "tasks": slot.group.read("pids.current").parse::<u32>().ok()
                })
            })
            .collect::<Vec<_>>();
        Ok(serde_json::json!({
            "version": 1, "project": d.project.name(), "active": true,
            "network_revision": self.network_revision.to_string(), "paused": self.bridges.paused(),
            "sample_ms": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis(),
            "instances": rows
        }).to_string())
    }

    fn command(&mut self, stream: &UnixStream) -> Result<String> {
        let mut bytes = Vec::new();
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.take(PREVIEW_LIMIT + 5).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= PREVIEW_LIMIT + 4,
            "control request too large"
        );
        if let Some(wire) = bytes.strip_prefix(b"pv8\n") {
            return super::preview::compare(Some(self), serde_json::from_slice(wire)?);
        }
        if let Some(wire) = bytes.strip_prefix(b"up8\n") {
            return self.apply(Desired::load(wire.to_vec(), "never")?);
        }
        let d = self.current.as_ref().context("no active configuration")?;
        if bytes == b"inspect7" {
            return self.inspect(d);
        }
        if let Some(raw) = bytes.strip_prefix(b"network73\n") {
            let mut fields = std::str::from_utf8(raw)?.split('\n');
            let (Some(action @ ("pause" | "resume")), Some(name), Some(expected), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                anyhow::bail!("invalid bridge request")
            };
            let lock = File::open("apply.lock")?;
            lock.try_lock().context("another update is in progress")?;
            ensure!(
                self.network_revision.to_string() == expected,
                "network changed, refresh first"
            );
            self.bridges.toggle(&d.topology, name, action == "pause")?;
            self.network_revision += 1;
            return Ok(format!("{name}: {action}\n"));
        }
        if let Some(raw) = bytes.strip_prefix(b"service7\n") {
            let (action, name) = std::str::from_utf8(raw)?
                .split_once('\n')
                .context("missing instance")?;
            ensure!(
                matches!(action, "start" | "stop" | "restart"),
                "invalid service action"
            );
            let lock = File::open("apply.lock")?;
            lock.try_lock().context("another update is in progress")?;
            let slot = self.live.get_mut(name).context("unknown local instance")?;
            if action == "start" {
                ensure!(slot.child.is_none(), "instance is already running");
            }
            if action != "stop" && d.project.services()[name].egress {
                ensure!(
                    slot.uplink
                        .as_mut()
                        .is_some_and(|u| u.alive().unwrap_or(false)),
                    "uplink unavailable, run locker up to recreate the service"
                );
            }
            self.check.remember(&[]);
            slot.halt();
            if action != "stop"
                && let Err(err) = slot.launch(d, name, true)
            {
                slot.halt();
                return Err(err);
            }
            return Ok(format!("{name}: {}\n", slot.state));
        }
        if let Some(raw) = bytes.strip_prefix(b"members5\n") {
            let name = std::str::from_utf8(raw)?;
            ensure!(
                d.project
                    .workload()
                    .services
                    .get(name)
                    .is_some_and(Service::pooled),
                "unknown group"
            );
            let members = d
                .project
                .services()
                .keys()
                .filter(|n| d.project.logical(n) == name)
                .cloned()
                .collect::<Vec<_>>();
            return Ok(format!("MEMBERS {}", members.join(" ")));
        }
        if let Some(saved) = bytes.strip_prefix(b"remember10\n") {
            self.check.remember(saved);
            return Ok("OK".into());
        }
        if let Some(query) = bytes.strip_prefix(b"check10\n") {
            return self.check.answer(query, d, &mut self.live);
        }
        match bytes.as_slice() {
            b"link10" => Ok(self.check.attach(&self.net.link())),
            b"ports" => Ok(d
                .project
                .workload()
                .services
                .values()
                .flat_map(|s| &s.ports)
                .map(|p| format!("{}\n", p.host))
                .collect()),
            b"ps" => {
                let mut reply="SERVICE         PID     STATUS      RESTARTS  CPU    MEMORY (MiB)     TASKS      PORTS                  NETWORKS\n".to_owned();
                for name in d.project.waves().iter().flatten() {
                    if let Some(s) = self.live.get_mut(name) {
                        reply.push_str(&s.row(
                            name,
                            &d.project.services()[name],
                            d.topology.summary(name),
                        ));
                    } else {
                        writeln!(reply, "{name:<15} -       missing")?;
                    }
                }
                Ok(reply)
            }
            b"down" => {
                STOP.store(true, Ordering::Relaxed);
                self.stop();
                Ok("Stopped. Named volumes retained.\n".into())
            }
            _ => bail!("unknown request"),
        }
    }

    pub(super) fn maintain(&mut self) {
        if let Some(d) = &self.current {
            for (name, s) in &mut self.live {
                if let Err(e) = s.maintain(d, name) {
                    s.backend.admit(false);
                    eprintln!("{name}: {e:#}");
                    s.next = None;
                    s.state = "exited";
                }
            }
        }
    }

    pub(super) fn ready(&mut self) -> bool {
        !self.live.is_empty() && self.live.values_mut().all(Slot::ready)
    }

    pub fn monitor(&mut self, listener: UnixListener) -> Result<()> {
        while !STOP.load(Ordering::Relaxed) {
            self.maintain();
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let response = self
                        .command(&stream)
                        .unwrap_or_else(|e| format!("ERROR {e:#}\n"));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                    let _ = stream.write_all(response.as_bytes());
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    // Wake on control requests without a fixed polling delay.
                    let mut fd = libc::pollfd {
                        fd: listener.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: one initialized pollfd, listener remains owned.
                    if unsafe { libc::poll(&mut fd, 1, 75) } < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() != io::ErrorKind::Interrupted {
                            return Err(err.into());
                        }
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(d) = self.current.take() {
            self.stop_except(&d, &BTreeSet::new());
        }
    }
}
impl Drop for Supervisor {
    fn drop(&mut self) {
        self.stop();
    }
}

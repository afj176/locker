//! OpenSSH carries one worker lease and its loopback forwards. No credentials
//! or command strings come from the project. Use the user's known_hosts.
use super::{Deployment, Slot};
use anyhow::{Context, Result, bail, ensure};
use locker_core::{BUNDLE_LIMIT, Bundle, Workload};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const RUN: &str =
    r#"bin=$(readlink -f "$HOME/.local/bin/locker") && exec "${bin%/*}/locker-project" lease-v1"#;
const TICK: Duration = Duration::from_millis(350);
const DEAD: Duration = Duration::from_secs(4);

#[derive(Debug)]
pub(super) struct Unreachable;
impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SSH session unavailable")
    }
}
impl std::error::Error for Unreachable {}

struct Health {
    seen: Instant,
    unhealthy: Option<Instant>,
    closed: bool,
}

pub(super) struct Endpoint {
    pub ports: BTreeMap<u16, u16>,
    health: Mutex<Health>,
}

impl Endpoint {
    pub fn ready(&self) -> bool {
        let h = self.health.lock().unwrap();
        !h.closed && h.unhealthy.is_none() && h.seen.elapsed() < DEAD
    }
    pub fn lost(&self) -> bool {
        let h = self.health.lock().unwrap();
        h.closed
            || h.seen.elapsed() >= DEAD
            || h.unhealthy
                .is_some_and(|start| start.elapsed() > Duration::from_secs(8))
    }
}

pub(super) struct Lease {
    #[cfg(target_os = "linux")]
    pub console: Option<tempfile::TempDir>,
    pub node: String,
    pub endpoint: Arc<Endpoint>,
    child: Child,
    stop: mpsc::Sender<()>,
}

// Dropping an unactivated lease disconnects the gate before waiting on
// the child. Only the owning worker can promote this one-use supervisor.
pub(super) struct Prepared {
    gate: Option<mpsc::Sender<()>>,
    lease: Lease,
    result: mpsc::Receiver<Result<()>>,
    diagnostics: Arc<Mutex<Vec<u8>>>,
}

impl Lease {
    pub fn launch(d: &Deployment, key: &Slot, node: &str) -> Result<Self> {
        Self::start(d, key, node, false, None, false)?.activate()
    }

    pub(super) fn local(
        d: &Deployment,
        key: &Slot,
        node: &str,
        storage: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        Self::start(d, key, node, true, storage, false)?.activate()
    }

    #[cfg(target_os = "linux")]
    pub(super) fn standby(
        d: &Deployment,
        key: &Slot,
        node: &str,
        storage: std::path::PathBuf,
    ) -> Result<Prepared> {
        let mut prepared = Self::start(d, key, node, true, Some(storage), true)?;
        prepared.wait()?;
        Ok(prepared)
    }

    fn start(
        d: &Deployment,
        key: &Slot,
        node: &str,
        native: bool,
        storage: Option<std::path::PathBuf>,
        warm: bool,
    ) -> Result<Prepared> {
        let mut spec = d.replica(key);
        let mut discovery = BTreeMap::new();
        if native && !spec.isolated {
            for (name, other) in &d.bundle.project.workload().services {
                for p in &other.ports {
                    discovery
                        .entry(name.clone())
                        .or_insert_with(BTreeMap::new)
                        .insert(p.container, p.host);
                }
            }
        }
        spec.env.insert("LOCKER_NODE".into(), node.into());
        spec.env
            .insert("LOCKER_REPLICA".into(), key.number.to_string());
        let mut ssh = Command::new("ssh");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            ssh.creation_flags(0x08000000);
        }
        if !native && let Some(config) = std::env::var_os("LOCKER_SSH_CONFIG") {
            ensure!(
                std::path::Path::new(&config).is_absolute(),
                "LOCKER_SSH_CONFIG must be an absolute path"
            );
            ssh.arg("-F").arg(config);
        }
        ssh.args([
            "-T",
            "-a",
            "-x",
            "-oBatchMode=yes",
            "-oStrictHostKeyChecking=yes",
            "-oConnectTimeout=5",
            "-oServerAliveInterval=2",
            "-oServerAliveCountMax=3",
            "-oExitOnForwardFailure=yes",
            "-oGatewayPorts=no",
            "-oControlMaster=no",
            "-oControlPath=none",
            "-oPermitLocalCommand=no",
            "-oRequestTTY=no",
        ]);
        let mut ports = BTreeMap::new();
        let mut probes = BTreeMap::new();
        let mut reservations = vec![];
        for port in &mut spec.ports {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            let local = listener.local_addr()?.port();
            reservations.push(listener);
            ports.insert(port.host, local);
            if native {
                port.host = local;
                continue;
            }
            let mut bytes = [0; 2];
            super::random(&mut bytes)?;
            port.host = 20000 + u16::from_le_bytes(bytes) % 40000;
            while probes.contains_key(&port.host) {
                port.host += 1;
            }
            probes.insert(port.host, local);
            ssh.arg("-L")
                .arg(format!("127.0.0.1:{local}:127.0.0.1:{}", port.host));
        }
        let files = spec
            .files
            .iter()
            .map(|f| (f.clone(), d.bundle.files[f].clone()))
            .collect();
        let mut nonce = [0; 8];
        super::random(&mut nonce)?;
        let name = format!("lease-{:016x}", u64::from_le_bytes(nonce));
        let project =
            Workload::new(&name, BTreeMap::from([(key.service.clone(), spec)])).try_into()?;
        let payload = serde_json::to_vec(&Bundle {
            project,
            files,
            bind_root: None,
        })?;
        ensure!(
            payload.len() as u64 <= BUNDLE_LIMIT,
            "replica exceeds 2 MiB"
        );
        let mut wire = (payload.len() as u32).to_le_bytes().to_vec();
        wire.extend(payload);
        // The node owns this private directory. Nothing from the workload or
        // the operator supplies an on-host path.
        let console = native
            .then(|| {
                tempfile::Builder::new()
                    .prefix("locker-io-")
                    .tempdir_in("/tmp")
            })
            .transpose()?;
        let mut program = if native {
            let links = serde_json::to_vec(&discovery)?;
            wire.extend((links.len() as u32).to_le_bytes());
            wire.extend(links);
            let mut local = Command::new(std::env::current_exe()?.with_file_name("locker-project"));
            local
                .env("LOCKER_LEASE_CONSOLE", console.as_ref().unwrap().path())
                .env_remove("LOCKER_VOLUME_SOCKET")
                .env_remove("LOCKER_STANDBY");
            if warm {
                local.env("LOCKER_STANDBY", "1");
            }
            if let Some(path) = storage {
                local.env("LOCKER_VOLUME_SOCKET", path);
            }
            local.arg("native-v1");
            local
        } else {
            ssh.args([node, RUN]);
            ssh
        };
        drop(reservations);
        let mut child = program
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("starting replica transport")?;
        let mut input = child.stdin.take().unwrap();
        let mut output = child.stdout.take().unwrap();
        let mut errors = child.stderr.take().unwrap();
        let diagnostics = Arc::new(Mutex::new(Vec::new()));
        let copy = diagnostics.clone();
        thread::spawn(move || {
            let mut bytes = [0; 1024];
            while let Ok(n) = errors.read(&mut bytes) {
                if n == 0 {
                    break;
                }
                let mut data = copy.lock().unwrap();
                data.extend_from_slice(&bytes[..n]);
                let excess = data.len().saturating_sub(2048);
                data.drain(..excess);
            }
        });
        let (stop, stopping) = mpsc::channel();
        let (started, result) = mpsc::sync_channel(1);
        let (gate, activation) = mpsc::channel();
        let endpoint = Arc::new(Endpoint {
            ports,
            health: Mutex::new(Health {
                seen: Instant::now(),
                unhealthy: None,
                closed: false,
            }),
        });
        let target = Arc::downgrade(&endpoint);
        thread::spawn(move || {
            let exchange = || -> Result<()> {
                input.write_all(&wire)?;
                drop(wire);
                // A successful SSH login does not imply that the server allows
                // forwarding. Verify each tunnel before admitting any traffic.
                for local in probes.into_values() {
                    let mut challenge = [0; 16];
                    output.read_exact(&mut challenge)?;
                    let mut socket =
                        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, local).into(), DEAD)?;
                    socket.set_read_timeout(Some(DEAD))?;
                    let mut actual = [0; 16];
                    socket
                        .read_exact(&mut actual)
                        .context("check that the SSH server permits local forwarding")?;
                    ensure!(actual == challenge, "incorrect SSH forward");
                }
                let mut hello = [0; 2];
                if warm {
                    output.read_exact(&mut hello)?;
                    ensure!(hello == *b"WS", "standby handshake failed");
                    started
                        .send(Ok(()))
                        .map_err(|_| anyhow::anyhow!("worker cancelled"))?;
                    if activation.recv().is_err() {
                        return Ok(());
                    }
                    input.write_all(b"A")?;
                }
                output.read_exact(&mut hello)?;
                ensure!(&hello == b"L6", "unexpected worker protocol");
                let mut first = true;
                loop {
                    input.write_all(b"?")?;
                    let mut pong = [0];
                    output.read_exact(&mut pong)?;
                    ensure!(pong[0] <= 1, "invalid heartbeat");
                    if let Some(e) = target.upgrade() {
                        let mut h = e.health.lock().unwrap();
                        h.seen = Instant::now();
                        if pong[0] == 1 {
                            h.unhealthy = None;
                        } else {
                            h.unhealthy.get_or_insert_with(Instant::now);
                        }
                    }
                    if first {
                        ensure!(pong[0] == 1, "replica lost readiness");
                        let _ = started.send(Ok(()));
                        first = false;
                    }
                    if stopping.recv_timeout(TICK) != Err(mpsc::RecvTimeoutError::Timeout) {
                        return Ok(());
                    }
                }
            };
            if let Err(e) = exchange() {
                if let Some(e) = target.upgrade() {
                    e.health.lock().unwrap().closed = true;
                }
                let _ = started.try_send(Err(e));
            }
        });
        Ok(Prepared {
            gate: warm.then_some(gate),
            lease: Self {
                #[cfg(target_os = "linux")]
                console,
                node: node.into(),
                endpoint,
                child,
                stop,
            },
            result,
            diagnostics,
        })
    }
}

impl Prepared {
    #[cfg(target_os = "linux")]
    pub(super) fn alive(&mut self) -> bool {
        matches!(self.lease.child.try_wait(), Ok(None))
    }

    pub(super) fn activate(mut self) -> Result<Lease> {
        if let Some(gate) = self.gate.take() {
            gate.send(()).context("standby stopped")?;
        }
        self.wait()?;
        Ok(self.lease)
    }

    fn wait(&mut self) -> Result<()> {
        let lease = &mut self.lease;
        match self.result.recv_timeout(Duration::from_secs(120)) {
            Ok(Ok(())) => Ok(()),
            reply => {
                let reason = match reply {
                    Ok(Err(e)) => e.to_string(),
                    _ => "worker startup timed out".into(),
                };
                self.gate.take();
                lease.close();
                let node = &lease.node;
                let data = self.diagnostics.lock().unwrap();
                let detail: String = String::from_utf8_lossy(&data)
                    .chars()
                    .filter(|c| !c.is_control() || *c == '\n')
                    .collect();
                let error = if !detail.is_empty() && reason == "failed to fill whole buffer" {
                    format!("{node}: {}", detail.trim())
                } else {
                    format!("{node}: {reason}. {}", detail.trim())
                };
                if lease.child.try_wait()?.and_then(|s| s.code()) == Some(255) {
                    return Err(anyhow::Error::new(Unreachable).context(error));
                }
                bail!(error)
            }
        }
    }
}

impl Lease {
    pub fn signal(&self) {
        let _ = self.stop.send(());
    }

    fn close(&mut self) {
        self.signal();

        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.close();
    }
}

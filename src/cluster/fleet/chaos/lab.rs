//! The lab owns every process and link it can interrupt. Peer addresses in
//! the user's file are replaced before issuing any identities or starting I/O.
use super::*;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinSet;

const BACKEND: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);

#[derive(Default)]
struct Gate {
    paused: AtomicBool,
    blocked: AtomicUsize,
}

// Client-to-server bytes can be held while the reverse direction and the
// victim's separate outgoing streams continue. The proxy never terminates TLS.
async fn relay(client: TcpStream, port: u16, gate: Arc<Gate>) -> std::io::Result<()> {
    let peer = TcpStream::connect((BACKEND, port)).await?;
    peer.set_nodelay(true)?;
    client.set_nodelay(true)?;
    let (mut input, mut output) = client.into_split();
    let (mut replies, mut requests) = peer.into_split();
    let mut streams = JoinSet::new();
    streams.spawn(async move { tokio::io::copy(&mut replies, &mut output).await.map(|_| ()) });
    streams.spawn(async move {
        let mut buf = vec![0u8; 16384];
        loop {
            let n = input.read(&mut buf).await?;
            if n == 0 {
                return Ok(());
            }
            if gate.paused.load(Ordering::Acquire) {
                gate.blocked.fetch_add(1, Ordering::Relaxed);
                while gate.paused.load(Ordering::Acquire) {
                    sleep(Duration::from_millis(3)).await;
                }
            }
            requests.write_all(&buf[..n]).await?;
        }
    });
    streams.join_next().await.unwrap()?
}

pub(super) struct Lab {
    pub operator: Arc<Transport>,
    pub leader: Option<String>,
    gates: BTreeMap<String, Arc<Gate>>,
    proxies: JoinSet<()>,
    children: BTreeMap<String, Child>,
    dir: tempfile::TempDir,
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.proxies.abort_all();
        for child in self.children.values_mut() {
            let _ = child.kill();
        }
        for child in self.children.values_mut() {
            let _ = child.wait();
        }
    }
}

impl Lab {
    pub async fn create(project: &Project, spec: &mut Cluster) -> Result<Self> {
        let dir = tempfile::Builder::new().prefix("locker-drill-").tempdir()?;
        let keys = dir.path().join("keys");
        let mut gates = BTreeMap::new();
        let mut proxies = JoinSet::new();
        for (n, addr) in &mut spec.peers {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
            *addr = listener.local_addr()?;
            let port = addr.port();
            let gate = Arc::new(Gate::default());
            gates.insert(n.clone(), gate.clone());
            proxies.spawn(async move {
                let mut flows = JoinSet::new();
                while let Ok((client, _)) = listener.accept().await {
                    while flows.try_join_next().is_some() {}
                    flows.spawn(relay(client, port, gate.clone()));
                }
            });
        }
        identity::create(&keys, project.name(), spec)?;
        for n in spec.peers.keys() {
            identity::provision(
                &keys.join(format!("{n}.locker-ticket")),
                &dir.path().join("nodes").join(n),
            )?;
        }
        let operator =
            Transport::open(&keys.join("operator.locker-id"), true, Some(BACKEND.into()))?;
        Ok(Self {
            operator,
            leader: None,
            gates,
            proxies,
            children: BTreeMap::new(),
            dir,
        })
    }

    pub fn start(&mut self, name: &str) -> Result<()> {
        ensure!(
            self.gates.contains_key(name) && !self.children.contains_key(name),
            "invalid lab restart"
        );
        let state = self.dir.path().join("nodes").join(name);
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(state.join("voter.log"))?;
        let child = Command::new(std::env::current_exe()?)
            .current_dir(&state)
            .args(["node", "serve", "--state"])
            .arg(&state)
            .args(["--bind", &BACKEND.to_string()])
            .env_remove("LOCKER_FLEET_IDENTITY")
            .env_remove("LOCKER_FLEET_GATEWAY")
            .env("LOCKER_NO_UPDATE", "1")
            .env("LOCKER_LAB_CHILD", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()?;
        self.children.insert(name.to_owned(), child);
        Ok(())
    }

    pub fn stop(&mut self, name: &str) -> Result<()> {
        let child = self.children.get_mut(name).context("no such lab process")?;
        ensure!(
            child.try_wait()?.is_none(),
            "{name} exited before injection"
        );
        child.kill()?;
        child.wait()?;
        self.children.remove(name);
        Ok(())
    }

    pub fn pause(&self, name: &str) {
        let gate = &self.gates[name];
        gate.blocked.store(0, Ordering::Relaxed);
        gate.paused.store(true, Ordering::Release);
    }

    pub fn resume(&self, name: &str) -> Result<usize> {
        let gate = &self.gates[name];
        gate.paused.store(false, Ordering::Release);
        let n = gate.blocked.load(Ordering::Relaxed);
        ensure!(n > 0, "fault did not intercept any peer traffic");
        Ok(n)
    }

    pub async fn sample(&mut self) -> Result<Sample> {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            for (n, p) in &mut self.children {
                if let Some(code) = p.try_wait()? {
                    bail!("lab voter {n} exited unexpectedly ({code})");
                }
            }
            let mut names: Vec<_> = self.children.keys().collect();
            names.sort_by_key(|n| Some(*n) != self.leader.as_ref());
            for n in names {
                match wire::admin(&self.operator, n, &Request::Storage { json: true }).await {
                    Ok(Reply::Text(text)) => {
                        let sample: Sample = serde_json::from_str(&text)?;
                        self.leader = Some(n.clone());
                        return Ok(sample);
                    }
                    Ok(Reply::Redirect(next)) => self.leader = next,
                    _ => {}
                }
            }
            ensure!(Instant::now() < deadline, "no leader in local lab");
            sleep(Duration::from_millis(20)).await;
        }
    }
}

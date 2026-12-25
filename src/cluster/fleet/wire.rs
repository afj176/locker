//! A persistent authenticated peer stream for Raft and resource reports.
//! A separate TLS connection per forwarded TCP flow avoids head-of-line blocking.
use super::*;
use identity::Transport;
use protobuf::Message as _;
use raft::eraftpb::Message;
use state::{Health, Shared, Task};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    sync::{Semaphore, mpsc, oneshot},
    time::{sleep, timeout},
};

const RAFT: u8 = 1;
const REPORT: u8 = 2;
const API: u8 = 3;
const OPEN: u8 = 4;
const DISK: u8 = 5;
const PUSH: u8 = 6;
const GET: u8 = 7;
const VERIFY: u8 = 8;
const RETRY_DISK: u8 = 9;
const TOOLS: u8 = 10;
mod tools;
pub(super) use tools::operator as replica_tools;
const LIMIT: usize = 24 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(6);

// A report from B only proves B -> A. B must echo a recent challenge
// sent on A's independent outbound stream before it counts towards health.
#[derive(Default)]
pub(super) struct Contact {
    pub window: detector::Window,
    outgoing: std::collections::VecDeque<(u64, Instant)>,
    echo: u64,
}

#[derive(Serialize, Deserialize)]
struct Report {
    challenge: u64,
    echo: u64,
    health: Health,
}

impl Contact {
    pub fn challenge(&mut self, nonce: u64, now: Instant) -> u64 {
        if self.outgoing.len() == 16 {
            self.outgoing.pop_front();
        }
        self.outgoing.push_back((nonce, now));
        self.echo
    }

    pub fn receive(&mut self, nonce: u64, echo: u64, expiry: Duration) -> Option<Instant> {
        self.echo = nonce;
        let i = self.outgoing.iter().position(|(n, _)| *n == echo)?;
        let (_, sent) = self.outgoing.drain(..=i).next_back()?;
        (sent.elapsed() < expiry).then_some(sent)
    }
}

pub(super) enum Event {
    #[cfg(test)]
    Transfer(u64),
    Peer(Message),
    Disk(
        blocks::Stamp,
        disk::Record,
        oneshot::Sender<locker_core::storage::Answer>,
    ),
    Client(Box<Request>, oneshot::Sender<Reply>),
}

async fn send<W: AsyncWrite + Unpin>(w: &mut W, kind: u8, data: &[u8]) -> Result<()> {
    ensure!(data.len() <= LIMIT, "oversized fleet frame");
    let mut header = [0; 5];
    header[0] = kind;
    header[1..].copy_from_slice(&(data.len() as u32).to_be_bytes());
    if data.len() <= 16 * 1024 - 5 {
        let mut frame = Vec::with_capacity(5 + data.len());
        frame.extend(header);
        frame.extend(data);
        w.write_all(&frame).await?;
    } else {
        w.write_all(&header).await?;
        w.write_all(data).await?;
    }
    w.flush().await?;
    Ok(())
}
async fn read<R: AsyncRead + Unpin>(r: &mut R) -> Result<(u8, Vec<u8>)> {
    let kind = r.read_u8().await?;
    let n = r.read_u32().await? as usize;
    ensure!(n <= LIMIT, "oversized fleet frame");
    let mut bytes = vec![0; n];
    r.read_exact(&mut bytes).await?;
    Ok((kind, bytes))
}

pub(super) async fn admin(t: &Transport, node: &str, req: &Request) -> Result<Reply> {
    timeout(DEADLINE, async {
        let mut tls = timeout(Duration::from_millis(1200), t.connect(node)).await??;
        send(&mut tls, API, &serde_json::to_vec(req)?).await?;
        let (kind, data) = match read(&mut tls).await {
            Ok(frame) => frame,
            // A lost reply may hide a committed debit. Never resubmit it
            // through a new leader, even if the first connection failed.
            Err(_) if matches!(req, Request::Coordinate(_)) => {
                return Ok(Reply::Error("gateway decision unknown".into()));
            }
            Err(e) => return Err(e),
        };
        ensure!(kind == API, "invalid admin reply");
        Ok(serde_json::from_slice(&data)?)
    })
    .await?
}

pub(super) type Outgoing = BTreeMap<u64, mpsc::Sender<Message>>;
pub(super) fn links(t: &Arc<Transport>, shared: &Shared) -> Outgoing {
    let mut senders = Outgoing::new();
    refresh(t, shared, &mut senders);
    senders
}

pub(super) fn refresh(t: &Arc<Transport>, shared: &Shared, senders: &mut Outgoing) {
    let roster = t.directory();
    senders.retain(|id, _| roster.members.values().any(|p| p.id == *id));
    if t.number(&t.id.name) != t.local_id {
        senders.clear();
        return;
    }
    for (peer, p) in &roster.members {
        if p.id == t.local_id || senders.contains_key(&p.id) {
            continue;
        }
        let (tx, mut rx) = mpsc::channel::<Message>(32);
        senders.insert(p.id, tx);
        let (to, t, shared) = (peer.clone(), t.clone(), shared.clone());
        tokio::spawn(async move {
            loop {
                // Never replay queued heartbeats from a former session.
                while rx.try_recv().is_ok() {}
                if rx.is_closed() {
                    break;
                }
                if let Ok(Ok(mut tls)) = timeout(Duration::from_secs(2), t.connect(&to)).await {
                    let mut last = Instant::now() - Duration::from_secs(1);
                    loop {
                        let period = detector::cadence(&shared.read().unwrap().world.policy);
                        let (kind, bytes) = if last.elapsed() >= period {
                            last = Instant::now();
                            let mut bytes = [0; 8];
                            if super::super::random(&mut bytes).is_err() {
                                break;
                            }
                            let challenge = u64::from_le_bytes(bytes).max(1);
                            let mut state = shared.write().unwrap();
                            let echo = state
                                .links
                                .entry(to.clone())
                                .or_default()
                                .challenge(challenge, last);
                            let mut health = state
                                .stats
                                .get(&t.id.name)
                                .map(|(_, h)| h.clone())
                                .unwrap_or_default();
                            health.synced = state.synced();
                            drop(state);
                            (
                                REPORT,
                                serde_json::to_vec(&Report {
                                    challenge,
                                    echo,
                                    health,
                                })
                                .unwrap(),
                            )
                        } else {
                            match timeout(period.saturating_sub(last.elapsed()), rx.recv()).await {
                                Ok(Some(msg)) => (RAFT, msg.write_to_bytes().unwrap()),
                                Ok(None) => return,
                                Err(_) => continue,
                            }
                        };
                        if !matches!(
                            timeout(Duration::from_secs(2), send(&mut tls, kind, &bytes)).await,
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                }
                sleep(Duration::from_millis(200)).await;
            }
        });
    }
}

pub(super) async fn serve(
    listener: TcpListener,
    t: Arc<Transport>,
    shared: Shared,
    tx: mpsc::Sender<Event>,
) -> Result<()> {
    let bound = Arc::new(Semaphore::new(256));
    let mut connections = tokio::task::JoinSet::new();
    loop {
        let (socket, _) = listener.accept().await?;
        let Ok(permit) = bound.clone().try_acquire_owned() else {
            continue;
        };
        let (t, shared, tx) = (t.clone(), shared.clone(), tx.clone());
        // Closing the voter must close already pooled data links too.
        while connections.try_join_next().is_some() {}
        connections.spawn(async move {
            let _permit = permit;
            let _ = incoming(socket, t, shared, tx).await;
        });
    }
}

async fn incoming(
    socket: TcpStream,
    t: Arc<Transport>,
    shared: Shared,
    tx: mpsc::Sender<Event>,
) -> Result<()> {
    socket.set_nodelay(true)?;
    let mut stream = timeout(DEADLINE, t.server().accept(socket)).await??;
    let name = t.identify(stream.get_ref().1.peer_certificates())?;
    let sender = t.number(&name);

    loop {
        let (kind, data) = timeout(DEADLINE, read(&mut stream)).await??;
        ensure!(
            t.number(&t.id.name) == t.local_id && t.number(&name) == sender,
            "membership revoked"
        );
        ensure!(
            name != t.id.name || matches!(kind, DISK | RETRY_DISK),
            "duplicate identity"
        );
        // Simulate silent links on both new and pooled TLS streams.
        #[cfg(test)]
        if shared.read().unwrap().partition.contains(&name) {
            continue;
        }
        match kind {
            PUSH if sender == 0 || t.directory().members.get(&name).is_some_and(|p| p.voter) => {
                let db = blocks::depot(&shared)?;
                ensure!(
                    locality::allowed(&shared.read().unwrap(), &t.id.name),
                    "storage floor reached"
                );
                ensure!(data.len() >= 8, "missing storage generation");
                let generation = u64::from_be_bytes(data[..8].try_into().unwrap());
                tokio::task::spawn_blocking(move || db.receive(&data[8..], Some(generation)))
                    .await??;
                send(&mut stream, PUSH, b"ok").await?;
            }
            VERIFY if sender > 0 && t.directory().members.get(&name).is_some_and(|p| p.voter) => {
                let cut = u64::from_be_bytes(data.as_slice().try_into()?);
                let start = Instant::now();
                // A commit notification can still be in flight on the
                // separate Raft link. Never hold the state lock while waiting.
                while shared.read().unwrap().world.applied < cut
                    && start.elapsed() < Duration::from_millis(120)
                {
                    sleep(Duration::from_millis(1)).await;
                }
                let proof = shared.read().unwrap().proof(cut);
                send(&mut stream, VERIFY, &serde_json::to_vec(&proof)?).await?;
            }
            GET => {
                let db = blocks::depot(&shared)?;
                ensure!(data.len() <= 8192, "oversized request");
                let ids: Vec<String> = serde_json::from_slice(&data)?;
                let batch =
                    tokio::task::spawn_blocking(move || blocks::select(&db, &ids)).await??;
                send(
                    &mut stream,
                    GET,
                    &blocks::pack(
                        &batch,
                        blocks::depot(&shared)?.compress.load(Ordering::Relaxed),
                    )?,
                )
                .await?;
            }
            DISK | RETRY_DISK
                if sender > 0 && t.directory().members.get(&name).is_some_and(|p| p.voter) =>
            {
                ensure!(
                    data.len() <= locker_core::storage::CHUNK + 2048,
                    "oversized mutation"
                );
                let started = Instant::now();
                let call = decode_call(&data)?;
                let (reply, rx) = oneshot::channel();
                let mut record = disk::Record {
                    node: name.clone(),
                    receipt: call.change.as_ref().map(|_| digest(&data)),
                    retry: kind == RETRY_DISK,
                    call,
                };
                let epoch = blocks::prepare(&t, &shared, &mut record).await?;
                tx.send(Event::Disk(epoch, record, reply))
                    .await
                    .map_err(|_| anyhow::anyhow!("stopped"))?;
                let response = timeout(DEADLINE, rx).await??;
                if data.first() == Some(&b'W')
                    && matches!(response, locker_core::storage::Answer::Saved)
                {
                    let mut s = shared.write().unwrap();
                    recovery::observe(&mut s, started.elapsed());
                }
                #[cfg(test)]
                if matches!(response, locker_core::storage::Answer::Saved)
                    && std::mem::take(&mut shared.write().unwrap().drop_reply)
                {
                    return Ok(());
                }
                send(&mut stream, kind, &serde_json::to_vec(&response)?).await?;
            }
            #[cfg(target_os = "linux")]
            TOOLS if name == "operator" => {
                return tools::serve(&t, &shared, stream, &data).await;
            }
            API if name == "operator" => {
                let (response, rx) = oneshot::channel();
                let request = serde_json::from_slice(&data)?;
                tx.send(Event::Client(request, response))
                    .await
                    .map_err(|_| anyhow::anyhow!("stopped"))?;
                send(&mut stream, API, &serde_json::to_vec(&rx.await?)?).await?;
                break;
            }
            REPORT if sender > 0 => {
                let report: Report = serde_json::from_slice(&data)?;
                let mut state = shared.write().unwrap();
                ensure!(t.number(&name) == sender, "membership revoked");
                let expiry = state.expiry(&name);
                let policy = state.world.policy;
                let link = state.links.entry(name.clone()).or_default();
                if let Some(sent) = link.receive(report.challenge, report.echo, expiry) {
                    link.window.record(sent, Instant::now(), &policy);
                    state.slow_pushes.remove(&name);
                    state.stats.insert(name.clone(), (sent, report.health));
                }
            }
            RAFT if sender > 0 => {
                let msg = Message::parse_from_bytes(&data)?;
                ensure!(
                    msg.from == sender && msg.to == t.number(&t.id.name),
                    "incorrect Raft peer"
                );
                tx.send(Event::Peer(msg))
                    .await
                    .map_err(|_| anyhow::anyhow!("stopped"))?;
            }
            OPEN => {
                let roster = t.directory();
                ensure!(
                    roster.members.get(&t.id.name).is_some_and(|p| p.voter)
                        && (sender == 0 || roster.members.get(&name).is_some_and(|p| p.voter)),
                    "voter required"
                );
                let (port, key): (u16, Option<String>) = serde_json::from_slice(&data)?;
                let mut ingress = None;
                let (mut socket, _pin) = if name == "operator" {
                    // The optional operator selector is a service, never a
                    // replica. A stale HTTP rule must not follow a reused port.
                    let expected = key.as_deref();
                    let local_port = {
                        let s = shared.read().unwrap();
                        ensure!(
                            !s.upgrading
                                && !s.world.leaving(&t.id.name)
                                && s.health(&t.id.name).is_some_and(
                                    // An unrelated commit must not interrupt an existing
                                    // publication. The live listener and ready route are checked here.
                                    |h| h.binding_error.is_none()
                                )
                                && s.world.routes(port).iter().any(|task| expected
                                    .is_none_or(|service| service == task.slot.service)
                                    && s.ready(task)),
                            "no ready publication"
                        );
                        ingress = Some(s.ingress.clone());
                        *s.publications.get(&port).context("publication closed")?
                    };
                    (
                        TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, local_port)).await?,
                        None,
                    )
                } else {
                    ensure!(sender > 0, "worker identity required");
                    let (stream, pin) =
                        local(&shared, &key.context("missing replica")?, port).await?;
                    (stream, Some(pin))
                };
                stream.write_u8(1).await?;
                stream.flush().await?;
                copy_bidirectional(&mut stream, &mut socket).await?;
                drop(ingress);
                break;
            }
            _ => bail!("operation not permitted for this identity"),
        }
    }
    Ok(())
}

async fn local(
    shared: &Shared,
    key: &str,
    port: u16,
) -> Result<(TcpStream, Arc<super::super::lease::Endpoint>)> {
    let (addr, pin) = {
        let s = shared.read().unwrap();
        ensure!(!s.upgrading, "voter draining for upgrade");
        let lease = s.local.get(key).context("unknown replica")?;
        ensure!(lease.endpoint.ready(), "unready replica");
        // Do not open a new stream to an assignment retired by a handoff.
        ensure!(
            s.world.routes(port).iter().any(|task| {
                task.key == key
                    && task
                        .volume
                        .as_ref()
                        .is_none_or(|(name, _)| s.world.writer(name).is_some_and(|w| w.key == key))
            }),
            "retired replica"
        );
        (
            *lease.endpoint.ports.get(&port).context("unknown port")?,
            lease.endpoint.clone(),
        )
    };
    Ok((
        TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, addr)).await?,
        pin,
    ))
}

async fn tunnel(
    t: &Transport,
    peer: &str,
    key: Option<&str>,
    port: u16,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
    open(t.connect(peer).await?, key, port).await
}

async fn open(
    mut tls: tokio_rustls::client::TlsStream<TcpStream>,
    key: Option<&str>,
    port: u16,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
    send(&mut tls, OPEN, &serde_json::to_vec(&(port, key))?).await?;
    ensure!(tls.read_u8().await? == 1, "forwarding rejected");
    Ok(tls)
}

// Establish one authenticated publication before handing it any application bytes.
pub(super) async fn publication(
    t: Arc<Transport>,
    voters: Vec<String>,
    port: u16,
    service: Option<&str>,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
    let mut attempts = tokio::task::JoinSet::new();
    for (i, peer) in voters.into_iter().enumerate() {
        let t = t.clone();
        attempts.spawn(async move {
            sleep(Duration::from_millis(i as u64 * 65)).await;
            timeout(Duration::from_secs(2), t.connect(&peer)).await
        });
    }
    while let Some(result) = attempts.join_next().await {
        if let Ok(Ok(Ok(tls))) = result
            && let Ok(Ok(stream)) =
                timeout(Duration::from_millis(650), open(tls, service, port)).await
        {
            return Ok(stream);
        }
    }
    bail!("no voter accepts the publication")
}

pub(super) async fn route(
    listener: TcpListener,
    port: u16,
    t: Arc<Transport>,
    shared: Option<Shared>,
) {
    let cursor = AtomicUsize::new(0);
    let bound = Arc::new(Semaphore::new(128));
    while let Ok((mut client, _)) = listener.accept().await {
        let Ok(permit) = bound.clone().try_acquire_owned() else {
            continue;
        };
        let ingress = if let Some(s) = &shared {
            let state = s.read().unwrap();
            if state.upgrading {
                continue;
            }
            Some(state.ingress.clone())
        } else {
            None
        };
        let mut targets: Vec<(String, Option<String>)> = match &shared {
            Some(shared) => {
                let s = shared.read().unwrap();
                s.world
                    .routes(port)
                    .into_iter()
                    .filter(|task| s.ready(task))
                    .map(|Task { node, key, .. }| (node, Some(key)))
                    .collect()
            }
            None => t.directory().voters().map(|n| (n.clone(), None)).collect(),
        };
        let n = targets.len();
        if n == 0 {
            continue;
        }
        let turn = cursor.fetch_add(1, Ordering::Relaxed);
        targets.rotate_left(turn % n);
        let mut first = None;
        let mut meter = None;
        if let Some(shared) = &shared {
            let (mode, m) = {
                let s = shared.read().unwrap();
                let mode = s
                    .world
                    .active
                    .as_ref()
                    .or(s.world.next.as_ref())
                    .map(|r| r.deployment.cluster.balance)
                    .unwrap_or_default();
                (mode, s.meter.clone())
            };
            m.rank(mode, turn, &mut targets);
            // Reserve before the next accept, including concurrent handshakes.
            first = Some(m.reserve(targets[0].1.clone().unwrap()));
            meter = Some(m);
        }
        let (t, shared) = (t.clone(), shared.clone());
        tokio::spawn(async move {
            let _permit = permit;
            let _ingress = ingress;
            let _ = client.set_nodelay(true);
            if shared.is_none() {
                let peers = targets.into_iter().map(|(name, _)| name).collect();
                if let Ok(mut stream) = publication(t, peers, port, None).await {
                    let _ = copy_bidirectional(&mut client, &mut stream).await;
                }
                return;
            }
            let Some(meter) = meter else { return };
            for (peer, key) in targets {
                let flow = first
                    .take()
                    .unwrap_or_else(|| meter.reserve(key.clone().unwrap()));
                if peer == t.id.name {
                    if let (Some(shared), Some(key)) = (&shared, &key)
                        && let Ok((mut target, _pin)) = local(shared, key, port).await
                    {
                        let mut observed = flow.connected(client);
                        let _ = copy_bidirectional(&mut observed, &mut target).await;
                        break;
                    }
                } else if let Ok(Ok(mut target)) = timeout(
                    Duration::from_secs(2),
                    tunnel(&t, &peer, key.as_deref(), port),
                )
                .await
                {
                    let mut observed = flow.connected(client);
                    let _ = copy_bidirectional(&mut observed, &mut target).await;
                    break;
                }
            }
        });
    }
}
#[cfg(test)]
pub(super) async fn storage(
    t: &Transport,
    node: &str,
    call: &disk::Call,
) -> Result<locker_core::storage::Answer> {
    exchange(t, node, call, false).await
}

#[cfg(any(test, target_os = "linux"))]
pub(super) async fn exchange(
    t: &Transport,
    node: &str,
    call: &disk::Call,
    retry: bool,
) -> Result<locker_core::storage::Answer> {
    let tag = if retry { RETRY_DISK } else { DISK };
    Ok(serde_json::from_slice(
        &rpc(t, node, tag, &encode_call(call)?).await?,
    )?)
}

// Keep data connections separate from heartbeats. Return only completed
// exchanges to the pool so cancellation cannot desynchronize a frame.
type Stream = tokio_rustls::client::TlsStream<TcpStream>;
pub(super) type Pool = std::sync::Mutex<BTreeMap<(u64, u8), (Instant, Stream)>>;
async fn rpc(t: &Transport, n: &str, kind: u8, body: &[u8]) -> Result<Vec<u8>> {
    let id = t.number(n);
    ensure!(id > 0, "unknown storage peer");
    timeout(DEADLINE, async {
        let cached = t.pool.lock().unwrap().remove(&(id, kind));
        let mut stream = match cached {
            Some((idle, stream)) if idle.elapsed() < DEADLINE / 2 => stream,
            _ => t.connect(n).await?,
        };
        send(&mut stream, kind, body).await?;
        let (tag, result) = read(&mut stream).await?;
        ensure!(
            tag == kind && t.number(n) == id,
            "storage membership changed"
        );
        t.pool
            .lock()
            .unwrap()
            .insert((id, kind), (Instant::now(), stream));
        Ok(result)
    })
    .await?
}
pub(super) async fn verify(t: &Transport, n: &str, cut: u64) -> Result<(u64, maintenance::Sample)> {
    let response = timeout(
        Duration::from_millis(500),
        rpc(t, n, VERIFY, &cut.to_be_bytes()),
    )
    .await??;
    Ok(serde_json::from_slice(&response)?)
}

pub(super) async fn get(t: &Transport, n: &str, ids: &[String]) -> Result<blocks::Batch> {
    blocks::unpack(&rpc(t, n, GET, &serde_json::to_vec(ids)?).await?)
}
pub(super) async fn push(t: &Transport, n: &str, generation: u64, body: &[u8]) -> Result<()> {
    let mut frame = generation.to_be_bytes().to_vec();
    frame.extend_from_slice(body);
    ensure!(
        rpc(t, n, PUSH, &frame).await? == b"ok",
        "block write failed"
    );
    Ok(())
}

#[cfg(any(test, target_os = "linux"))]
fn encode_call(call: &disk::Call) -> Result<Vec<u8>> {
    if let Some(change) = &call.change
        && matches!(change.edit, locker_core::storage::Edit::Write { .. })
    {
        let mut buf = vec![b'W'];
        let meta = serde_json::to_vec(&(&call.volume, &call.key))?;
        buf.extend(u16::try_from(meta.len())?.to_be_bytes());
        buf.extend(meta);
        change.append_write(&mut buf);
        return Ok(buf);
    }
    Ok(serde_json::to_vec(call)?)
}
fn decode_call(data: &[u8]) -> Result<disk::Call> {
    if data.first() != Some(&b'W') {
        return Ok(serde_json::from_slice(data)?);
    }
    ensure!(data.len() >= 3, "short mutation");
    let n = u16::from_be_bytes([data[1], data[2]]) as usize;
    ensure!(n <= 1024 && data.len() >= 3 + n, "invalid write header");
    let (volume, key) = serde_json::from_slice(&data[3..3 + n])?;
    let change = Some(
        locker_core::storage::Mutation::parse_write(&data[3 + n..]).context("invalid extent")?,
    );
    Ok(disk::Call {
        volume,
        key,
        change,
    })
}

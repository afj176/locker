use super::Desired;
use anyhow::{Context, Result};
use std::{
    collections::BTreeMap,
    fs, io,
    net::{Ipv4Addr, SocketAddrV4, TcpListener, UdpSocket},
    os::fd::AsRawFd,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};
use tokio::{net::TcpStream, sync::Semaphore, time::timeout};

use locker_runtime::egress::Uplink;

enum Request {
    Dial(
        u16,
        tokio::sync::oneshot::Sender<io::Result<std::net::TcpStream>>,
    ),
    Bind(u16, mpsc::Sender<io::Result<TcpListener>>),
    Connect(fs::File, mpsc::Sender<Result<Uplink>>),
}

struct Route {
    target: Arc<Pool>,
    task: tokio::task::JoinHandle<()>,
}

pub struct Network {
    bind: mpsc::Sender<Request>,
    routes: BTreeMap<Binding, Route>,
    rt: tokio::runtime::Runtime,
    slots: Arc<Semaphore>,
    direct: Option<super::direct::Link>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Binding {
    Host(u16),
    Private(SocketAddrV4),
}
pub struct Pending(BTreeMap<Binding, Route>);
impl Drop for Route {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub struct Backend {
    ip: Ipv4Addr,
    ready: AtomicBool,
    active: AtomicUsize,
}
impl Backend {
    pub fn new(ip: Ipv4Addr) -> Arc<Self> {
        Arc::new(Self {
            ip,
            ready: AtomicBool::new(false),
            active: AtomicUsize::new(0),
        })
    }
    pub fn admit(&self, ready: bool) {
        self.ready.store(ready, Ordering::Release);
    }
    pub fn admitted(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }
    pub fn busy(&self) -> bool {
        self.active.load(Ordering::Acquire) > 0
    }
}

struct Connection(Arc<Backend>);
impl Drop for Connection {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::Release);
    }
}
#[derive(Clone)]
struct Destination {
    port: u16,
    members: Vec<Arc<Backend>>,
}
#[derive(Default)]
pub(super) struct Pool {
    current: RwLock<Option<Destination>>,
    cursor: AtomicUsize,
}
impl Pool {
    // Pin the selected member while holding the read lock. Once a writer
    // removes it, every pre-existing stream is accounted for by the drain.
    fn select(&self, tried: &[Arc<Backend>]) -> Option<(Connection, u16)> {
        let guard = self.current.read().unwrap();
        let d = guard.as_ref()?;
        for _ in 0..d.members.len() {
            let index = self.cursor.fetch_add(1, Ordering::Relaxed) % d.members.len();
            let member = &d.members[index];
            if member.admitted() && !tried.iter().any(|b| Arc::ptr_eq(b, member)) {
                member.active.fetch_add(1, Ordering::Relaxed);
                return Some((Connection(member.clone()), d.port));
            }
        }
        None
    }
    pub async fn proxy<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
        &self,
        client: &mut S,
    ) -> io::Result<()> {
        let mut tried = vec![];
        while let Some((guard, port)) = self.select(&tried) {
            let connect = TcpStream::connect((guard.0.ip, port));
            if let Ok(Ok(mut server)) = timeout(Duration::from_secs(1), connect).await {
                // Only connection setup may fail over. Never replay a request.
                tokio::io::copy_bidirectional(client, &mut server).await?;
                return Ok(());
            }
            tried.push(guard.0.clone());
        }
        Err(io::ErrorKind::ConnectionRefused.into())
    }
}

fn destinations(d: &Desired) -> BTreeMap<Binding, Destination> {
    let mut routes = BTreeMap::new();
    for (name, spec) in &d.project.workload().services {
        for p in &spec.ports {
            let members = d
                .backends
                .iter()
                .filter(|(n, _)| d.project.logical(n) == name)
                .map(|(_, b)| b.clone())
                .collect();
            let dest = Destination {
                port: p.container,
                members,
            };
            if spec.pooled() {
                for ip in d.topology.endpoints(name) {
                    routes.insert(
                        Binding::Private(SocketAddrV4::new(ip, p.container)),
                        dest.clone(),
                    );
                }
            }
            routes.insert(Binding::Host(p.host), dest);
        }
    }
    routes
}

pub fn isolate() -> Result<Network> {
    let vsock = super::limits::wsl()
        .then(|| {
            super::direct::listen()
                .map_err(|e| eprintln!("WSL relay only: {e}"))
                .ok()
        })
        .flatten();
    // SAFETY: this is single-threaded. The caller has already permanently dropped root.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    if unsafe { libc::unshare(libc::CLONE_NEWUSER) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    fs::write("/proc/self/uid_map", format!("1000 {uid} 1\n")).context("mapping project UID")?;
    fs::write("/proc/self/setgroups", "deny\n").context("disabling supplementary groups")?;
    fs::write("/proc/self/gid_map", format!("1000 {gid} 1\n")).context("mapping project GID")?;
    // Keep one sleeping thread on WSL loopback. Only this thread can reserve
    // additional host ports when a subsequent up changes publications.
    let (bind, requests) = mpsc::channel::<Request>();
    std::thread::Builder::new()
        .name("locker-bind".into())
        .spawn(move || {
            for request in requests {
                match request {
                    Request::Dial(port, reply) => {
                        let _ = reply.send(std::net::TcpStream::connect_timeout(
                            &(Ipv4Addr::LOCALHOST, port).into(),
                            Duration::from_millis(300),
                        ));
                    }
                    Request::Bind(port, reply) => {
                        let _ = reply.send(TcpListener::bind((Ipv4Addr::LOCALHOST, port)));
                    }
                    Request::Connect(tap, reply) => {
                        let _ = reply.send(Uplink::start(tap));
                    }
                }
            }
        })?;
    if unsafe { libc::unshare(libc::CLONE_NEWNET) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    // SAFETY: ifreq is a zero-initialized C structure. Both ioctl calls use
    // the flags member, with a fixed, NUL-terminated interface name.
    unsafe {
        let mut req: libc::ifreq = std::mem::zeroed();
        req.ifr_name[0] = b'l' as _;
        req.ifr_name[1] = b'o' as _;
        if libc::ioctl(socket.as_raw_fd(), libc::SIOCGIFFLAGS as _, &mut req) < 0 {
            return Err(io::Error::last_os_error().into());
        }
        req.ifr_ifru.ifru_flags |= libc::IFF_UP as i16;
        if libc::ioctl(socket.as_raw_fd(), libc::SIOCSIFFLAGS as _, &req) < 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    // A dedicated reactor keeps all existing streams flowing while the main
    // supervisor is waiting for a replacement to become healthy.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let slots = Arc::new(Semaphore::new(256));
    let direct =
        vsock.and_then(|socket| super::direct::Link::start(&rt, socket, slots.clone()).ok());
    Ok(Network {
        bind,
        rt,
        routes: BTreeMap::new(),
        slots,
        direct,
    })
}

impl Network {
    pub fn link(&self) -> String {
        self.direct
            .as_ref()
            .map_or_else(|| "unavailable\n".to_string(), |d| d.info.clone())
    }
    pub fn connect(&self, tap: fs::File) -> Result<Uplink> {
        let (tx, rx) = mpsc::channel();
        self.bind
            .send(Request::Connect(tap, tx))
            .map_err(|_| anyhow::anyhow!("network worker exited"))?;
        rx.recv()?
    }

    // Reserve all bindings before changing the live set. New internal
    // listeners must be usable by dependent services during convergence.
    pub fn prepare(&self, desired: &Desired) -> Result<Pending> {
        let mut pending = BTreeMap::new();
        let _guard = self.rt.enter();
        for (key, dest) in destinations(desired) {
            if self.routes.contains_key(&key) {
                continue;
            }
            let listener = match key {
                Binding::Host(host) => {
                    let (tx, rx) = mpsc::channel();
                    self.bind
                        .send(Request::Bind(host, tx))
                        .map_err(|_| anyhow::anyhow!("port binder exited"))?;
                    rx.recv()?
                        .with_context(|| format!("binding 127.0.0.1:{host}"))?
                }
                Binding::Private(addr) => TcpListener::bind(addr)
                    .with_context(|| format!("binding service endpoint {addr}"))?,
            };
            listener.set_nonblocking(true)?;
            let listener = tokio::net::TcpListener::from_std(listener)?;
            let target = Arc::new(Pool::default());
            if matches!(key, Binding::Private(_)) {
                *target.current.write().unwrap() = Some(dest);
            }
            let task = self
                .rt
                .spawn(forward(listener, target.clone(), self.slots.clone()));
            pending.insert(key, Route { target, task });
        }
        Ok(Pending(pending))
    }

    // Switch one member at a time while retaining listener and stream identity.
    pub fn promote(&self, old: &Arc<Backend>, new: &Arc<Backend>) {
        for route in self.routes.values() {
            let mut current = route.target.current.write().unwrap();
            if let Some(d) = current.as_mut() {
                for member in &mut d.members {
                    if Arc::ptr_eq(old, member) {
                        *member = new.clone();
                    }
                }
            }
        }
    }

    pub fn restore(&self, old: &Desired) {
        for (key, dest) in destinations(old) {
            if let Some(route) = self.routes.get(&key) {
                *route.target.current.write().unwrap() = Some(dest);
            }
        }
    }
    pub fn commit(&mut self, pending: Pending, desired: &Desired) {
        self.routes.extend(pending.0);
        let mut selected = destinations(desired);
        self.routes.retain(|key, route| {
            let mut current = route.target.current.write().unwrap();
            *current = selected.remove(key);
            current.is_some()
        });
        if let Some(direct) = &self.direct {
            direct.commit(self.routes.iter().filter_map(|(key, r)| match key {
                Binding::Host(port) => Some((*port, r.target.clone())),
                Binding::Private(_) => None,
            }));
        }
    }
}
async fn forward(listener: tokio::net::TcpListener, target: Arc<Pool>, slots: Arc<Semaphore>) {
    loop {
        let Ok((mut client, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let route = target.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = route.proxy(&mut client).await;
        });
    }
}

// A native lease owns one private bridge and one local replica. Stable virtual
// addresses resolve to the node's loopback routers, never arbitrary host ports.
pub(super) type Links = BTreeMap<String, BTreeMap<u16, u16>>;

fn virtual_ip(index: usize) -> Ipv4Addr {
    Ipv4Addr::new(10, 219, 1, 128 + index as u8)
}

pub(super) fn records(links: &Links) -> String {
    let mut text = "127.0.0.1 localhost\n".to_string();
    for (i, name) in links.keys().enumerate() {
        text.push_str(&format!("{} {name}\n", virtual_ip(i)));
    }
    text
}

impl Network {
    pub(super) fn discover(&self, links: &Links) -> Result<()> {
        let _guard = self.rt.enter();
        for (i, ports) in links.values().enumerate() {
            let ip = virtual_ip(i);
            locker_runtime::link::address("br1", ip)?;
            for (&container, &host) in ports {
                let listener = TcpListener::bind((ip, container))?;
                listener.set_nonblocking(true)?;
                let listener = tokio::net::TcpListener::from_std(listener)?;
                let binder = self.bind.clone();
                let limit = self.slots.clone();
                self.rt.spawn(async move {
                    while let Ok((mut client, _)) = listener.accept().await {
                        let Ok(permit) = limit.clone().try_acquire_owned() else {
                            continue;
                        };
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        if binder.send(Request::Dial(host, tx)).is_err() {
                            break;
                        }
                        tokio::spawn(async move {
                            let _permit = permit;
                            if let Ok(Ok(socket)) = rx.await
                                && socket.set_nonblocking(true).is_ok()
                                && let Ok(mut remote) = TcpStream::from_std(socket)
                            {
                                let _ =
                                    tokio::io::copy_bidirectional(&mut client, &mut remote).await;
                            }
                        });
                    }
                });
            }
        }
        Ok(())
    }
}

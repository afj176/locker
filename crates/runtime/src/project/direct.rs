//! Optional Windows-to-guest transport for published ports. There is no
//! mutation interface here. Only host peers and committed routes qualify.
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, unix::AsyncFd},
    net::UnixStream,
    sync::{Semaphore, watch},
    time::timeout,
};

type Routes = BTreeMap<u16, Arc<super::network::Pool>>;
pub struct Link {
    pub info: String,
    table: watch::Sender<Routes>,
}

pub fn listen() -> io::Result<(OwnedFd, u32)> {
    // SAFETY: sockaddr_vm is a zero-initializable kernel ABI structure.
    // The socket is owned from creation until its final async registration.
    unsafe {
        let fd = libc::socket(
            libc::AF_VSOCK,
            libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            0,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = OwnedFd::from_raw_fd(fd);
        let mut addr: libc::sockaddr_vm = std::mem::zeroed();
        addr.svm_family = libc::AF_VSOCK as _;
        addr.svm_cid = u32::MAX;
        addr.svm_port = u32::MAX;
        let mut len = size_of_val(&addr) as libc::socklen_t;
        if libc::bind(fd, (&raw const addr).cast(), len) != 0
            || libc::listen(fd, 128) != 0
            || libc::getsockname(fd, (&raw mut addr).cast(), &mut len) != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok((owned, addr.svm_port))
    }
}

fn accept(fd: &OwnedFd) -> io::Result<Option<UnixStream>> {
    // SAFETY: the peer buffer is live until accept4 returns, and only an
    // accepted, nonblocking stream FD is transferred to the Tokio reactor.
    unsafe {
        let mut addr: libc::sockaddr_vm = std::mem::zeroed();
        let mut n = size_of_val(&addr) as libc::socklen_t;
        let client = libc::accept4(
            fd.as_raw_fd(),
            (&raw mut addr).cast(),
            &mut n,
            libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
        );
        if client < 0 {
            return Err(io::Error::last_os_error());
        }
        let stream = std::os::unix::net::UnixStream::from_raw_fd(client);
        if addr.svm_cid != 2 {
            return Ok(None);
        }
        UnixStream::from_std(stream).map(Some)
    }
}
impl Link {
    pub fn start(
        rt: &tokio::runtime::Runtime,
        (socket, port): (OwnedFd, u32),
        slots: Arc<Semaphore>,
    ) -> io::Result<Self> {
        let _guard = rt.enter();
        // SAFETY: the owned socket remains open, stable and nonblocking throughout registration.
        let fd = unsafe { AsyncFd::register(socket) }.map_err(io::Error::other)?;
        let mut cookie = [0u8; 16];
        File::open("/dev/urandom")?.read_exact(&mut cookie)?;
        let info = format!("LINK10 {port} {}\n", u128::from_le_bytes(cookie));
        let (table, rx) = watch::channel(Routes::new());
        rt.spawn(accept_loop(fd, slots, cookie, rx));
        Ok(Self { info, table })
    }
    pub fn commit(&self, routes: impl Iterator<Item = (u16, Arc<super::network::Pool>)>) {
        self.table.send_replace(routes.collect());
    }
}

async fn accept_loop(
    fd: AsyncFd<OwnedFd>,
    slots: Arc<Semaphore>,
    cookie: [u8; 16],
    rx: watch::Receiver<Routes>,
) {
    let handshakes = Arc::new(Semaphore::new(256));
    while let Ok(mut guard) = fd.readable().await {
        let stream = match guard.try_io(|fd| accept(fd.get_ref())) {
            Ok(Ok(Some(c))) => c,
            Ok(Err(_)) => {
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            _ => continue,
        };
        let Ok(permit) = handshakes.clone().try_acquire_owned() else {
            continue;
        };
        tokio::spawn(serve(stream, cookie, rx.clone(), slots.clone(), permit));
    }
}

async fn serve(
    mut stream: UnixStream,
    cookie: [u8; 16],
    mut routes: watch::Receiver<Routes>,
    slots: Arc<Semaphore>,
    hello_slot: tokio::sync::OwnedSemaphorePermit,
) -> io::Result<()> {
    let hello = async {
        stream.write_all(&cookie).await?;
        let port = stream.read_u16_le().await?;
        let kind = stream.read_u8().await?;
        Ok::<_, io::Error>((port, kind))
    };
    let (port, kind) = timeout(Duration::from_secs(3), hello).await??;
    let Some(route) = routes.borrow_and_update().get(&port).cloned() else {
        return Ok(());
    };
    if kind == 2 {
        // Only a nonce and authentication tag cross this boundary. Never
        // forward arbitrary strings or workload data to the control socket.
        timeout(Duration::from_millis(250), check(&mut stream)).await??;
    } else if kind == 0 {
        // A watch stream ties the host listener to a route's lifetime.
        // Retargeting the same port keeps established clients alive.
        stream.write_u8(1).await?;
        loop {
            match timeout(Duration::from_secs(30), routes.changed()).await {
                Ok(Err(_)) => break,
                Ok(Ok(())) => {
                    if !routes
                        .borrow()
                        .get(&port)
                        .is_some_and(|r| Arc::ptr_eq(r, &route))
                    {
                        break;
                    }
                }
                Err(_) => {
                    if !matches!(stream.try_read(&mut[0]),Err(e) if e.kind()==io::ErrorKind::WouldBlock)
                    {
                        break;
                    }
                }
            }
        }
    } else if kind == 1 {
        drop(hello_slot);
        let Ok(_slot) = slots.try_acquire_owned() else {
            return Ok(());
        };
        route.proxy(&mut stream).await?;
    }
    Ok(())
}

async fn check(stream: &mut UnixStream) -> io::Result<()> {
    let mut query = [0; 48];
    stream.read_exact(&mut query).await?;
    let mut socket = UnixStream::connect("control").await?;
    socket.write_all(b"check10\n").await?;
    socket.write_all(&query).await?;
    socket.shutdown().await?;
    let mut reply = Vec::new();
    socket.take(65536).read_to_end(&mut reply).await?;
    if !reply.starts_with(b"ERROR ") {
        stream.write_all(&reply).await?;
    }
    Ok(())
}

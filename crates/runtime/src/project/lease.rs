//! One foreground supervisor per leased replica. The SSH session owns it.
//! Never detach or leave a control socket or a durable copy of the bundle.
use super::{Desired, STOP, Supervisor, limits, stop};
use anyhow::{Result, ensure};
use locker_core::BUNDLE_LIMIT;
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    env,
    io::{self, Read, Write},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

pub(super) fn run(native: bool) -> Result<()> {
    // SAFETY: no threads have started yet. The handler only sets STOP.
    unsafe {
        ensure!(libc::getuid() != 0, "use a non-root SSH account");
        for signal in [libc::SIGHUP, libc::SIGTERM, libc::SIGINT] {
            libc::signal(signal, stop as *const () as libc::sighandler_t);
        }
    }
    limits::bootstrap()?;
    let mut input = io::stdin().lock();
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    let n = u32::from_le_bytes(header);
    ensure!(u64::from(n) <= BUNDLE_LIMIT, "oversized replica");
    let mut bytes = vec![0; n as usize];
    input.read_exact(&mut bytes)?;
    let mut links = super::network::Links::new();
    if native {
        input.read_exact(&mut header)?;
        let n = u32::from_le_bytes(header) as usize;
        ensure!(n <= 16384, "oversized discovery table");
        let mut frame = vec![0; n];
        input.read_exact(&mut frame)?;
        links = serde_json::from_slice(&frame)?;
        ensure!(
            links.len() <= 64
                && links
                    .iter()
                    .all(|(name, ports)| locker_core::valid_name(name)
                        && ports.len() <= 16
                        && ports.iter().all(|(from, to)| *from > 0 && *to > 0)),
            "invalid discovery links"
        );
    }
    let desired = Desired::load(bytes, "missing")?;
    ensure!(
        desired.project.services().len() == 1
            && desired
                .project
                .services()
                .values()
                .all(|s| s.build.is_none()
                    && (s.volumes.is_empty()
                        || (native
                            && s.volumes.len() == 1
                            && !s.volumes[0].bind()
                            && !s.volumes[0].read_only))),
        "invalid leased replica or volume"
    );
    // The runtime resolves hosts files and writable layers by project ID.
    // The manager generated a random ID. Exclusive creation prevents reusing
    // or removing an existing local project's state.
    let projects = locker_images::cache_root()?
        .parent()
        .unwrap()
        .join("projects");
    std::fs::create_dir_all(&projects)?;
    let work = tempfile::Builder::new()
        .prefix(desired.project.name())
        .rand_bytes(0)
        .tempdir_in(projects)?;
    env::set_current_dir(work.path())?;
    // Verify the actual forwards before entering the private network. The
    // normalized workload sorts ports by worker-side host port.
    for p in desired
        .project
        .services()
        .values()
        .flat_map(|s| &s.ports)
        .filter(|_| !native)
    {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, p.host))?;
        listener.set_nonblocking(true)?;
        let mut challenge = [0; 16];
        SystemRandom::new()
            .fill(&mut challenge)
            .map_err(|_| anyhow::anyhow!("no system randomness"))?;
        io::stdout().write_all(&challenge)?;
        io::stdout().flush()?;
        let start = Instant::now();
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.write_all(&challenge)?;
                    break;
                }
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        && start.elapsed() < Duration::from_secs(5) =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    // Declare the mount first so the supervisor stops the replica before
    // detaching the filesystem on every exit path.
    let _mount;
    let mut supervisor = Supervisor::new()?;
    // Park only after resolving and pinning the image, creating the work
    // directory and entering the supervisor namespace. The standby cannot
    // mount or execute user code. EOF cancels it when the voter exits.
    if native && env::var_os("LOCKER_STANDBY").is_some() {
        ensure!(
            desired
                .project
                .services()
                .values()
                .all(|s| s.volumes.len() == 1),
            "standby needs a volume"
        );
        io::stdout().write_all(b"WS")?;
        io::stdout().flush()?;
        let mut command = [0];
        if input.read(&mut command)? == 0 {
            return Ok(());
        }
        ensure!(command == *b"A", "invalid activation");
    }
    if let Some(v) = desired
        .project
        .services()
        .values()
        .next()
        .unwrap()
        .volumes
        .first()
    {
        _mount = super::volume::attach(desired.project.name(), &v.name)?;
    }
    supervisor.discovery(links);
    supervisor.apply(desired)?;
    let mut output = io::stdout().lock();
    output.write_all(b"L6")?;
    output.flush()?;
    // Ping/pong with one outstanding request. No other thread may run before
    // Supervisor::new unshares the user namespace. Keep ticking between pings.
    let mut seen = Instant::now();
    while !STOP.load(Ordering::Relaxed) && seen.elapsed() < Duration::from_secs(8) {
        supervisor.maintain();
        let mut fd = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: stdin is the live SSH pipe and fd is a single writable pollfd.
        let n = unsafe { libc::poll(&mut fd, 1, 75) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e.into());
        }
        if n > 0 {
            let mut ping = [0];
            if input.read(&mut ping)? == 0 || ping[0] != b'?' {
                break;
            }
            seen = Instant::now();
            output.write_all(&[u8::from(supervisor.ready())])?;
            output.flush()?;
        }
    }
    Ok(())
}

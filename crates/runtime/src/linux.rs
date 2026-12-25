mod health;
mod root;
mod tools;

use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs, io,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicI32, Ordering},
};

use anyhow::{Context, Result, ensure};
use locker_core::{BUNDLE_LIMIT, Bundle, Project};
use locker_images::{Digest, cache_root, load_config, store::parse_manifest};
use std::io::Read;

struct Membership {
    project: Project,
    name: String,
    bind_root: Option<String>,
    files: BTreeMap<String, String>,
}

impl Membership {
    fn read(name: &str) -> Result<Self> {
        let mut bytes = Vec::new();
        io::stdin().take(BUNDLE_LIMIT + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= BUNDLE_LIMIT,
            "project bundle too large"
        );
        let bundle: Bundle = serde_json::from_slice(&bytes)?;
        bundle.validate()?;
        let project = bundle.project;
        project.validate_execution()?;
        ensure!(
            project.services().contains_key(name),
            "missing project member"
        );
        use std::os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::MetadataExt,
        };
        let net = fs::File::open("/proc/self/ns/net")?;
        // SAFETY: NS_GET_USERNS returns a new fd for the owning user namespace.
        let owner = unsafe {
            fs::File::from_raw_fd(check(libc::ioctl(net.as_raw_fd(), libc::NS_GET_USERNS))?)
        };
        let map = fs::read_to_string("/proc/self/uid_map")?;
        let ids = map.split_whitespace().collect::<Vec<_>>();
        ensure!(
            matches!(ids.as_slice(), ["1000", outer, "1"] if outer.parse::<u32>().is_ok_and(|uid| uid != 0))
                && owner.metadata()?.ino() == fs::metadata("/proc/self/ns/user")?.ino(),
            "refusing to run a service outside the project network"
        );
        Ok(Self {
            project,
            name: name.into(),
            files: bundle.files,
            bind_root: bundle.bind_root,
        })
    }
}

struct Guest {
    writable: bool,
    layer: Option<PathBuf>,
    building: bool,
    online: bool,
    root: PathBuf,
    cwd: String,
    env: BTreeMap<String, String>,
    command: Vec<OsString>,
    member: Option<Membership>,
}

impl Guest {
    fn resolve(
        image: Option<Digest>,
        args: Vec<OsString>,
        entrypoint: Option<&[String]>,
    ) -> Result<Self> {
        let mut guest = Self {
            writable: false,
            layer: None,
            building: false,
            online: false,
            root: match locker_images::sibling("rootfs")? {
                path if path.is_dir() => path,
                _ => "/opt/locker/rootfs".into(),
            },
            cwd: "/".into(),
            env: BTreeMap::from([
                ("PATH".into(), "/bin".into()),
                ("HOME".into(), "/tmp".into()),
                ("USER".into(), "locker".into()),
                ("LANG".into(), "C".into()),
            ]),
            command: Vec::new(),
            member: None,
        };
        if let Some(key) = image {
            let cache = cache_root()?;
            let manifest = parse_manifest(&key.metadata(&cache)?)?;
            let config = load_config(&cache, &manifest)?.config;
            let snapshot = key.snapshot(&cache);
            ensure!(
                snapshot.symlink_metadata()?.is_dir() && snapshot.join("tree").is_file(),
                "missing image snapshot"
            );
            guest.root = snapshot.join("rootfs");
            guest.env.insert(
                "PATH".into(),
                "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into(),
            );
            for item in config.env.unwrap_or_default() {
                let (k, v) = item.split_once('=').context("invalid image environment")?;
                ensure!(
                    !k.is_empty() && !item.contains('\0'),
                    "invalid image environment"
                );
                guest.env.insert(k.to_owned(), v.to_owned());
            }
            if let Some(dir) = config.working_dir.filter(|s| !s.is_empty()) {
                ensure!(
                    dir.starts_with('/'),
                    "expected absolute image working directory"
                );
                guest.cwd = dir;
            }
            if let Some(user) = config
                .user
                .filter(|s| !s.is_empty() && s != "1000" && s != "1000:1000")
            {
                eprintln!("locker: image requests user {user:?}, using fixed UID/GID 1000");
            }
            if let Some(entry) = entrypoint {
                guest.command.extend(entry.iter().map(OsString::from));
            } else {
                guest.command.extend(
                    config
                        .entrypoint
                        .unwrap_or_default()
                        .into_iter()
                        .map(OsString::from),
                );
            }
            if args.is_empty() && entrypoint.is_none() {
                guest.command.extend(
                    config
                        .cmd
                        .unwrap_or_default()
                        .into_iter()
                        .map(OsString::from),
                );
            }
        }
        guest.command.extend(args);
        ensure!(
            !guest.command.is_empty(),
            "no default command in this image, supply a command after its name"
        );
        Ok(guest)
    }
}

fn check(value: i32) -> io::Result<i32> {
    if value == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(value)
    }
}

pub fn run() -> Result<u8> {
    let mut args = env::args_os().skip(1).peekable();
    let tools = args.peek().is_some_and(|s| s == "--tools");
    if tools {
        args.next();
    }
    let online = args.peek().is_some_and(|s| s == "--online");
    if online {
        args.next();
    }
    let writable = args.peek().is_some_and(|s| s == "--writable");
    if writable {
        args.next();
    }
    let layer = if args.peek().is_some_and(|s| s == "--layer") {
        args.next();
        let id = args
            .next()
            .and_then(|s| s.into_string().ok())
            .context("missing layer")?;
        ensure!(
            id.starts_with("locker-layer-")
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "invalid service layer"
        );
        Some(id)
    } else {
        None
    };
    let build = if args.peek().is_some_and(|s| s == "--build-stage") {
        args.next();
        let name = args
            .next()
            .context("missing stage")?
            .into_string()
            .map_err(|_| anyhow::anyhow!("invalid stage"))?;
        ensure!(
            name.starts_with("locker-stage-")
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "invalid build stage"
        );
        Some(name)
    } else {
        None
    };
    let in_project = args.peek().is_some_and(|s| s == "--service");
    if in_project {
        args.next();
    }
    let image = if args.peek().is_some_and(|s| s == "--image") {
        args.next();
        let digest = args
            .next()
            .and_then(|s| s.into_string().ok())
            .context("missing image digest")?;
        Some(Digest::try_from(digest).map_err(anyhow::Error::msg)?)
    } else {
        None
    };
    let hostname = args
        .next()
        .context("expected a hostname")?
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid hostname"))?;

    ensure!(
        (1..=63).contains(&hostname.len())
            && hostname
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || (in_project && b == b'_')),
        "invalid hostname"
    );
    let member = in_project
        .then(|| Membership::read(&hostname))
        .transpose()?;
    let spec = member.as_ref().map(|m| &m.project.services()[&hostname]);
    ensure!(
        !writable || (!in_project && image.is_some() && build.is_none()),
        "invalid writable root request"
    );
    // SAFETY: ID queries take no pointers. close_range drops inherited handles
    // above stderr. This binary is single threaded and owns no other open files.
    let (uid, gid) = unsafe {
        check(libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, 0u32) as i32)
            .context("closing inherited descriptors")?;
        (libc::getuid(), libc::getgid())
    };
    ensure!(
        uid != 0 && gid != 0,
        "run as the unprivileged Locker account"
    );
    // Bind before entering the guest mount tree. The listening descriptor
    // is close-on-exec and only PID 1 accepts requests after restrict().
    let listener = if tools {
        ensure!(in_project, "tools require a project service");
        let socket = std::os::unix::net::UnixListener::bind("io")?;
        socket.set_nonblocking(true)?;
        env::set_current_dir("/")?;
        Some(socket)
    } else {
        None
    };
    // The waiter holds this shared lock through namespace teardown.
    let lease = if let Some(id) = image.as_ref() {
        Some(locker_images::store::Store::open(cache_root()?)?.lease(id)?)
    } else {
        None
    };
    let mut guest = Guest::resolve(
        image,
        args.collect(),
        spec.and_then(|s| s.entrypoint.as_deref()),
    )?;
    if let Some(stage) = build {
        ensure!(
            !in_project && hostname == "build",
            "invalid build operation"
        );
        let directory = cache_root()?.join(stage);
        ensure!(directory.symlink_metadata()?.is_dir(), "unsafe build stage");
        guest.root = directory.join("rootfs");
        (guest.env, guest.cwd) = serde_json::from_reader(io::stdin().take(BUNDLE_LIMIT))?;
        ensure!(
            guest.cwd.starts_with('/'),
            "build working directory must be absolute"
        );
        guest.building = true;
    }
    if let Some(svc) = spec {
        guest.env.extend(svc.env.clone());
        if let Some(cwd) = &svc.working_dir {
            guest.cwd = cwd.clone();
        }
    }
    guest.online = spec.map_or(online, |s| s.egress);
    if let Some(id) = layer {
        let m = member
            .as_ref()
            .context("writable layers require a project")?;
        ensure!(
            !m.project.services()[&m.name].read_only,
            "unexpected layer for read-only service"
        );
        let dir = cache_root()?
            .parent()
            .context("missing state")?
            .join("projects")
            .join(m.project.name())
            .join(id);
        for path in [&dir, &dir.join("upper"), &dir.join("work")] {
            ensure!(
                path.symlink_metadata()?.is_dir(),
                "unsafe service layer path"
            );
        }
        guest.layer = Some(dir);
    }
    guest.writable = writable || guest.layer.is_some();
    guest.member = member;

    // SAFETY: the caller is single threaded. No fallback to host execution.
    check(unsafe { libc::unshare(libc::CLONE_NEWUSER) }).context("creating a user namespace")?;
    fs::write("/proc/self/uid_map", format!("1000 {uid} 1\n")).context("mapping uid")?;
    fs::write("/proc/self/setgroups", "deny\n").context("disabling setgroups")?;
    fs::write("/proc/self/gid_map", format!("1000 {gid} 1\n")).context("mapping gid")?;

    let _uplink = (online && !in_project)
        .then(locker_runtime::egress::Uplink::standalone)
        .transpose()
        .context("setting up outbound networking")?;
    let flags = libc::CLONE_NEWNS
        | libc::CLONE_NEWUTS
        | libc::CLONE_NEWIPC
        | if in_project || online {
            0
        } else {
            libc::CLONE_NEWNET
        }
        | libc::CLONE_NEWPID
        | libc::CLONE_NEWCGROUP;
    // SAFETY: unshare receives only flags. sethostname receives a valid buffer and length.
    unsafe {
        check(libc::unshare(flags))
            .context("creating process, mount, IPC, UTS, network and cgroup namespaces")?;
        check(libc::sethostname(hostname.as_ptr().cast(), hostname.len()))
            .context("setting hostname")?;
    }
    if !online && !in_project {
        locker_runtime::link::configure(&[]).context("bringing up private loopback")?;
    }
    install_forwarders()?;
    // A new PID namespace takes effect on the next child. This process stays
    // outside as the foreground waiter. No runtime worker threads exist at fork.
    let pid = check(unsafe { libc::fork() }).context("forking namespace init")?;
    if pid == 0 {
        drop(lease);
        let code = match init(guest, listener) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("locker-runtime: {e:#}");
                125
            }
        };
        // SAFETY: do not repeat parent cleanup or stdio flushing in the child.
        unsafe { libc::_exit(i32::from(code)) };
    }
    drop(listener);
    drop(guest);
    wait_child(pid, pid)
}

fn init(mut guest: Guest, listener: Option<std::os::unix::net::UnixListener>) -> Result<u8> {
    // SAFETY: process-local prctl flags and a read-only PID query.
    unsafe {
        check(libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0))?;
        ensure!(libc::getpid() == 1, "expected to be namespace PID 1");
    }
    root::install(&guest, listener.is_some())?;
    // The bundled files now live in the private overlay.
    let service = guest.member.is_some();
    let check = guest
        .member
        .take()
        .and_then(|m| m.project.services()[&m.name].healthcheck.clone());
    restrict().context("dropping namespace privileges")?;
    // PID 1 reaps orphans. A regular process at PID 2 preserves normal Linux
    // default signal semantics for the actual command.
    let command = &guest.command;
    let mut program = Command::new(&command[0]);
    program
        .args(&command[1..])
        .env_clear()
        .envs(&guest.env)
        .current_dir(&guest.cwd);
    if service {
        // The service runtime reserves stdout as a private status pipe. Both
        // guest output streams go to the log. No guest can spoof probe events.
        use std::os::fd::AsFd;
        program
            .stdout(io::stderr().as_fd().try_clone_to_owned()?)
            .stdin(std::process::Stdio::null());
    }
    match program.spawn() {
        Ok(process) => {
            let pid = process.id() as i32;
            if service {
                health::report(b'S')?;
            }
            if check.is_some() || listener.is_some() {
                health::supervise(pid, &guest, check, listener)
            } else {
                wait_for(pid)
            }
        }
        Err(e) => {
            eprintln!("locker: could not execute {:?}: {e}", command[0]);
            Ok(if e.kind() == io::ErrorKind::NotFound {
                127
            } else {
                126
            })
        }
    }
}

fn restrict() -> Result<()> {
    // Linux capability API v3 uses two 32-bit sets of effective/permitted/inheritable bits.
    #[repr(C)]
    struct Header {
        version: u32,
        pid: i32,
    }
    let header = Header {
        version: 0x2008_0522,
        pid: 0,
    };
    let empty = [0u32; 6];
    // SAFETY: process-local prctl operations. capset reads the v3 header
    // and both zeroed capability sets while their buffers are alive.
    unsafe {
        check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0))?;
        for cap in 0..64 {
            if let Err(err) = check(libc::prctl(libc::PR_CAPBSET_DROP, cap, 0, 0, 0)) {
                if err.raw_os_error() == Some(libc::EINVAL) {
                    break;
                }
                return Err(err.into());
            }
        }
        check(libc::syscall(libc::SYS_capset, &header as *const Header, empty.as_ptr()) as i32)?;
        // The supervisor may have inherited WSL environment variables. A
        // same-UID guest must not read those through /proc/1/environ or ptrace.
        check(libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0))?;
    }
    Ok(())
}

static CHILD: AtomicI32 = AtomicI32::new(0);

extern "C" fn forward(signal: i32) {
    let pid = CHILD.load(Ordering::Relaxed);
    if pid > 0 {
        // SAFETY: kill is async-signal-safe. Only address the current direct child.
        unsafe {
            libc::kill(pid, signal);
        }
    }
}

fn install_forwarders() -> Result<()> {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
        // SAFETY: forward has the C signal handler ABI. exec resets caught signals.
        let previous = unsafe { libc::signal(signal, forward as *const () as libc::sighandler_t) };
        if previous == libc::SIG_ERR {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(())
}

fn wait_for(pid: i32) -> Result<u8> {
    wait_child(pid, -1)
}

fn wait_child(pid: i32, selector: i32) -> Result<u8> {
    CHILD.store(pid, Ordering::Relaxed);
    loop {
        let mut status = 0;
        // SAFETY: status is writable and valid through this synchronous call.
        match check(unsafe { libc::waitpid(selector, &mut status, 0) }) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
            Ok(reaped) if reaped != pid => continue,
            _ => {}
        }
        CHILD.store(0, Ordering::Relaxed);
        if libc::WIFEXITED(status) {
            return Ok(libc::WEXITSTATUS(status) as u8);
        }
        if libc::WIFSIGNALED(status) {
            return Ok((128 + libc::WTERMSIG(status)) as u8);
        }
    }
}

//! One short-lived supervisor per running project. Unix control socket and
//! an exclusive lock are scoped to that project, without a global daemon.
mod batch;
mod bridge;
mod builder;
mod limits;
mod live;
use locker_runtime::link;
mod preview;
mod services;
use services::Supervisor;
mod direct;
mod inspect;
mod lease;
mod local;
mod network;
mod volume;

use anyhow::{Context, Result, bail, ensure};

use locker_core::{
    BUNDLE_LIMIT, Bundle, Project,
    changes::{Resolution, Snapshot},
    valid_name,
};
use locker_images::{Digest, cache_root, reference::Reference, store::Store};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    net::Shutdown,
    os::{
        fd::{AsFd, AsRawFd},
        unix::{
            fs::DirBuilderExt,
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn stop(_: i32) {
    STOP.store(true, Ordering::Relaxed);
}

fn state(name: &str) -> Result<PathBuf> {
    ensure!(valid_name(name), "invalid project name");
    Ok(cache_root()?
        .parent()
        .context("missing Locker directory")?
        .join("projects")
        .join(name))
}

struct Desired {
    project: Project,
    topology: bridge::Topology,
    backends: BTreeMap<String, std::sync::Arc<network::Backend>>,
    files: BTreeMap<String, String>,
    wire: Vec<u8>,
    images: BTreeMap<String, Digest>,
    _leases: Vec<File>,
    // Keep the previous generation alive until every replacement is healthy.
    layers: BTreeMap<String, std::sync::Arc<tempfile::TempDir>>,
}

impl Desired {
    fn load(wire: Vec<u8>, policy: &str) -> Result<Self> {
        ensure!(
            wire.len() as u64 <= BUNDLE_LIMIT,
            "project bundle too large"
        );
        let bundle: Bundle = serde_json::from_slice(&wire)?;
        bundle.validate()?;
        let project = bundle.project;
        project.validate_execution()?;
        if project.has_binds() {
            ensure!(
                bundle.bind_root.is_some() && bundle.bind_root == env::args().nth(3),
                "this supervisor has no mount for that Windows directory. Run down and up once to attach it"
            );
        }
        let images = resolve(&project, policy)?;
        // Hold old and new digests through restarts and failed updates, even
        // after a new build has moved the tag to a different snapshot.
        let store = Store::open(cache_root()?)?;
        let leases = images
            .values()
            .map(|id| store.lease(id))
            .collect::<Result<_>>()?;
        Ok(Self {
            project,
            topology: bridge::Topology::default(),
            backends: BTreeMap::new(),
            files: bundle.files,
            wire,
            images,
            _leases: leases,
            layers: BTreeMap::new(),
        })
    }

    fn snapshot(&self) -> Snapshot<'_> {
        Snapshot {
            project: &self.project,
            files: &self.files,
            images: self
                .images
                .iter()
                .map(|(n, id)| (n.clone(), Resolution::Known(id.to_string())))
                .collect(),
        }
    }
}

fn supervisor_reply(result: Result<()>, name: &str) -> Result<()> {
    if result
        .as_ref()
        .is_err_and(|e| e.to_string() == "unknown request")
    {
        bail!(
            "older supervisor for {name}. Run 'locker down -p {name}' once, then 'locker up' to enable workload previews"
        );
    }
    result
}

fn response(mut stream: UnixStream) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(300)))?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    ensure!(
        !reply.is_empty(),
        "supervisor disconnected. Check .supervisor.log or restart a pre-Phase 4 project"
    );
    if let Some(error) = reply.strip_prefix("ERROR ") {
        bail!("{}", error.trim())
    }
    print!("{reply}");
    Ok(())
}

fn up(policy: &str, batched: bool) -> Result<()> {
    limits::bootstrap().context("preparing Locker cgroup delegation")?;
    let (bytes, saved) = if batched {
        batch::read(policy)?
    } else {
        (
            locker_images::read_limited(io::stdin(), BUNDLE_LIMIT)?,
            Vec::new(),
        )
    };
    // Resolve on WSL's network before entering the isolated project or
    // contacting an existing supervisor, including on --pull always.
    let desired = Desired::load(bytes, policy)?;
    let dir = state(desired.project.name())?;
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&dir)?;
    env::set_current_dir(&dir)?;
    let open_lock = |name: &str| {
        File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(name)
    };
    let transaction = open_lock("apply.lock")?;
    transaction
        .try_lock()
        .context("another up is in progress")?;
    let lock = open_lock("lock")?;
    let control = Path::new("control");
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            let mut stream = UnixStream::connect(control).context("supervisor unavailable")?;
            stream.set_write_timeout(Some(Duration::from_secs(20)))?;
            // Reject older wire protocols explicitly.
            stream.write_all(b"up8\n")?;
            stream.write_all(&desired.wire)?;
            stream.shutdown(Shutdown::Write)?;
            supervisor_reply(response(stream), desired.project.name())?;
            if !saved.is_empty() {
                let _ = batch::remember(&saved);
            }
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    }
    if control.try_exists()? {
        fs::remove_file(control)?;
    }
    let listener = UnixListener::bind(control)?;
    listener.set_nonblocking(true)?;
    let (client, mut notify) = UnixStream::pair()?;
    let log = File::create(".supervisor.log")?;
    let null = File::open("/dev/null")?;
    // SAFETY: single threaded, before any network threads or async reactor.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(io::Error::last_os_error().into());
    }
    if pid != 0 {
        drop(notify);
        response(client)?;
        if !saved.is_empty() {
            let _ = batch::remember(&saved);
        }
        return Ok(());
    }
    drop(client);
    drop(transaction);
    let _lock = lock;
    let result = (|| -> Result<()> {
        detach(&null, &log)?;
        drop(saved);
        let mut supervisor = Supervisor::new()?;
        let report = supervisor.apply(desired)?;
        notify.write_all(report.as_bytes())?;
        notify.shutdown(Shutdown::Write)?;
        supervisor.monitor(listener)
    })();
    if let Err(e) = &result {
        let _ = writeln!(notify, "ERROR {e:#}");
    }
    let _ = fs::remove_file(control);
    result
}

pub fn run() -> Result<()> {
    let mut args = env::args().skip(1);
    let op = args.next().context("missing operation")?;
    if op == "local" {
        return local::run(args.collect());
    }
    if op == "lease-v1" || op == "native-v1" {
        return lease::run(op == "native-v1");
    }
    if op == "preview" {
        return preview::run();
    }
    if op == "preview-build" {
        let policy = args.next().context("missing build policy")?;
        println!(
            "{}",
            serde_json::to_string(&builder::build(&policy, true, &mut false)?)?
        );
        return Ok(());
    }
    if op == "build" {
        let policy = args.next().context("missing build policy")?;
        let budget = args
            .next()
            .map(|v| v.parse::<u32>())
            .transpose()?
            .unwrap_or(2048);
        let mut dirty = false;
        let result = builder::build(&policy, false, &mut dirty).map(|_| ());
        // A hit cannot add checkpoint data. Coalesce repeated inventory walks
        // but still enforce a changed budget or the periodic expiry sweep.
        let stamp = cache_root()?.join("last-sweep");
        if !dirty && result.is_ok() && live::recent(&stamp, budget) {
            return result;
        }
        use locker_images::gc::Cleanup;
        let sweep = Store::open(cache_root()?)?.collect(Cleanup::Automatic(budget));
        if sweep.as_ref().is_ok_and(|s| !s.deferred) {
            let _ = fs::write(stamp, budget.to_string());
        }
        match sweep {
            Ok(s) if s.removed > 0 => eprintln!(
                "  cleanup   {} entries, {:.1} MiB estimated",
                s.removed,
                s.reclaimed as f64 / 1048576.0
            ),
            Ok(_) => {}
            Err(e) => eprintln!("locker: automatic cache cleanup deferred: {e:#}"),
        }
        return result;
    }
    if op == "cache" {
        use locker_images::gc::Cleanup;
        let mode = match args.next().as_deref() {
            Some("report") => Cleanup::Report,
            Some(op @ ("preview" | "prune")) => Cleanup::Prune {
                keep_mb: args.next().context("missing budget")?.parse()?,
                dry_run: op == "preview",
            },
            _ => bail!("expected cache operation"),
        };
        Store::open(cache_root()?)?.collect(mode)?.print(mode);
        return Ok(());
    }
    if op == "batch-link" {
        let caller = std::process::id();
        up(&args.next().context("missing pull policy")?, true)?;
        if caller != std::process::id() {
            return Ok(());
        }
        // Only the Windows host requests this trailer. The ordinary up
        // protocol remains compatible with supervisors without the extension.
        let link = || -> io::Result<String> {
            let mut socket = UnixStream::connect("control")?;
            socket.set_read_timeout(Some(Duration::from_secs(2)))?;
            socket.write_all(b"link10")?;
            socket.shutdown(Shutdown::Write)?;
            let mut info = String::new();
            socket.take(256).read_to_string(&mut info)?;
            Ok(info)
        };
        match link() {
            Ok(info) if info.starts_with("LINK10 ") => print!("{info}"),
            _ => println!("LINK10 unavailable"),
        }
        return Ok(());
    }
    if op == "up" || op == "batch" {
        return up(&args.next().context("missing pull policy")?, op == "batch");
    }
    let name = args.next().context("missing project name")?;
    let dir = state(&name)?;
    if matches!(
        op.as_str(),
        "inspect" | "inspect-logs" | "start" | "stop" | "restart"
    ) {
        return inspect::run(&dir, &name, &op, args.next());
    }
    if op == "logs" {
        let service = args.next().context("missing service")?;
        ensure!(valid_name(&service), "invalid service name");
        let log = dir.join(format!("{service}.log"));
        // Per-instance tails also work when a deployment is in progress.
        // Ask the supervisor about membership only for a group name.
        if dir.join(format!("hosts-{service}-1")).exists()
            && let Ok(mut socket) =
                env::set_current_dir(&dir).and_then(|_| UnixStream::connect("control"))
        {
            socket.set_read_timeout(Some(Duration::from_secs(5)))?;
            socket.write_all(format!("members5\n{service}").as_bytes())?;
            socket.shutdown(Shutdown::Write)?;
            let mut reply = String::new();
            socket.take(8192).read_to_string(&mut reply)?;
            if let Some(list) = reply.strip_prefix("MEMBERS ") {
                for name in list.split_whitespace() {
                    ensure!(valid_name(name), "invalid replica");
                    println!("--- {name} ---");
                    print!("{}", tail(&dir.join(format!("{name}.log")))?);
                }
                return Ok(());
            }
        }
        print!("{}", tail(&log)?);
        return Ok(());
    }
    ensure!(
        matches!(op.as_str(), "down" | "ps" | "ports"),
        "unknown operation"
    );
    let mut socket = match env::set_current_dir(dir).and_then(|_| UnixStream::connect("control")) {
        Ok(s) => s,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            println!("{name} is stopped");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    socket.write_all(op.as_bytes())?;
    socket.shutdown(Shutdown::Write)?;
    response(socket)
}

fn tail(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let start = file.metadata()?.len().saturating_sub(65536);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![];
    file.take(65536).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn resolve(project: &Project, policy: &str) -> Result<BTreeMap<String, Digest>> {
    ensure!(
        matches!(policy, "missing" | "always" | "never"),
        "invalid pull policy"
    );
    let store = Store::open(cache_root()?)?;
    let mut images = BTreeMap::new();
    let mut resolved = BTreeMap::new();
    // A project build owns its tag regardless of service ordering. An
    // image-only consumer of that tag must not trigger a registry refresh.
    let local = project
        .workload()
        .services
        .values()
        .filter(|s| s.build.is_some())
        .map(|s| Reference::parse(&s.image).map(|r| r.name()))
        .collect::<Result<std::collections::BTreeSet<_>>>()?;
    for (name, service) in &project.workload().services {
        let image = Reference::parse(&service.image)?;
        let canonical = image.name();
        if !resolved.contains_key(&canonical) {
            let cached = store.cached(&image, false)?;
            if local.contains(&canonical) {
                ensure!(cached.is_some(), "missing local build for {canonical}");
            } else if policy == "always" || cached.is_none() {
                ensure!(policy != "never", "{canonical} not cached");
                ensure!(
                    Command::new(locker_images::sibling("locker-images")?)
                        .args(["pull", &canonical])
                        .stdout(
                            if matches!(
                                env::args().nth(1).as_deref(),
                                Some("lease-v1" | "native-v1")
                            ) {
                                // Stdout is the binary worker channel for a cluster lease.
                                Stdio::from(io::stderr().as_fd().try_clone_to_owned()?)
                            } else {
                                Stdio::inherit()
                            }
                        )
                        .stdin(Stdio::null())
                        .status()?
                        .success(),
                    "pull failed for {canonical}"
                );
            }
            let row = store
                .cached(&image, false)?
                .context("missing image after pull")?;
            resolved.insert(canonical.clone(), row.manifest);
        }
        images.insert(name.clone(), resolved[&canonical].clone());
    }
    Ok(images)
}

fn detach(null: &File, log: &File) -> Result<()> {
    // SAFETY: the source fds are open, and only the supervisor's three standard
    // streams and signal dispositions are changed. The handler sets one atomic.
    unsafe {
        if libc::setsid() < 0
            || libc::dup2(null.as_raw_fd(), 0) < 0
            || libc::dup2(log.as_raw_fd(), 1) < 0
            || libc::dup2(log.as_raw_fd(), 2) < 0
        {
            return Err(io::Error::last_os_error().into());
        }
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            if libc::signal(signal, stop as *const () as libc::sighandler_t) == libc::SIG_ERR {
                return Err(io::Error::last_os_error().into());
            }
        }
    }
    Ok(())
}

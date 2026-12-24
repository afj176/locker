use anyhow::{Context, Result, ensure};
use locker_core::Service;
use std::{
    fs::{self, File},
    io,
    os::fd::AsRawFd,
    os::unix::{fs::chown, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    thread,
    time::Duration,
};

const BASE: &str = "/sys/fs/cgroup/locker-wsl-v1";
const ACCOUNT: u32 = 1000;
static DELEGATION: OnceLock<PathBuf> = OnceLock::new();

/// Native sessions use only the caller's own delegated systemd scope.
/// Without a user manager we can run unlimited workloads, never silently
/// discard a requested CPU, memory or PID cap.
fn native() -> Result<()> {
    if std::env::var_os("LOCKER_SCOPE").is_none() {
        if std::env::var_os("XDG_RUNTIME_DIR")
            .is_some_and(|dir| Path::new(&dir).join("systemd/private").exists())
            && Path::new("/usr/bin/systemd-run").exists()
            && Path::new("/sys/fs/cgroup/cgroup.controllers").exists()
        {
            return Err(Command::new("/usr/bin/systemd-run")
                .args([
                    "--user",
                    "--scope",
                    "--quiet",
                    "--property=Delegate=yes",
                    "--",
                ])
                .arg(std::env::current_exe()?)
                .args(std::env::args_os().skip(1))
                .env("LOCKER_SCOPE", "1")
                .exec())
            .context("starting the Locker user scope");
        }
        return Ok(());
    }
    let membership = fs::read_to_string("/proc/self/cgroup")?;
    let path = membership
        .lines()
        .find_map(|l| l.strip_prefix("0::/"))
        .context("expected a unified cgroup hierarchy")?;
    ensure!(
        path.ends_with(".scope")
            && Path::new(path)
                .components()
                .all(|p| matches!(p, std::path::Component::Normal(_))),
        "invalid user scope"
    );
    let dir = Path::new("/sys/fs/cgroup").join(path);
    fs::create_dir(dir.join("supervisors"))?;
    fs::write(dir.join("supervisors/cgroup.procs"), "0")?;
    let available = fs::read_to_string(dir.join("cgroup.controllers"))?;
    let controllers = ["cpu", "memory", "pids"]
        .into_iter()
        .filter(|c| available.split_whitespace().any(|v| v == *c))
        .map(|c| format!("+{c}"))
        .collect::<Vec<_>>()
        .join(" ");
    if !controllers.is_empty() {
        fs::write(dir.join("cgroup.subtree_control"), controllers)?;
    }
    DELEGATION.set(dir).unwrap();
    Ok(())
}

pub fn wsl() -> bool {
    DELEGATION.get().is_some_and(|dir| dir == Path::new(BASE))
}

/// Attach a single Windows project tree in a private mount namespace. The
/// distro's global mounts and the automount/interop settings stay untouched.
fn attach_windows(path: &str) -> Result<()> {
    let bytes = path.as_bytes();
    ensure!(
        bytes.len() > 3
            && bytes[0].is_ascii_alphabetic()
            && &bytes[1..3] == b":\\"
            && !path[3..].contains([':', ',', ';', '/'])
            && !path.chars().any(char::is_control)
            && path[3..]
                .split('\\')
                .all(|part| !matches!(part, "" | "." | "..")),
        "expected a local Windows project directory"
    );
    // SAFETY: single-threaded WSL bootstrap, only the new namespace is changed.
    unsafe {
        if libc::unshare(libc::CLONE_NEWNS) != 0
            || libc::mount(
                std::ptr::null(),
                c"/".as_ptr(),
                std::ptr::null(),
                libc::MS_REC | libc::MS_PRIVATE,
                std::ptr::null(),
            ) != 0
        {
            return Err(io::Error::last_os_error().into());
        }
    }
    let dst = Path::new("/run/locker-host");
    fs::create_dir_all(dst)?;
    ensure!(dst.symlink_metadata()?.is_dir(), "unsafe mount location");
    let status = Command::new("/bin/mount")
        .args([
            "-t",
            "drvfs",
            path,
            "/run/locker-host",
            "-o",
            "uid=1000,gid=1000,nosuid,nodev",
        ])
        .stdin(std::process::Stdio::null())
        .status()?;
    ensure!(
        status.success(),
        "WSL could not mount the specified project directory"
    );
    Ok(())
}

/// Delegate a fixed subtree. Never write the shared WSL root's control files.
/// This runs before reading any arguments derived from the project or its images.
pub fn bootstrap() -> Result<()> {
    let base = Path::new(BASE);
    // SAFETY: ID queries and permanent group, GID and UID changes happen
    // in the initial single-threaded executable before any forks or threads.
    if unsafe { libc::getuid() } == 0 {
        if let Some(path) = std::env::args().nth(3) {
            attach_windows(&path)?;
        }
        let enabled = fs::read_to_string("/sys/fs/cgroup/cgroup.subtree_control")?;
        for controller in ["memory", "pids", "cpu"] {
            ensure!(
                enabled.split_whitespace().any(|s| s == controller),
                "WSL has not enabled the {controller} cgroup v2 controller"
            );
        }
        fs::create_dir_all(base.join("supervisors"))?;
        fs::write(base.join("cgroup.subtree_control"), "+memory +pids +cpu")?;
        fs::write(base.join("supervisors/cgroup.procs"), "0")?;
        // A delegate may move processes only among descendants of this subtree.
        chown(base, Some(ACCOUNT), Some(ACCOUNT))?;
        chown(base.join("cgroup.procs"), Some(ACCOUNT), Some(ACCOUNT))?;
        unsafe {
            if libc::setgroups(0, std::ptr::null()) != 0
                || libc::setresgid(ACCOUNT, ACCOUNT, ACCOUNT) != 0
                || libc::setresuid(ACCOUNT, ACCOUNT, ACCOUNT) != 0
            {
                return Err(io::Error::last_os_error().into());
            }
        }
        // A clean exec after setresuid restores normal ownership of the new
        // user's procfs mapping files. No root environment enters the launcher.
        return Err(Command::new(std::env::current_exe()?)
            .args(std::env::args_os().skip(1))
            .env_clear()
            .env("HOME", "/home/locker")
            .env("USER", "locker")
            .env("LOCKER_WSL", "1")
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .exec())
        .context("starting unprivileged supervisor");
    }
    if std::env::var_os("LOCKER_WSL").is_none() {
        return native();
    }
    DELEGATION.set(base.to_owned()).unwrap();
    ensure!(
        unsafe { libc::geteuid() } == ACCOUNT,
        "expected the locker account"
    );
    Ok(())
}

pub struct Group(Option<PathBuf>);

impl Group {
    pub fn new(project: &str, name: &str, svc: &Service) -> Result<Self> {
        // Neither validated name can contain a dot or slash.
        let Some(base) = DELEGATION.get() else {
            ensure!(
                svc.memory_mb.is_none() && svc.cpus.is_none() && svc.pids.is_none(),
                "resource limits require a delegated cgroup v2 user scope. Start Locker from a systemd user session"
            );
            return Ok(Self(None));
        };
        let dir = base.join(format!("{project}.{name}"));
        if dir.exists() {
            fs::remove_dir(&dir).context("cannot reuse a populated service cgroup")?;
        }
        fs::create_dir(&dir)?;
        let group = Self(Some(dir));
        if let Some(memory) = svc.memory_mb {
            group.set("memory.max", u64::from(memory) * 1024 * 1024)?;
            group.set("memory.swap.max", 0)?;
            group.set("memory.oom.group", 1)?;
        }
        if let Some(cpus) = svc.cpus {
            group.set(
                "cpu.max",
                format!("{} 100000", (cpus * 100000.).round() as u64),
            )?;
        }
        if let Some(pids) = svc.pids {
            group.set("pids.max", pids)?;
        }
        Ok(group)
    }
    fn set(&self, key: &str, value: impl ToString) -> Result<()> {
        fs::write(
            self.0.as_ref().context("no cgroup")?.join(key),
            value.to_string(),
        )
        .with_context(|| format!("applying {key}"))
    }
    pub fn attach(&self, cmd: &mut Command) -> Result<()> {
        let file = self
            .0
            .as_ref()
            .map(|dir| File::options().write(true).open(dir.join("cgroup.procs")))
            .transpose()?;
        let supervisor = std::process::id();
        // SAFETY: single-threaded Linux launcher. Arm parent-death cleanup
        // before exec, then move the child itself (PID "0") into the cgroup.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() as u32 != supervisor {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
                if let Some(file) = &file
                    && libc::write(file.as_raw_fd(), b"0".as_ptr().cast(), 1) != 1
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(())
    }
    pub fn read(&self, key: &str) -> String {
        let Some(dir) = &self.0 else {
            return "-".into();
        };
        fs::read_to_string(dir.join(key))
            .map(|s| s.trim().to_owned())
            .unwrap_or_else(|_| "?".into())
    }
    pub fn kill(&self) -> Result<()> {
        self.set("cgroup.kill", 1)
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let Some(dir) = &self.0 else { return };
        for _ in 0..20 {
            if fs::remove_dir(dir).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        eprintln!("cgroup still busy: {}", dir.display());
    }
}

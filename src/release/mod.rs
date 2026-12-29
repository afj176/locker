//! Per-user package lifecycle. No project data is owned by the updater.
//! A copy that a system package installed leaves all of it to the package manager.
//! Every other copy installs from the signed Desktop package of a release: the
//! command and runtime alone, or with the app when the receipt says `desktop`.
mod cleanup;
mod feed;
mod package;
mod remove;
#[cfg(target_os = "linux")]
pub use package::kind as packaged;

use anyhow::{Context, Result, ensure};
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File},
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DAY: u64 = 86400;
/// Asks a Desktop package to install the command and runtime without the app.
const COMMAND_ONLY: &str = "LOCKER_CLI_ONLY";

// Only the native operator chooses the feed. The renderer never supplies a URL.
pub fn node_package(arch: Option<String>, version: Option<String>) -> Result<u8> {
    let source =
        feed::normalize(&env::var("LOCKER_NODE_FEED").unwrap_or_else(|_| feed::STABLE.into()))?;
    if let (Some(arch), Some(version)) = (arch, version) {
        let bytes = feed::node(&source, &version, &arch)?;
        let mut out = std::io::stdout().lock();
        writeln!(out, "{}", feed::sha256(&bytes))?;
        out.write_all(&bytes)?;
    } else {
        println!("{}", feed::latest(&source)?.version);
    }
    Ok(0)
}

#[derive(Args)]
pub struct Install {
    /// Also install the Locker Desktop app from the same signed package
    #[arg(long, conflicts_with_all=["file","demo"])]
    desktop: bool,
    /// HTTPS release root or a local signed channel
    #[arg(long,default_value=feed::STABLE)]
    from: String,
    /// Install without running a project
    #[arg(long,conflicts_with_all=["demo","file"])]
    install_only: bool,
    /// Serve the included welcome project on localhost port 8090
    #[arg(long, conflicts_with = "file")]
    demo: bool,
    /// Leave the Windows user PATH unchanged
    #[arg(long)]
    no_path: bool,
    /// Disable automatic updates on this installation
    #[arg(long)]
    manual: bool,
    /// Defaults to locker.toml in the current directory
    file: Option<PathBuf>,
}

#[derive(ValueEnum, Clone, Copy)]
enum Mode {
    On,
    Off,
}

#[derive(Args)]
pub struct Update {
    /// Reclaim old application versions that are no longer in use
    #[arg(long, conflicts_with_all=["auto","check","from","status"])]
    cleanup: bool,
    /// Print a machine-readable installation receipt
    #[arg(long, requires = "status")]
    json: bool,
    /// Verify release metadata without installing it
    #[arg(long,conflicts_with_all=["auto","status"])]
    check: bool,
    /// Choose an alternate signed channel
    #[arg(long,conflicts_with_all=["auto","status"])]
    from: Option<String>,
    /// Enable or disable daily background updates
    #[arg(long, value_enum, conflicts_with = "status")]
    auto: Option<Mode>,
    /// Show the installed version, channel and last background result
    #[arg(long)]
    status: bool,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    /// The app is installed too. Without it, updates install the command alone.
    #[serde(default)]
    desktop: bool,
    version: String,
    source: String,
    automatic: bool,
    next: u64,
    result: String,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

struct Layout {
    base: PathBuf,
    cli: PathBuf,
}

impl Layout {
    fn desktop(&self) -> PathBuf {
        #[cfg(windows)]
        return self.base.join("bin/locker-desktop.exe");
        #[cfg(target_os = "linux")]
        return self.cli.with_file_name("locker-desktop");
        #[cfg(target_os = "macos")]
        return PathBuf::from(env::var_os("HOME").unwrap())
            .join("Applications/Locker Desktop.app/Contents/MacOS/locker-desktop");
    }
    fn load() -> Result<Self> {
        #[cfg(windows)]
        let layout = {
            let base = PathBuf::from(env::var_os("LOCALAPPDATA").context("missing LOCALAPPDATA")?)
                .join("Locker/package");
            Self {
                cli: base.join("bin/locker.exe"),
                base,
            }
        };
        #[cfg(unix)]
        let layout = {
            let home = PathBuf::from(env::var_os("HOME").context("missing HOME")?);
            Self {
                cli: home.join(".local/bin/locker"),
                base: home.join(".local/share/locker"),
            }
        };
        ensure!(
            layout.base.is_absolute(),
            "expected absolute user directory"
        );
        Ok(layout)
    }
    fn managed(&self) -> Result<()> {
        let exe = env::current_exe()?.canonicalize()?;
        ensure!(
            self.cli
                .canonicalize()
                .context("run the installed Locker CLI")?
                == exe,
            "run the installed Locker CLI"
        );
        #[cfg(unix)]
        {
            let dir = exe.parent().context("missing installed directory")?;
            let releases = self.base.join("releases");
            ensure!(
                self.cli.is_symlink()
                    && !releases.is_symlink()
                    && dir.parent() == Some(releases.canonicalize()?.as_path())
                    && dir.join(".locker-release").is_file(),
                "not a managed Locker release"
            );
        }
        #[cfg(windows)]
        ensure!(
            !self.cli.is_symlink()
                && !self.base.join("bin").is_symlink()
                && fs::read_to_string(self.base.join("installed.sha256"))?
                    .trim()
                    .eq_ignore_ascii_case(&feed::sha256(&fs::read(&exe)?)),
            "installed CLI has changed"
        );
        Ok(())
    }
    fn lock(&self) -> Result<File> {
        fs::create_dir_all(&self.base)?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.base.join("maintenance.lock"))?;
        lock.try_lock()
            .context("another installation or update is running")?;
        Ok(lock)
    }
    fn read(&self) -> Result<Option<Receipt>> {
        let path = self.base.join("distribution.json");
        if !path.try_exists()? {
            return Ok(None);
        }
        Ok(Some(serde_json::from_slice(&fs::read(path)?)?))
    }
    fn save(&self, name: &str, bytes: &[u8]) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(&self.base)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        file.persist(self.base.join(name))?;
        Ok(())
    }
    fn record(&self, receipt: &Receipt) -> Result<()> {
        self.save("distribution.json", &serde_json::to_vec_pretty(receipt)?)
    }
    fn floor(&self) -> Result<[u32; 3]> {
        let path = self.base.join("release-floor");
        let mut value = feed::version(VERSION)?;
        if path.try_exists()? {
            value = value.max(feed::version(fs::read_to_string(path)?.trim())?);
        }
        if let Some(saved) = self.read()? {
            value = value.max(feed::version(&saved.version)?);
        }
        Ok(value)
    }
    /// Run the verified package of `release`, with the app or for the command alone.
    fn apply(
        &self,
        source: &str,
        release: &feed::Release,
        no_path: bool,
        desktop: bool,
    ) -> Result<()> {
        let data = release.download(source)?;
        let temp = tempfile::Builder::new()
            .prefix(".locker-update-")
            .tempdir_in(&self.base)?;
        let file = temp.path().join(feed::artifact());
        File::create_new(&file)?.write_all(&data)?;
        #[cfg(windows)]
        let mut cmd = Command::new(&file);
        #[cfg(unix)]
        let mut cmd = {
            let mut cmd = Command::new("/bin/sh");
            cmd.arg(&file);
            cmd
        };
        if cfg!(windows) && no_path {
            cmd.arg("--no-path");
        }
        // The package holds the app either way. Say which installation this is,
        // whatever the caller's own environment holds.
        if desktop {
            cmd.env_remove(COMMAND_ONLY);
        } else {
            cmd.env(COMMAND_ONLY, "1");
        }
        let status = cmd
            .arg("--install-only")
            .env("LOCKER_VERIFIED_INSTALL", "1")
            .env("LOCKER_EXPECTED_VERSION", &release.version)
            .stdin(Stdio::null())
            .status()?;
        ensure!(
            status.success(),
            "installer failed for Locker {}",
            release.version
        );
        let check = Command::new(&self.cli).arg("--version").output()?;
        ensure!(
            check.status.success()
                && String::from_utf8_lossy(&check.stdout).trim()
                    == format!("locker {}", release.version),
            "unexpected installed CLI version"
        );
        if desktop {
            ensure!(
                self.desktop().is_file(),
                "Desktop installation is incomplete"
            );
        }
        self.save("release-floor", release.version.as_bytes())?;
        Ok(())
    }
}

fn current(source: &str, floor: [u32; 3]) -> Result<feed::Release> {
    let release = feed::latest(source)?;
    ensure!(
        feed::version(&release.version)? >= floor,
        "refusing rollback to Locker {}",
        release.version
    );
    Ok(release)
}

/// A system package's copy changes nothing about itself: not its own files,
/// and not a second copy in the user's account that would update itself.
fn left_to_package(asked: package::Asked) -> Result<()> {
    match package::kind() {
        Some(kind) => Err(package::refusal(&kind, asked)),
        None => Ok(()),
    }
}

pub fn install(args: Install) -> Result<u8> {
    left_to_package(package::Asked::Install)?;
    let paths = Layout::load()?;
    let source = feed::normalize(&args.from)?;
    let project = args.file.unwrap_or_else(|| PathBuf::from("locker.toml"));
    ensure!(
        args.install_only || args.desktop || args.demo || project.is_file(),
        "no project file. Use --demo or --install-only"
    );
    let lock = paths.lock()?;
    let desktop = args.desktop || paths.read()?.is_some_and(|r| r.desktop);
    let release = current(&source, paths.floor()?)?;
    println!(
        "Verified Locker {} for {}",
        release.version,
        std::env::consts::ARCH
    );
    paths.apply(&source, &release, args.no_path, desktop)?;
    paths.record(&Receipt {
        desktop,
        version: release.version,
        source,
        automatic: !args.manual,
        next: now() + DAY,
        result: "installed".into(),
    })?;
    let _ = cleanup::collect(&paths);
    drop(lock);
    if args.install_only {
        return Ok(0);
    }
    if args.desktop {
        Command::new(paths.desktop()).spawn()?;
        return Ok(0);
    }
    let file = if args.demo {
        let dir = paths.base.join("welcome");
        fs::create_dir_all(&dir)?;
        let path = dir.join("locker.toml");
        let demo = include_bytes!("../../examples/welcome/locker.toml");
        if !path.try_exists()? {
            File::create_new(&path)?.write_all(demo)?;
        }
        ensure!(
            fs::read(&path)? == demo,
            "welcome file has local edits. Refusing to execute it automatically"
        );
        path
    } else {
        project
    };
    let status = Command::new(&paths.cli)
        .args(["up", "-f"])
        .arg(file)
        .status()?;
    if args.demo && status.success() {
        println!("Open http://127.0.0.1:8090/  |  Stop with locker down -p welcome");
    }
    Ok(status.code().and_then(|n| n.try_into().ok()).unwrap_or(125))
}

/// Whether an installation has the app once an installer has run.
///
/// `placed`: the installer says it installed the app, so the app must be there.
/// An installer of the command alone says nothing. Then an app that this
/// installation recorded `before` stays part of it while it is `present`, and
/// one that has since been removed no longer is.
fn has_app(placed: bool, present: bool, before: bool) -> Result<bool> {
    ensure!(!placed || present, "Desktop installation is incomplete");
    Ok(placed || (before && present))
}

// Direct offline installers also participate in the stable channel.
pub fn register() -> Result<u8> {
    left_to_package(package::Asked::Install)?;
    let paths = Layout::load()?;
    let _lock = paths.lock()?;
    paths.managed()?;
    ensure!(
        feed::version(VERSION)? >= paths.floor()?,
        "older release than this installation"
    );
    let old = paths.read()?;
    let desktop = has_app(
        env::var_os("LOCKER_DESKTOP_INSTALL").is_some(),
        paths.desktop().is_file(),
        old.as_ref().is_some_and(|r| r.desktop),
    )?;
    paths.save("release-floor", VERSION.as_bytes())?;
    paths.record(&Receipt {
        desktop,
        version: VERSION.into(),
        automatic: old.as_ref().is_none_or(|v| v.automatic),
        source: old.map_or_else(|| feed::STABLE.into(), |v| v.source),
        next: now() + DAY,
        result: "direct installation".into(),
    })?;
    let _ = cleanup::collect(&paths);
    Ok(0)
}

fn refresh(paths: &Layout, receipt: &mut Receipt, source: &str, check: bool) -> Result<()> {
    let release = current(source, paths.floor()?)?;
    let newer = feed::version(&release.version)? > feed::version(&receipt.version)?;
    if check {
        if newer {
            println!(
                "Locker {} available (installed {})",
                release.version, receipt.version
            );
        } else {
            println!("Locker {} is current", receipt.version);
        }
        return Ok(());
    }
    receipt.result = if newer {
        paths.apply(source, &release, true, receipt.desktop)?;
        receipt.version = release.version;
        format!("updated to Locker {}", receipt.version)
    } else {
        format!("Locker {} is current", receipt.version)
    };
    receipt.source = source.into();
    receipt.next = now() + DAY;
    paths.record(receipt)?;
    let _ = cleanup::collect(paths);
    println!("{}", receipt.result);
    Ok(())
}

pub fn update(args: Update) -> Result<u8> {
    if let Some(kind) = package::kind() {
        // Status is the one question a package's copy answers.
        if args.status {
            return package::status(&kind, VERSION, args.json);
        }
        return Err(package::refusal(&kind, package::Asked::Update));
    }
    let paths = Layout::load()?;
    let _lock = paths.lock()?;
    paths.managed()?;
    if args.cleanup {
        println!(
            "Removed {} unused program versions",
            cleanup::collect(&paths)?
        );
        return Ok(0);
    }
    let mut receipt = paths
        .read()?
        .context("missing installation receipt. Run locker install again")?;
    if let Some(mode) = args.auto {
        receipt.automatic = matches!(mode, Mode::On);
        receipt.next = 0;
        paths.record(&receipt)?;
    }
    if args.status || args.auto.is_some() {
        // Desktop requests JSON on startup, after the previous window closed.
        if args.json && receipt.desktop {
            let _ = cleanup::collect(&paths);
        }
        if args.json {
            println!("{}", serde_json::to_string(&receipt)?);
            return Ok(0);
        }
        println!(
            "Locker {}\n  source    {}\n  automatic {}\n  last      {}",
            receipt.version,
            receipt.source,
            if receipt.automatic { "on" } else { "off" },
            receipt.result
        );
        return Ok(0);
    }
    let source = feed::normalize(args.from.as_deref().unwrap_or(&receipt.source))?;
    refresh(&paths, &mut receipt, &source, args.check)?;
    Ok(0)
}

pub fn schedule() {
    if env::var_os("LOCKER_NO_UPDATE").is_some() || package::kind().is_some() {
        return;
    }
    let Ok(paths) = Layout::load() else { return };
    let Ok(Some(receipt)) = paths.read() else {
        return;
    };
    if !receipt.automatic || now() < receipt.next || paths.managed().is_err() {
        return;
    }
    let mut task = Command::new(&paths.cli);
    task.arg("__locker_update")
        .current_dir(&paths.base)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        task.creation_flags(0x08000000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        task.process_group(0);
    }
    // The initiating CLI is short-lived. The OS reaps the detached checker.
    let _ = task.spawn();
}

pub fn background() -> Result<u8> {
    if package::kind().is_some() {
        return Ok(0);
    }
    let paths = Layout::load()?;
    let _lock = paths.lock()?;
    paths.managed()?;
    let Some(mut receipt) = paths.read()? else {
        return Ok(0);
    };
    if !receipt.automatic || now() < receipt.next {
        return Ok(0);
    }
    let source = receipt.source.clone();
    receipt.next = now() + 3600;
    receipt.result = "checking".into();
    paths.record(&receipt)?;
    if let Err(e) = refresh(&paths, &mut receipt, &source, false) {
        receipt.result = format!("update failed: {e}");
        paths.record(&receipt)?;
        return Err(e);
    }
    Ok(0)
}

pub fn uninstall() -> Result<u8> {
    left_to_package(package::Asked::Uninstall)?;
    let paths = Layout::load()?;
    let _lock = paths.lock()?;
    paths.managed()?;
    if paths.read()?.is_some_and(|r| r.desktop) {
        remove::desktop(&paths)?;
    }
    remove::installed(&paths)?;
    let receipt = paths.base.join("distribution.json");
    if receipt.try_exists()? {
        fs::remove_file(receipt)?;
    }
    let demo = paths.base.join("welcome/locker.toml");
    if !paths.base.join("welcome").is_symlink()
        && !demo.is_symlink()
        && fs::read(&demo)
            .is_ok_and(|data| data == include_bytes!("../../examples/welcome/locker.toml"))
    {
        fs::remove_file(&demo)?;
        let _ = fs::remove_dir(paths.base.join("welcome"));
    }
    println!(
        "Removed the CLI and automatic updates. Running projects, images and volumes are preserved. Reinstall to manage them."
    );
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::has_app;

    #[test]
    fn an_installer_of_the_app_must_leave_the_app() {
        assert!(has_app(true, true, false).unwrap());
        assert!(has_app(true, true, true).unwrap());
        for before in [false, true] {
            let error = has_app(true, false, before).unwrap_err();
            assert_eq!(error.to_string(), "Desktop installation is incomplete");
        }
    }

    #[test]
    fn an_installer_of_the_command_keeps_an_app_that_is_there() {
        assert!(has_app(false, true, true).unwrap());
    }

    // Someone moved Locker Desktop to the Trash and ran the install command.
    #[test]
    fn an_installer_of_the_command_drops_an_app_that_is_gone() {
        assert!(!has_app(false, false, true).unwrap());
    }

    #[test]
    fn an_installer_of_the_command_adds_no_app() {
        assert!(!has_app(false, false, false).unwrap());
        // A file where the app would be belongs to someone else.
        assert!(!has_app(false, true, false).unwrap());
    }
}

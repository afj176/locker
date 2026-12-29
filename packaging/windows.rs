//! Standalone per-user installer. Compiled only by scripts/package.ps1.
use std::{
    env,
    ffi::OsStr,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

const VERSION: &str = env!("LOCKER_VERSION");
const DISTRO: &str = env!("LOCKER_WSL_DISTRO");
const CLI: &[u8] = include_bytes!(env!("LOCKER_CLI"));
const GUEST: &[u8] = include_bytes!(env!("LOCKER_GUEST"));
const DEMO: &str = include_str!("../examples/welcome/locker.toml");
// Setup can install the programs without the runtime: on a PC where WSL2 is
// not ready, and whenever a store starts it. It leaves this note and a copy
// of itself, and `--finish` sets up the runtime later.
const PENDING: &str = "runtime-pending";
const FINISHER: &str = "finish-setup.exe";
#[cfg(desktop)]
#[path = "desktop/windows.rs"]
// A test build writes no Installed-apps entry.
#[cfg_attr(test_wsl, allow(dead_code))]
mod desktop;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
    fn FreeConsole() -> i32;
    fn GetStdHandle(which: u32) -> isize;
    fn SetStdHandle(which: u32, handle: isize) -> i32;
    fn GetConsoleMode(handle: isize, mode: *mut u32) -> i32;
}

// A store starts setup with no console and nobody watching. Before Windows 11
// 24H2, Windows opens a console window for it anyway. Close that window at
// once. Then forget the handles that pointed at it, so that nothing setup
// prints or starts later can reach whatever reuses their numbers.
fn leave_own_console() {
    let mut ids = [0u32; 2];
    if unsafe { GetConsoleProcessList(ids.as_mut_ptr(), 2) } != 1 {
        return;
    }
    // Input, output and error. One that a launcher redirected stays as it is.
    let console: Vec<u32> = [-10i32, -11, -12]
        .into_iter()
        .map(|which| which as u32)
        .filter(|&which| {
            let mut mode = 0;
            unsafe { GetConsoleMode(GetStdHandle(which), &mut mode) != 0 }
        })
        .collect();
    unsafe { FreeConsole() };
    for which in console {
        unsafe { SetStdHandle(which, 0) };
    }
}

// A double-clicked Desktop installer reports to its setup window.
// Every other run prints, as the CLI installer always has.
#[cfg(desktop)]
static WINDOW: std::sync::OnceLock<desktop::window::Progress> = std::sync::OnceLock::new();

// The install command on locker.wiki asks for the command alone, and so does
// an update of an installation without the app. Setup then leaves out the app,
// its shortcut and its Installed-apps entry. An installation that has the app
// keeps it, at this release.
#[cfg(desktop)]
fn command_only() -> bool {
    env::var_os("LOCKER_CLI_ONLY").is_some_and(|value| value == "1")
}

fn windowed() -> bool {
    #[cfg(desktop)]
    return WINDOW.get().is_some();
    #[cfg(not(desktop))]
    false
}

fn step(_index: usize) {
    #[cfg(desktop)]
    if let Some(window) = WINDOW.get() {
        window.step(_index);
    }
}

fn note(text: &str) {
    #[cfg(desktop)]
    if let Some(window) = WINDOW.get() {
        return window.note(text);
    }
    println!("{text}");
}

// Explorer, the Store and other launchers can start setup with no console.
// Each helper would then open a console window of its own.
fn quiet(cmd: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    static HEADLESS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let mut ids = [0u32; 1];
    if *HEADLESS.get_or_init(|| unsafe { GetConsoleProcessList(ids.as_mut_ptr(), 1) } == 0) {
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

fn system(exe: &str) -> Command {
    let mut cmd = Command::new(
        PathBuf::from(env::var_os("SystemRoot").expect("Windows directory"))
            .join("System32")
            .join(exe),
    );
    quiet(&mut cmd);
    cmd
}

// wsl.exe writes UTF-16 and Windows PowerShell the console code page.
fn readable(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count() * 4 > bytes.len() {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn powershell(script: &str) -> Command {
    let mut cmd = system(r"WindowsPowerShell\v1.0\powershell.exe");
    // Let Windows PowerShell discover its own modules when invoked from pwsh.
    cmd.env_remove("PSModulePath");
    cmd.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        script,
    ]);
    cmd
}

fn check(cmd: &mut Command, message: &str) -> io::Result<()> {
    quiet(cmd);
    if !windowed() {
        if !cmd.status()?.success() {
            return Err(io::Error::other(message));
        }
        return Ok(());
    }
    // Show each line a helper prints. Keep the reason it gives for a failure.
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut errors = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = io::Read::read_to_end(&mut errors, &mut text);
        text
    });
    for line in io::BufRead::split(io::BufReader::new(child.stdout.take().unwrap()), b'\n') {
        let line = readable(&line?);
        let line = line.trim_matches(|c: char| c.is_whitespace() || c == '\0');
        if !line.is_empty() {
            note(&line.chars().take(120).collect::<String>());
        }
    }
    let failed = !child.wait()?.success();
    let errors = readable(&reader.join().unwrap_or_default());
    if failed {
        let reason: String = errors
            .lines()
            .map(|line| line.trim_matches(|c: char| c.is_whitespace() || c == '\0'))
            .find(|line| !line.is_empty())
            .unwrap_or_default()
            .chars()
            .take(300)
            .collect();
        return Err(io::Error::other(if reason.is_empty() {
            message.to_owned()
        } else {
            format!("{message}\n\n{reason}")
        }));
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Wsl {
    Ready,
    /// Off, and this run may not ask for approval to turn it on.
    Missing,
    /// Turned on, but Windows has to restart first.
    Restart,
}

fn wsl_ready() -> bool {
    // A test build takes the state of WSL2 from its caller. A release build cannot.
    #[cfg(test_wsl)]
    if let Some(state) = env::var_os("LOCKER_TEST_WSL") {
        return state == "ready";
    }
    system("wsl.exe")
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success())
}

fn ensure_wsl(ask: bool) -> io::Result<Wsl> {
    if wsl_ready() {
        return Ok(Wsl::Ready);
    }
    if !ask {
        return Ok(Wsl::Missing);
    }
    note("Enabling WSL2. Windows may ask for administrator approval and a restart.");
    // Only the Windows feature installer elevates. Never elevate this program or a workload.
    #[cfg(not(test_wsl))]
    check(
        &mut powershell(
            r#"
        $ErrorActionPreference = 'Stop'
        $proc = Start-Process "$env:SystemRoot\System32\wsl.exe" -ArgumentList '--install','--no-distribution' -Verb RunAs -WindowStyle Hidden -Wait -PassThru
        exit $proc.ExitCode
    "#,
        ),
        "WSL setup did not finish. Check virtualization, restart Windows if requested and run the same command again.",
    )?;
    Ok(if wsl_ready() { Wsl::Ready } else { Wsl::Restart })
}

// What the runtime is waiting for: `wsl` to be turned on, a `restart` of
// Windows, or only the `runtime` itself. Locker Desktop and the command read it.
fn mark(base: &Path, waiting: &str) -> io::Result<()> {
    fs::write(base.join(PENDING), waiting)
}

fn waiting(wsl: Wsl) -> &'static str {
    match wsl {
        Wsl::Ready => "runtime",
        Wsl::Missing => "wsl",
        Wsl::Restart => "restart",
    }
}

// Keep this installer so the runtime it carries can be set up later.
fn keep_setup(base: &Path) -> io::Result<()> {
    fs::create_dir_all(base)?;
    let (setup, kept) = (env::current_exe()?, base.join(FINISHER));
    if kept.canonicalize().is_ok_and(|kept| setup.canonicalize().is_ok_and(|setup| setup == kept)) {
        return Ok(());
    }
    let temp = base.join(format!("finish-setup-{}.new", std::process::id()));
    let saved = fs::copy(setup, &temp).and_then(|_| fs::rename(&temp, kept));
    if saved.is_err() {
        let _ = fs::remove_file(temp);
    }
    saved
}

// Never remove a version while one of its worker processes is alive.
fn retire() {
    let _ = system("wsl.exe")
        .args([
            "-d",
            DISTRO,
            "-u",
            "root",
            "--cd",
            "/",
            "--exec",
            "/bin/sh",
            "-ec",
            include_str!("retire-guest.sh"),
            "locker",
            VERSION,
        ])
        .stdin(Stdio::null())
        .status();
}

/// Set up the runtime for programs an earlier run installed without it.
fn finish(base: &Path, cli: &Path) -> io::Result<ExitCode> {
    if !base.join(PENDING).is_file() {
        note("Locker's runtime is already set up.");
        return Ok(ExitCode::SUCCESS);
    }
    if !cli.is_file() || fs::read(cli)? != CLI {
        return Err(io::Error::other(
            "This setup file belongs to a different Locker release. Run the current installer.",
        ));
    }
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(base.join("finish-setup.lock"))?;
    lock.try_lock()
        .map_err(|_| io::Error::other("Locker is already finishing setup"))?;
    let wsl = ensure_wsl(true)?;
    mark(base, waiting(wsl))?;
    if wsl != Wsl::Ready {
        note("Restart Windows to finish turning on WSL2. Locker sets up the rest the next time you use it.");
        return Ok(ExitCode::SUCCESS);
    }
    guest(base)?;
    // The installed command refuses to start a runtime while the note exists.
    fs::remove_file(base.join(PENDING))?;
    if let Err(e) = install_cli(base, cli, true) {
        mark(base, waiting(wsl))?;
        return Err(e);
    }
    retire();
    note("Locker's runtime is ready.");
    Ok(ExitCode::SUCCESS)
}

fn guest(base: &Path) -> io::Result<()> {
    // A test build never starts WSL, so the Locker on the test PC is left alone.
    if cfg!(test_wsl) {
        return Err(io::Error::other("A test build sets up no runtime."));
    }
    let home = base.join("guest");
    if !home.join("ext4.vhdx").is_file() {
        if home.try_exists()? && fs::read_dir(&home)?.next().is_some() {
            return Err(io::Error::other(
                "Refusing to reuse a nonempty guest folder.",
            ));
        }
        note("Unpacking Locker's private WSL2 guest...");
        fs::create_dir_all(&home)?;
        let archive = base.join(format!("guest-{}.tgz", std::process::id()));
        fs::File::create_new(&archive)?.write_all(GUEST)?;
        let result = check(
            system("wsl.exe")
                .args(["--import", DISTRO])
                .arg(&home)
                .arg(&archive)
                .args(["--version", "2"]),
            "WSL2 import failed. Check virtualization and reboot if WSL was just installed. Existing distributions are never replaced.",
        );
        fs::remove_file(archive)?;
        result?;
    }
    // A name match alone must never cause a launch in another distribution.
    check(powershell(r#"
        $ErrorActionPreference = 'Stop'
        $entries = Get-ChildItem HKCU:\Software\Microsoft\Windows\CurrentVersion\Lxss | Get-ItemProperty
        $guest = @($entries | Where-Object DistributionName -eq $env:LOCKER_NAME)
        if ($guest.Count -ne 1 -or ($guest[0].BasePath -replace '^\\\\\?\\','') -ne $env:LOCKER_ROOT) { exit 1 }
    "#).env("LOCKER_NAME", DISTRO).env("LOCKER_ROOT", &home), "The WSL registration does not belong to this installation.")?;
    let id = system("wsl.exe")
        .args([
            "-d",
            DISTRO,
            "-u",
            "locker",
            "--cd",
            "/",
            "--exec",
            "/bin/cat",
            "/etc/locker-release",
        ])
        .output()?;
    let previous = String::from_utf8_lossy(&id.stdout);
    if !id.status.success()
        || previous.trim().len() != 64
        || !previous.trim().bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(io::Error::other(
            "Missing Locker guest identity. Refusing to alter this guest.",
        ));
    }
    // Never replace the VHD, mount a host drive, or stop a running supervisor.
    // The new CLI names its own root-owned runtime directory explicitly.
    let mut child=system("wsl.exe")
        .args(["-d",DISTRO,"-u","root","--cd","/","--exec","/bin/sh","-ec",r#"
        set -eu
        cd /opt/locker
        mkdir -p releases
        cd releases
        next=$(mktemp -d .next.XXXXXXXX)
        trap 'rm -rf -- "$next"' EXIT
        tar -xzf - -C "$next" ./usr/local/bin/locker-runtime-v1 ./usr/local/bin/locker-images ./usr/local/bin/locker-project ./etc/locker-release
        test "$(cat "$next/etc/locker-release")" = "$2"
        if [ -e "$1" ]; then
            test "$(cat "$1/.release")" = "$2"
        else
            echo "$2" > "$next/usr/local/bin/.release"
            mv "$next/usr/local/bin" "$1"
        fi
        "#,"locker",VERSION,env!("LOCKER_RELEASE")]).stdin(Stdio::piped()).spawn()?;
    let write = child.stdin.take().unwrap().write_all(GUEST);
    if !child.wait()?.success() {
        return Err(io::Error::other(
            "Could not stage the guest release. The old runtime remains installed.",
        ));
    }
    write
}

// `verify` runs a workload in the runtime, so it waits until there is one.
fn install_cli(base: &Path, cli: &Path, verify: bool) -> io::Result<()> {
    let checksum = base.join("installed.sha256");
    let bin = cli.parent().unwrap();
    fs::create_dir_all(bin)?;
    if cli.try_exists()? {
        if fs::read(cli)? == CLI && checksum.is_file() {
            if !verify {
                return Ok(());
            }
            return check(
                Command::new(cli).args(["run", "--builtin", "true"]),
                "Locker isolation check failed",
            );
        }
        check(powershell(r#"
            $ErrorActionPreference = 'Stop'
            $expected = '2CFA0F8AAF0DBE04A4720C0EA47BF6BD42A1773EE3606912391E06825FFA680E'
            if (Test-Path -LiteralPath $env:LOCKER_SUM) { $expected = (Get-Content -LiteralPath $env:LOCKER_SUM -Raw).Trim() }
            $sha = [Security.Cryptography.SHA256]::Create()
            try { $digest = [BitConverter]::ToString($sha.ComputeHash([IO.File]::ReadAllBytes($env:LOCKER_DEST))).Replace('-','') } finally { $sha.Dispose() }
            if ($digest -ne $expected) {exit 1}
        "#).env("LOCKER_DEST",cli).env("LOCKER_SUM",&checksum),"Refusing to replace an unrecognized executable")?;
    }
    let candidate = bin.join(format!("locker-{}.new.exe", std::process::id()));
    fs::File::create_new(&candidate)?.write_all(CLI)?;
    if verify
        && let Err(e) = check(
            Command::new(&candidate).args(["run", "--builtin", "true"]),
            "New runtime failed isolation check",
        )
    {
        let _ = fs::remove_file(candidate);
        return Err(e);
    }
    let previous = fs::read_to_string(&checksum).unwrap_or_else(|_| {
        "2CFA0F8AAF0DBE04A4720C0EA47BF6BD42A1773EE3606912391E06825FFA680E".into()
    });
    let retired = base.join(format!(
        "retired-{}-{}.exe",
        previous.trim(),
        std::process::id()
    ));
    let existing = cli.try_exists()?;
    if existing {
        fs::rename(cli, &retired)?;
    }
    if let Err(e) = fs::rename(&candidate, cli) {
        if existing {
            fs::rename(&retired, cli)?;
        }
        return Err(e);
    }
    fs::write(checksum, env!("LOCKER_CLI_HASH"))?;
    if existing {
        let _ = fs::remove_file(retired);
    }
    Ok(())
}

fn install_file(file: &Path, bytes: &[u8]) -> io::Result<()> {
    if file.try_exists()? {
        if fs::read(file)? != bytes {
            return Err(io::Error::other(format!(
                "Refusing to overwrite {} from a different release",
                file.display()
            )));
        }
        return Ok(());
    }
    fs::create_dir_all(file.parent().unwrap())?;
    let temp = file.with_extension(format!("{}.new", std::process::id()));
    fs::File::create_new(&temp)?.write_all(bytes)?;
    fs::rename(temp, file)
}

fn run() -> io::Result<ExitCode> {
    let mut args = env::args_os().skip(1).peekable();
    let path = args.next_if(|s| s == "--no-path").is_none();
    let mode = args.next().unwrap_or_else(|| {
        if cfg!(desktop) {
            "--desktop".into()
        } else {
            "locker.toml".into()
        }
    });
    if args.next().is_some() || mode == "--help" || mode == "-h" {
        let name = if cfg!(desktop) {
            "locker-desktop"
        } else {
            "locker"
        };
        println!("{name}-windows-x86_64.exe [--no-path] [locker.toml | --demo | --install-only]");
        if cfg!(desktop) {
            println!("With no arguments, install and open Locker Desktop.");
            println!("Set LOCKER_CLI_ONLY=1 to install the command without the app.");
        }
        println!("--install-only never asks for approval and opens no window. A first install");
        println!("sets up the programs, and Locker sets up its runtime the first time you use it.");
        return Ok(if mode == "--help" || mode == "-h" {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    if mode != "--demo"
        && mode != "--install-only"
        && mode != "--finish"
        && !(cfg!(desktop) && mode == "--desktop")
        && !Path::new(&mode).is_file()
    {
        return Err(io::Error::other(
            "Pass an existing locker.toml file or use --demo.",
        ));
    }
    let base = PathBuf::from(
        env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("Missing LOCALAPPDATA"))?,
    )
    .join(r"Locker\package");
    let cli = base.join(r"bin\locker.exe");
    let parse = |s: &str| {
        s.split('.')
            .map(str::parse::<u32>)
            .collect::<Result<Vec<_>, _>>()
            .ok()
    };
    if env::var("LOCKER_EXPECTED_VERSION").is_ok_and(|v| v != VERSION) {
        return Err(io::Error::other("Installer version mismatch"));
    }
    if base.join("release-floor").try_exists()? {
        let floor = fs::read_to_string(base.join("release-floor"))?;
        if parse(floor.trim()).is_none() || parse(floor.trim()) > parse(VERSION) {
            return Err(io::Error::other("Refusing to downgrade"));
        }
    }
    if mode == "--finish" {
        return finish(&base, &cli);
    }
    step(0);
    #[cfg(desktop)]
    let app = mode == "--desktop"
        || !command_only()
        || base.join(r"bin\locker-desktop.exe").is_file();
    #[cfg(desktop)]
    let mut gui = if app {
        Some(desktop::Stage::prepare(&base)?)
    } else {
        None
    };
    step(1);
    // Stores, winget and the updater install with nobody watching, so
    // --install-only never asks for approval. A project needs the runtime now.
    let wsl = ensure_wsl(mode != "--install-only")?;
    // A store or winget starts --install-only itself. A new runtime is the
    // first use of WSL2 on many PCs, and Windows greets that with a window of
    // its own, so a new runtime waits for the first use of Locker. Locker's own
    // install command says it verified this file, and needs the runtime at
    // once. An update keeps setting up the runtime it already has.
    let later = mode == "--install-only"
        && env::var_os("LOCKER_VERIFIED_INSTALL").is_none()
        && !base.join(r"guest\ext4.vhdx").is_file();
    let ready = wsl == Wsl::Ready && !later;
    if !ready && mode != "--install-only" && mode != "--desktop" {
        return Err(io::Error::other(
            "Restart Windows to finish enabling WSL2 and repeat this command.",
        ));
    }
    if ready {
        step(2);
        guest(&base)?;
        // An earlier run may have left the programs waiting for this runtime.
        match fs::remove_file(base.join(PENDING)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    } else {
        // Leave the note first. The installed command must never look for
        // a runtime that is not there.
        keep_setup(&base)?;
        // An update must not forget that Windows was already asked to restart.
        // Once WSL2 answers, that restart has happened.
        let noted = fs::read_to_string(base.join(PENDING)).unwrap_or_default();
        if wsl != Wsl::Missing || noted.trim() != "restart" {
            mark(&base, waiting(wsl))?;
        }
    }
    step(3);
    #[cfg(desktop)]
    if let Some(gui) = gui.as_mut() {
        gui.activate()?;
    }
    install_cli(&base, &cli, ready)?;
    #[cfg(desktop)]
    if let Some(gui) = gui.as_mut() {
        gui.commit();
    }
    // Installed apps, winget and the Store read this entry. Setup still
    // succeeds without it, and the next update writes it again.
    #[cfg(all(desktop, not(test_wsl)))]
    if app {
        let _ = desktop::registry::register(&base, VERSION);
    }
    step(4);
    if ready {
        // The guest registration and the new runtime have both been verified.
        retire();
        let _ = fs::remove_file(base.join(FINISHER));
    }
    if env::var_os("LOCKER_VERIFIED_INSTALL").is_none() {
        let mut register = Command::new(&cli);
        // The installed command records whether the app came with it.
        #[cfg(desktop)]
        if app {
            register.env("LOCKER_DESKTOP_INSTALL", "1");
        } else {
            register.env_remove("LOCKER_DESKTOP_INSTALL");
        }
        check(
            register.arg("__locker_register"),
            "Could not register automatic updates",
        )?;
    }
    if path {
        check(powershell(r#"
            $ErrorActionPreference = 'Stop'
            $path = [Environment]::GetEnvironmentVariable('Path','User')
            if (($path -split ';') -notcontains $env:LOCKER_BIN) {
                [Environment]::SetEnvironmentVariable('Path', (($path,$env:LOCKER_BIN | Where-Object { $_ }) -join ';'), 'User')
                [IO.File]::WriteAllText($env:LOCKER_PATH_MARK, 'added')
            }
        "#).env("LOCKER_BIN", cli.parent().unwrap()).env("LOCKER_PATH_MARK",base.join("path-added")),"Could not update the user PATH. Run the installer with --no-path.")?;
    }
    note(&format!("Installed {}", cli.display()));
    if !ready {
        let noted = fs::read_to_string(base.join(PENDING)).unwrap_or_default();
        note(match noted.trim() {
            "restart" => "Restart Windows to finish turning on WSL2. Locker sets up its runtime the next time you use it.",
            "runtime" => "Locker sets up its runtime the first time you use it.",
            _ => "Locker's runtime needs WSL2. Locker offers to turn it on the first time you use it.",
        });
        // After a restart there is something to open. Before it, the setup
        // window says so and stays up.
        #[cfg(desktop)]
        if wsl == Wsl::Restart
            && let Some(window) = WINDOW.get()
        {
            window.later();
            return Ok(ExitCode::SUCCESS);
        }
    }
    #[cfg(desktop)]
    if mode == "--desktop" {
        Command::new(base.join("bin/locker-desktop.exe")).spawn()?;
        return Ok(ExitCode::SUCCESS);
    }
    if mode == "--install-only" {
        return Ok(ExitCode::SUCCESS);
    }
    let demo = base.join(r"welcome\locker.toml");
    let project: &OsStr = if mode == "--demo" {
        install_file(&demo, DEMO.as_bytes())?;
        demo.as_os_str()
    } else {
        &mode
    };
    let status = Command::new(&cli)
        .args(["up", "-f"])
        .arg(project)
        .status()?;
    if status.success() && mode == "--demo" {
        println!("Open http://127.0.0.1:8090/  |  Stop with locker down -p welcome");
    }
    Ok(ExitCode::from(
        status.code().and_then(|c| c.try_into().ok()).unwrap_or(125),
    ))
}

fn main() -> ExitCode {
    // Stores and winget pass --install-only. Nobody reads what it prints there.
    if env::args_os().any(|arg| arg == "--install-only") {
        leave_own_console();
    }
    #[cfg(desktop)]
    if env::args_os().len() == 1 {
        let shown = desktop::window::run(VERSION, |window| {
            let _ = WINDOW.set(window);
            run().map(|_| ())
        });
        if let Some(code) = shown {
            return code;
        }
    }
    run().unwrap_or_else(|e| {
        eprintln!("locker: {e}");
        #[cfg(desktop)]
        if env::args_os().len() == 1 {
            let _ = powershell(r#"Add-Type -AssemblyName PresentationFramework; [Windows.MessageBox]::Show($env:LOCKER_ERROR,'Locker Desktop setup')"#)
                .env("LOCKER_ERROR",e.to_string()).status();
        }
        ExitCode::FAILURE
    })
}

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
#[cfg(desktop)]
#[path = "desktop/windows.rs"]
mod desktop;

fn system(exe: &str) -> Command {
    Command::new(
        PathBuf::from(env::var_os("SystemRoot").expect("Windows directory"))
            .join("System32")
            .join(exe),
    )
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
    if !cmd.status()?.success() {
        return Err(io::Error::other(message));
    }
    Ok(())
}

fn ensure_wsl() -> io::Result<()> {
    let ready = || {
        system("wsl.exe")
            .arg("--version")
            .stdin(Stdio::null())
            .output()
            .is_ok_and(|o| o.status.success())
    };
    if ready() {
        return Ok(());
    }
    println!("Enabling WSL2. Windows may ask for administrator approval and a restart.");
    // Only the Windows feature installer elevates. Never elevate this program or a workload.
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
    if !ready() {
        return Err(io::Error::other(
            "Restart Windows to finish enabling WSL2 and repeat this command.",
        ));
    }
    Ok(())
}

fn guest(base: &Path) -> io::Result<()> {
    let home = base.join("guest");
    if !home.join("ext4.vhdx").is_file() {
        if home.try_exists()? && fs::read_dir(&home)?.next().is_some() {
            return Err(io::Error::other(
                "Refusing to reuse a nonempty guest folder.",
            ));
        }
        println!("Unpacking Locker's private WSL2 guest...");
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

fn install_cli(base: &Path, cli: &Path) -> io::Result<()> {
    let checksum = base.join("installed.sha256");
    let bin = cli.parent().unwrap();
    fs::create_dir_all(bin)?;
    if cli.try_exists()? {
        if fs::read(cli)? == CLI && checksum.is_file() {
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
    if let Err(e) = check(
        Command::new(&candidate).args(["run", "--builtin", "true"]),
        "New runtime failed isolation check",
    ) {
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
        }
        return Ok(if mode == "--help" || mode == "-h" {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    if mode != "--demo"
        && mode != "--install-only"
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
    #[cfg(desktop)]
    let mut gui = desktop::Stage::prepare(&base)?;
    ensure_wsl()?;
    guest(&base)?;
    #[cfg(desktop)]
    gui.activate()?;
    install_cli(&base, &cli)?;
    #[cfg(desktop)]
    gui.commit();
    // The guest registration and the new runtime have both been verified.
    // Never remove a version while one of its worker processes is alive.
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
    if env::var_os("LOCKER_VERIFIED_INSTALL").is_none() {
        let mut register = Command::new(&cli);
        #[cfg(desktop)]
        register.env("LOCKER_DESKTOP_INSTALL", "1");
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
    println!("Installed {}", cli.display());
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

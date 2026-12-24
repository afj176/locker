use super::Layout;
use anyhow::Result;
use std::fs;

#[cfg(windows)]
pub(super) fn installed(paths: &Layout) -> Result<()> {
    use anyhow::{Context, ensure};
    use std::{
        env,
        os::windows::process::CommandExt,
        path::PathBuf,
        process::{Command, Stdio},
    };
    let shell = PathBuf::from(env::var_os("SystemRoot").context("missing Windows directory")?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let marker = paths.base.join("path-added");
    if marker.is_file() {
        let status = Command::new(&shell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                r#"
            $ErrorActionPreference='Stop'
            $old=[Environment]::GetEnvironmentVariable('Path','User')
            $new=($old -split ';' | Where-Object { $_ -ne $env:LOCKER_BIN }) -join ';'
            if ($new -ne $old) { [Environment]::SetEnvironmentVariable('Path',$new,'User') }
        "#,
            ])
            .env("LOCKER_BIN", paths.cli.parent().unwrap())
            .status()?;
        ensure!(status.success(), "could not restore the user PATH");
        fs::remove_file(marker)?;
    }
    // A helper from a previous release may have exited since the last
    // update. Delete only files carrying their own exact content digest.
    for entry in fs::read_dir(&paths.base)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some((hash, id)) = name
            .strip_prefix("retired-")
            .and_then(|v| v.strip_suffix(".exe"))
            .and_then(|v| v.split_once('-'))
            && hash.len() == 64
            && id.parse::<u32>().is_ok()
            && entry.file_type()?.is_file()
            && fs::read(entry.path())
                .is_ok_and(|bytes| hash.eq_ignore_ascii_case(&super::feed::sha256(&bytes)))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    // A live Windows port forwarder can still have this executable mapped.
    // Move it out of PATH and defer deletion until the last mapping closes.
    let retired = paths.base.join(format!(
        "retired-{}-{}.exe",
        fs::read_to_string(paths.base.join("installed.sha256"))?.trim(),
        std::process::id()
    ));
    fs::rename(&paths.cli, &retired)?;
    fs::remove_file(paths.base.join("installed.sha256"))?;
    let _ = fs::remove_dir(paths.base.join("bin"));
    let _ = Command::new(shell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            r#"
            Wait-Process -Id $env:LOCKER_PID -ErrorAction SilentlyContinue
            Remove-Item -LiteralPath $env:LOCKER_RETIRED -ErrorAction SilentlyContinue
        "#,
        ])
        .env("LOCKER_PID", std::process::id().to_string())
        .env("LOCKER_RETIRED", retired)
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    Ok(())
}

#[cfg(unix)]
pub(super) fn installed(paths: &Layout) -> Result<()> {
    use anyhow::ensure;
    let dir = paths.base.join("releases");
    let current = paths.cli.canonicalize()?;
    let mut owned = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str() else { continue };
        if !entry.file_type()?.is_dir()
            || id.len() != 64
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            continue;
        }
        let marker = entry.path().join(".locker-release");
        if !marker.is_symlink() && fs::read_to_string(marker).is_ok_and(|v| v.trim() == id) {
            owned.push(entry.path());
        }
    }
    ensure!(
        owned.iter().any(|p| p
            .join("locker")
            .canonicalize()
            .is_ok_and(|exe| exe == current)),
        "missing release ownership marker"
    );
    #[cfg(target_os = "linux")]
    let active = {
        let projects = paths.base.join("projects");
        projects.try_exists()?
            && fs::read_dir(projects)?.any(|entry| {
                let Ok(entry) = entry else { return true };
                let file = entry.path().join("lock");
                file.exists() && !fs::File::open(file).is_ok_and(|f| f.try_lock().is_ok())
            })
    };
    #[cfg(target_os = "macos")]
    let active = !std::process::Command::new(current.with_file_name("lima/bin/limactl"))
        .env(
            "LIMA_HOME",
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".locker/lima"),
        )
        .args(["list", "--format", "{{.Status}}", "locker"])
        .output()
        .is_ok_and(|o| {
            o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "Stopped"
        });
    fs::remove_file(&paths.cli)?;
    for release in owned {
        if active {
            let cli = release.join("locker");
            if cli.try_exists()? {
                fs::remove_file(cli)?;
            }
        } else {
            fs::remove_dir_all(release)?;
        }
    }
    if active {
        println!("Keeping runtime files needed by the active guest or supervisors.");
    }
    let _ = fs::remove_dir(dir);
    Ok(())
}

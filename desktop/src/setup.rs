//! Windows setup can install Locker Desktop before WSL2 is ready. It leaves a
//! note beside the programs and a copy of itself that sets up the runtime.
use anyhow::{Context, Result, bail, ensure};
use std::{fs, path::Path, process::Command, time::SystemTime};

const NOTE: &str = "runtime-pending";

#[cfg(windows)]
fn started() -> Option<SystemTime> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetTickCount64() -> u64;
    }
    SystemTime::now().checked_sub(std::time::Duration::from_millis(unsafe { GetTickCount64() }))
}

#[cfg(not(windows))]
fn started() -> Option<SystemTime> {
    None
}

/// What the runtime still waits for: `wsl` to be turned on, a `restart` of
/// Windows, or only the `runtime` itself.
pub fn waiting(cli: &Path) -> Option<&'static str> {
    read(cli, started())
}

fn read(cli: &Path, started: Option<SystemTime>) -> Option<&'static str> {
    if !cfg!(windows) {
        return None;
    }
    let note = cli.parent()?.parent()?.join(NOTE);
    Some(match fs::read_to_string(&note).ok()?.trim() {
        "runtime" => "runtime",
        "restart" => {
            // Setup wrote the note when it turned WSL2 on. A later start of
            // Windows is the restart it asked for.
            let written = fs::metadata(&note).and_then(|file| file.modified()).ok();
            match (written, started) {
                (Some(written), Some(started)) if started > written => "runtime",
                _ => "restart",
            }
        }
        _ => "wsl",
    })
}

/// Run the saved setup. It asks Windows for approval only to turn on WSL2.
pub fn finish(cli: &Path) -> Result<Option<&'static str>> {
    if waiting(cli).is_none() {
        return Ok(None);
    }
    let base = cli
        .parent()
        .and_then(Path::parent)
        .context("Missing installation folder")?;
    let setup = base.join("finish-setup.exe");
    ensure!(
        setup.is_file(),
        "Run the Locker Desktop installer again to finish setup."
    );
    let mut command = Command::new(&setup);
    command.arg("--finish");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let output = command.output().context("Could not start Locker setup")?;
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
        let reason = text.trim().trim_start_matches("locker: ");
        bail!(
            "{}",
            if reason.is_empty() {
                "Locker setup did not finish."
            } else {
                reason
            }
        );
    }
    let left = read(cli, None);
    if left.is_none() {
        let _ = fs::remove_file(setup);
    }
    Ok(left)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn reads_what_the_runtime_waits_for() {
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("bin").join("locker.exe");
        let note = dir.path().join(NOTE);
        assert_eq!(read(&cli, None), None);

        fs::write(&note, "wsl").unwrap();
        assert_eq!(read(&cli, None), Some("wsl"));
        fs::write(&note, "runtime\n").unwrap();
        assert_eq!(read(&cli, None), Some("runtime"));
        // A note this release does not know still means the runtime is missing.
        fs::write(&note, "").unwrap();
        assert_eq!(read(&cli, None), Some("wsl"));

        fs::write(&note, "restart").unwrap();
        let now = SystemTime::now();
        assert_eq!(read(&cli, None), Some("restart"));
        assert_eq!(
            read(&cli, Some(now - Duration::from_secs(3600))),
            Some("restart")
        );
        assert_eq!(
            read(&cli, Some(now + Duration::from_secs(3600))),
            Some("runtime")
        );
    }

    #[test]
    fn finish_needs_the_saved_setup() {
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("bin").join("locker.exe");
        assert_eq!(finish(&cli).unwrap(), None);
        fs::write(dir.path().join(NOTE), "wsl").unwrap();
        let error = finish(&cli).unwrap_err().to_string();
        assert!(error.contains("installer again"), "{error}");
    }
}

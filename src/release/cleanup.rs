//! Collect superseded program files only. Never traverse workload or volume data.
//! Caller holds the installation lock and has verified the current executable.
use super::Layout;
use anyhow::Result;
use std::{fs, path::Path};

#[cfg(any(windows, test))]
fn retired(base: &Path) -> Result<usize> {
    let mut removed = 0;
    for entry in fs::read_dir(base)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some((hash, pid)) = name
            .to_str()
            .and_then(|n| n.strip_prefix("retired-"))
            .and_then(|n| n.strip_suffix(".exe"))
            .and_then(|n| n.split_once('-'))
        else {
            continue;
        };
        if hash.len() == 64
            && pid.parse::<u32>().is_ok()
            && entry.file_type()?.is_file()
            && entry.metadata()?.len() <= 128 * 1024 * 1024
            && fs::read(entry.path())
                .is_ok_and(|bytes| hash.eq_ignore_ascii_case(&super::feed::sha256(&bytes)))
            && fs::remove_file(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(windows)]
pub(super) fn collect(paths: &Layout) -> Result<usize> {
    retired(&paths.base)
}

#[cfg(target_os = "linux")]
fn busy(dir: &Path) -> bool {
    let Ok(processes) = fs::read_dir("/proc") else {
        return true;
    };
    processes.flatten().any(|p| {
        p.file_name().to_string_lossy().parse::<u32>().is_ok()
            && fs::read_link(p.path().join("exe")).is_ok_and(|exe| exe.starts_with(dir))
    })
}

#[cfg(target_os = "macos")]
fn busy(dir: &Path) -> bool {
    // A running Lima host agent, an old window or CLI can hold a mapped file.
    !std::process::Command::new("/usr/sbin/lsof")
        .args(["-nP", "-t", "+D"])
        .arg(dir)
        .output()
        .is_ok_and(|out| {
            out.status.code() == Some(1) && out.stderr.is_empty() && out.stdout.is_empty()
        })
}

#[cfg(unix)]
pub(super) fn collect(paths: &Layout) -> Result<usize> {
    let active = paths.cli.canonicalize()?;
    let releases = paths.base.join("releases").canonicalize()?;
    let desktop = paths.desktop().canonicalize().ok();
    let projects = paths.base.join("projects");
    // Keep all runtime dependencies until local supervisors have gone idle.
    if projects.try_exists()? {
        for entry in fs::read_dir(projects)? {
            let lock = entry?.path().join("lock");
            if lock.try_exists()? && !fs::File::open(lock).is_ok_and(|f| f.try_lock().is_ok()) {
                return Ok(0);
            }
        }
    }
    let mut removed = 0;
    for entry in fs::read_dir(releases)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let Some(id) = name.to_str() else { continue };
        let marker = path.join(".locker-release");
        if id.len() != 64
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
            || !entry.file_type()?.is_dir()
            || active.starts_with(&path)
            || desktop.as_ref().is_some_and(|p| p.starts_with(&path))
            || marker.is_symlink()
            || !fs::read_to_string(marker).is_ok_and(|s| s.trim() == id)
            || busy(&path)
        {
            continue;
        }
        if fs::remove_dir_all(path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_collect_retired_files_with_exact_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let hash = super::super::feed::sha256(b"old");
        let owned = dir.join(format!("retired-{hash}-22.exe"));
        let modified = dir.join(format!("retired-{hash}-23.exe"));
        let other = dir.join("locker-desktop.previous-23");
        fs::write(&owned, b"old").unwrap();
        fs::write(&modified, b"change").unwrap();
        fs::write(&other, b"unknown").unwrap();
        assert_eq!(retired(dir).unwrap(), 1);
        assert!(!owned.exists() && modified.exists() && other.exists());
        assert_eq!(retired(dir).unwrap(), 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn preserve_current_unknown_links_and_locked_projects() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().to_path_buf();
        let make = |digit: &str| {
            let path = base.join("releases").join(digit.repeat(64));
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join(".locker-release"), digit.repeat(64)).unwrap();
            fs::write(path.join("locker"), b"test").unwrap();
            path
        };
        let current = make("a");
        let old = make("b");
        let other = make("c");
        fs::write(other.join(".locker-release"), "bad").unwrap();
        std::os::unix::fs::symlink(&other, base.join("releases").join("e".repeat(64))).unwrap();
        fs::create_dir_all(base.join("projects/example")).unwrap();
        let lock = fs::File::create(base.join("projects/example/lock")).unwrap();
        lock.lock().unwrap();
        let paths = Layout {
            cli: current.join("locker"),
            base,
        };
        assert_eq!(collect(&paths).unwrap(), 0);
        drop(lock);
        assert_eq!(collect(&paths).unwrap(), 1);
        assert!(!old.exists() && current.exists() && other.exists());
    }
}

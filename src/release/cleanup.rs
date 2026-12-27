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

// Earlier releases ran the Mac app from inside the release, and macOS still
// holds those folders: in the Dock and in the list of apps to reopen after a
// restart. Setup leaves a link to the installed app in each. Keep the link and
// the marker that says the folder is ours, and remove the rest.
#[cfg(unix)]
fn discard(release: &Path, mac: bool) -> bool {
    const KEEP: [&str; 2] = ["Locker Desktop.app", ".locker-release"];
    if !mac || !release.join(KEEP[0]).is_symlink() {
        return fs::remove_dir_all(release).is_ok();
    }
    let mut removed = false;
    for entry in fs::read_dir(release).into_iter().flatten().flatten() {
        if KEEP.iter().any(|name| entry.file_name() == *name) {
            continue;
        }
        let path = entry.path();
        removed |= if path.is_dir() && !path.is_symlink() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        }
        .is_ok();
    }
    removed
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
        if discard(&path, cfg!(target_os = "macos")) {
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

    #[cfg(unix)]
    #[test]
    fn keep_the_link_an_earlier_mac_release_leaves() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("Applications/Locker Desktop.app");
        fs::create_dir_all(app.join("Contents")).unwrap();
        fs::write(app.join("Contents/Info.plist"), b"app").unwrap();
        let make = |name: &str| {
            let release = tmp.path().join(name);
            fs::create_dir_all(release.join("lima/bin")).unwrap();
            fs::write(release.join("lima/bin/limactl"), b"vm").unwrap();
            fs::write(release.join("locker"), b"cli").unwrap();
            fs::write(release.join(".locker-release"), name).unwrap();
            release
        };
        // An earlier release with the link: everything else goes, once.
        let earlier = make("earlier");
        std::os::unix::fs::symlink(&app, earlier.join("Locker Desktop.app")).unwrap();
        assert!(discard(&earlier, true));
        let mut left: Vec<_> = fs::read_dir(&earlier)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, [".locker-release", "Locker Desktop.app"]);
        assert!(!discard(&earlier, true));
        // The app the link leads to is never followed into.
        assert!(app.join("Contents/Info.plist").is_file());
        // A release that carries its own app goes whole. So does any release off a Mac.
        let later = make("later");
        fs::create_dir_all(later.join("Locker Desktop.app/Contents")).unwrap();
        assert!(discard(&later, true) && !later.exists());
        let linux = make("linux");
        std::os::unix::fs::symlink(&app, linux.join("Locker Desktop.app")).unwrap();
        assert!(discard(&linux, false) && !linux.exists() && app.is_dir());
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

//! Read-only browsing inside the service. Do not traverse symlinks, magic
//! links, device trees or FIFOs, even if names change during the request.
use super::{File, Result, check, ensure, json};
use serde_json::Value;
use std::{
    ffi::CString,
    fs,
    io::Read,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::MetadataExt,
    },
    path::Path,
};

fn open(path: &str) -> Result<File> {
    ensure!(
        path.starts_with('/') && path.len() <= 4096 && !path.split('/').any(|s| s == ".."),
        "use an absolute container path without .."
    );
    ensure!(
        !["/proc", "/sys", "/dev"]
            .iter()
            .any(|p| Path::new(path).starts_with(p)),
        "system directories are excluded"
    );
    let path = CString::new(path)?;
    // Linux open_how v0. RESOLVE_NO_SYMLINKS applies to every component,
    // including intermediate names swapped concurrently by the application.
    let how = [
        (libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_NOCTTY) as u64,
        0,
        0x04,
    ];
    // SAFETY: both buffers outlive openat2. Success transfers a new fd.
    let file = unsafe {
        File::from_raw_fd(check(libc::syscall(
            libc::SYS_openat2,
            libc::AT_FDCWD,
            path.as_ptr(),
            how.as_ptr(),
            std::mem::size_of_val(&how),
        ) as i32)?)
    };
    Ok(file)
}

pub(super) fn browse(path: &str) -> Result<Value> {
    let file = open(path)?;
    let meta = file.metadata()?;
    if meta.is_dir() {
        // Point readdir at the directory we already pinned, not the user
        // supplied path. lstat on each entry never follows child links.
        let mut entries = vec![];
        let mut truncated = false;
        for item in fs::read_dir(format!("/proc/self/fd/{}", file.as_raw_fd()))? {
            if entries.len() == 512 {
                truncated = true;
                break;
            }
            let item = item?;
            let Ok(stat) = item.metadata() else {
                continue;
            };
            let name = item.file_name();
            let kind = if name.to_str().is_none() {
                "special"
            } else if stat.is_dir() {
                "folder"
            } else if stat.is_file() {
                "file"
            } else if stat.is_symlink() {
                "link"
            } else {
                "special"
            };
            entries.push(json!({"name":name.to_string_lossy(),"kind":kind,"size":stat.len(),"mode":format!("{:04o}",stat.mode() & 0o7777),"modified":stat.mtime()}));
        }
        Ok(json!({"version":1,"entries":entries,"truncated":truncated}))
    } else {
        ensure!(
            meta.is_file(),
            "preview is available for regular files only"
        );
        const LIMIT: usize = 64 * 1024;
        let mut bytes = Vec::new();
        file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
        let truncated = bytes.len() > LIMIT;
        bytes.truncate(LIMIT);
        let text = if bytes.contains(&0) {
            None
        } else {
            match std::str::from_utf8(&bytes) {
                Ok(s) => Some(s),
                Err(e) if truncated && e.error_len().is_none() => {
                    std::str::from_utf8(&bytes[..e.valid_up_to()]).ok()
                }
                Err(_) => None,
            }
        };
        Ok(json!({"version":1,"text":text,"size":meta.len(),"truncated":truncated}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_traversal_system_trees_and_symlinks() -> Result<()> {
        for path in ["a", "/a/../b", "//proc/self/fd/0", "/./dev/null", "/sys"] {
            assert!(open(path).is_err());
        }
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("note");
        fs::write(&file, "hello")?;
        let link = tmp.path().join("alias");
        std::os::unix::fs::symlink(tmp.path(), &link)?;
        assert!(browse(link.join("note").to_str().unwrap()).is_err());
        assert_eq!(browse(file.to_str().unwrap())?["text"], "hello");
        fs::write(&file, [0, 1])?;
        assert!(browse(file.to_str().unwrap())?["text"].is_null());
        fs::write(&file, "a".repeat(70000))?;
        assert_eq!(browse(file.to_str().unwrap())?["truncated"], true);
        Ok(())
    }
}

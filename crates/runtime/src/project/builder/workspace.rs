//! Private writable view of a verified layer. Only the short-lived build
//! worker changes namespaces, never the project or the host mount table.
use anyhow::{Context, Result, ensure};
use std::{ffi::CString, fs, io, path::Path, sync::OnceLock};

fn isolate() -> Result<()> {
    // SAFETY: only reached in a single-threaded, unprivileged build worker.
    // Map the invoking account only and stop propagation before any mounts.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    ensure!(uid != 0 && gid != 0, "expected unprivileged builder");
    if unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    fs::write("/proc/self/uid_map", format!("1000 {uid} 1\n"))?;
    fs::write("/proc/self/setgroups", "deny\n")?;
    fs::write("/proc/self/gid_map", format!("1000 {gid} 1\n"))?;
    // SAFETY: only the worker's private namespace can be affected.
    if unsafe {
        libc::mount(
            std::ptr::null(),
            c"/".as_ptr(),
            std::ptr::null(),
            libc::MS_REC | libc::MS_PRIVATE,
            std::ptr::null(),
        )
    } != 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

pub struct Overlay {
    mounted: Option<CString>,
    _layer: tempfile::TempDir,
}
impl Overlay {
    pub fn new(cache: &Path, source: &Path, root: &Path) -> Result<Self> {
        static PRIVATE: OnceLock<Result<(), String>> = OnceLock::new();
        if let Err(reason) = PRIVATE.get_or_init(|| isolate().map_err(|e| format!("{e:#}"))) {
            anyhow::bail!("{reason}");
        }
        let layer = tempfile::Builder::new()
            .prefix("locker-cow-")
            .tempdir_in(cache)?;
        let upper = layer.path();
        for path in [source, upper] {
            let path = path.to_str().context("invalid layer path")?;
            ensure!(
                Path::new(path).starts_with(cache) && !path.contains([',', ':', '\\']),
                "invalid layer path"
            );
        }
        fs::create_dir(upper.join("upper"))?;
        fs::create_dir(upper.join("work"))?;
        let opts = CString::new(format!(
            "userxattr,lowerdir={},upperdir={}/upper,workdir={}/work",
            source.display(),
            upper.display(),
            upper.display()
        ))?;
        let target = CString::new(root.as_os_str().as_encoded_bytes())?;
        // SAFETY: options contain only validated, store-owned paths. The
        // target is an empty private directory. All pointers outlive mount.
        if unsafe {
            libc::mount(
                c"overlay".as_ptr(),
                target.as_ptr(),
                c"overlay".as_ptr(),
                libc::MS_NOSUID | libc::MS_NODEV,
                opts.as_ptr().cast(),
            )
        } != 0
        {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self {
            mounted: Some(target),
            _layer: layer,
        })
    }
    pub fn detach(&mut self) -> io::Result<()> {
        if let Some(target) = &self.mounted {
            // SAFETY: this guard owns the mount and outlives every RUN.
            if unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) } != 0 {
                return Err(io::Error::last_os_error());
            }
            self.mounted = None;
        }
        Ok(())
    }
}
impl Drop for Overlay {
    fn drop(&mut self) {
        let _ = self.detach();
    }
}

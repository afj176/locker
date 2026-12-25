//! Construct a private mount tree from the built-in fixture or a published snapshot.
use std::{
    env,
    ffi::{CStr, CString},
    fs, io,
    path::Path,
    ptr,
};

use anyhow::{Context, Result, ensure};
use libc::{MS_BIND, MS_NODEV, MS_NOEXEC, MS_NOSUID, MS_PRIVATE, MS_RDONLY, MS_REC, MS_REMOUNT};

use super::{Membership, check};

fn mount(
    source: Option<&CStr>,
    target: &CStr,
    kind: Option<&CStr>,
    flags: libc::c_ulong,
    options: Option<&CStr>,
) -> Result<()> {
    // SAFETY: all strings are NUL-terminated and live for the duration of mount.
    let result = unsafe {
        libc::mount(
            source.map_or(ptr::null(), CStr::as_ptr),
            target.as_ptr(),
            kind.map_or(ptr::null(), CStr::as_ptr),
            flags,
            options.map_or(ptr::null(), CStr::as_ptr).cast(),
        )
    };
    check(result).with_context(|| format!("mounting {target:?}"))?;
    Ok(())
}

fn validate_mounts(root: &Path) -> Result<()> {
    // Never follow an image-supplied link while still in the host mount tree.
    ensure!(root.symlink_metadata()?.is_dir(), "unsafe image root");
    for dir in ["dev", "tmp", "proc"] {
        ensure!(
            root.join(dir).symlink_metadata()?.is_dir(),
            "unsafe image mount directory {dir}"
        );
    }
    for dev in ["null", "zero", "random", "urandom"] {
        ensure!(
            root.join("dev").join(dev).symlink_metadata()?.is_file(),
            "unsafe image device target {dev}"
        );
    }
    Ok(())
}

pub(super) fn install(guest: &super::Guest, tools: bool) -> Result<()> {
    let root = &guest.root;
    let member = guest.member.as_ref();
    let building = guest.building;
    let online = guest.online;
    validate_mounts(root)?;
    // Stop mount propagation before modifying any mounts, including bind mounts.
    mount(None, c"/", None, MS_REC | MS_PRIVATE, None)?;
    if guest.writable || member.is_some() || (online && !building) {
        overlay(root, guest.layer.as_deref(), guest.writable)?;
        // The upper directory can contain changes made before a service restart.
        validate_mounts(Path::new("."))?;
        if online {
            directory(Path::new("etc"))?;
            match fs::remove_file("etc/resolv.conf") {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            fs::write("etc/resolv.conf", locker_runtime::egress::RESOLVER)?;
        }
        if let Some(member) = member {
            project_root(member)?;
        }
    } else {
        let source = CString::new(root.as_os_str().as_encoded_bytes())?;
        mount(Some(&source), &source, None, MS_BIND, None)?;
        env::set_current_dir(root).context("entering Locker rootfs")?;
    }

    for name in ["null", "zero", "random", "urandom"] {
        let source = CString::new(format!("/dev/{name}"))?;
        let target = CString::new(format!("dev/{name}"))?;
        mount(Some(&source), &target, None, MS_BIND, None)?;
    }
    let restricted = MS_NOSUID | MS_NODEV | MS_NOEXEC;
    if tools {
        directory(Path::new("dev/pts"))?;
        mount(
            Some(c"devpts"),
            c"dev/pts",
            Some(c"devpts"),
            MS_NOSUID | MS_NOEXEC,
            Some(c"newinstance,ptmxmode=0666,mode=0620,gid=1000"),
        )?;
    }
    mount(
        Some(c"tmpfs"),
        c"tmp",
        Some(c"tmpfs"),
        restricted,
        Some(c"size=16m,mode=1777"),
    )?;
    if online && building {
        // Never write DNS server settings into a layer. A private, read-only
        // bind mount also prevents RUN from editing the resolver in place.
        directory(Path::new("etc"))?;
        let path = Path::new("etc/resolv.conf");
        match path.symlink_metadata() {
            Ok(meta) => ensure!(meta.is_file(), "unsafe resolver target"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::File::create_new(path)?;
            }
            Err(e) => return Err(e.into()),
        }
        fs::write("tmp/.locker-dns", locker_runtime::egress::RESOLVER)?;
        mount(
            Some(c"tmp/.locker-dns"),
            c"etc/resolv.conf",
            None,
            MS_BIND,
            None,
        )?;
        mount(
            None,
            c"etc/resolv.conf",
            None,
            MS_BIND | MS_REMOUNT | MS_RDONLY | restricted,
            None,
        )?;
        fs::remove_file("tmp/.locker-dns")?;
    }
    // PID 1 must mount procfs after entering its new PID namespace.
    mount(
        Some(c"proc"),
        c"proc",
        Some(c"proc"),
        restricted | MS_RDONLY,
        Some(c"subset=pid"),
    )?;

    // The new root is a mount point. Stack the old root on it temporarily,
    // detach it by reference to the current directory, then move to the new /.
    // SAFETY: both pointers refer to static C strings. Neither call stores them.
    unsafe {
        check(libc::syscall(libc::SYS_pivot_root, c".".as_ptr(), c".".as_ptr()) as i32)
            .context("pivot_root")?;
        check(libc::umount2(c".".as_ptr(), libc::MNT_DETACH)).context("detaching old root")?;
    }
    env::set_current_dir("/")?;
    mount(
        None,
        c"/",
        None,
        MS_BIND
            | MS_REMOUNT
            | MS_NOSUID
            | MS_NODEV
            | if building || guest.writable {
                0
            } else {
                MS_RDONLY
            },
        None,
    )
}

// No user-supplied symlink can participate in resolving a mount or an application file.
fn directory(path: &Path) -> Result<()> {
    // Two services may mount the same new volume during startup.
    if let Err(e) = fs::create_dir(path)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    ensure!(
        path.symlink_metadata()?.is_dir(),
        "unsafe directory {path:?}"
    );
    Ok(())
}

fn overlay(root: &Path, layer: Option<&Path>, writable: bool) -> Result<()> {
    // A one-shot root lives entirely in its mount namespace. A service's
    // upper and work directories live until replacement or project teardown.
    let cache = locker_images::cache_root()?;
    let lower = root.to_str().context("invalid snapshot path")?;
    ensure!(
        root.starts_with(&cache) && !lower.contains([',', ':', '\\']),
        "invalid overlay source"
    );
    mount(
        Some(c"tmpfs"),
        c"/tmp",
        Some(c"tmpfs"),
        MS_NOSUID | MS_NODEV,
        Some(if writable && layer.is_none() {
            c"size=256m,mode=0700"
        } else {
            c"size=8m,mode=0700"
        }),
    )?;
    fs::create_dir("/tmp/root")?;
    let base = if let Some(layer) = layer {
        let path = layer.to_str().context("invalid layer path")?;
        ensure!(
            layer.starts_with(cache.parent().unwrap().join("projects"))
                && !path.contains([',', ':', '\\']),
            "invalid layer path"
        );
        path
    } else {
        fs::create_dir("/tmp/upper")?;
        fs::create_dir("/tmp/work")?;
        "/tmp"
    };
    let options = CString::new(format!(
        "userxattr,lowerdir={lower},upperdir={base}/upper,workdir={base}/work"
    ))?;
    mount(
        Some(c"overlay"),
        c"/tmp/root",
        Some(c"overlay"),
        MS_NOSUID | MS_NODEV,
        Some(&options),
    )?;
    env::set_current_dir("/tmp/root")?;
    Ok(())
}

fn project_root(member: &Membership) -> Result<()> {
    let project = &member.project;
    let service = &project.services()[&member.name];
    directory(Path::new("etc"))?;
    // Unlink before writing so even a malicious leaf symlink is never followed.
    match fs::remove_file("etc/hosts") {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    fs::File::create_new("etc/hosts")?;
    let state = locker_images::cache_root()?
        .parent()
        .context("missing state directory")?
        .to_path_buf();
    let hosts = state
        .join("projects")
        .join(project.name())
        .join(format!("hosts-{}", member.name));
    ensure!(hosts.symlink_metadata()?.is_file(), "unsafe hosts file");
    let source = CString::new(hosts.as_os_str().as_encoded_bytes())?;
    mount(Some(&source), c"etc/hosts", None, MS_BIND, None)?;
    mount(
        None,
        c"etc/hosts",
        None,
        MS_BIND | MS_REMOUNT | MS_NOSUID | MS_NOEXEC | MS_NODEV | MS_RDONLY,
        None,
    )?;
    if !service.files.is_empty() {
        directory(Path::new("app"))?;
        for file in &service.files {
            let target = Path::new("app").join(file);
            let data = member.files.get(file).context("missing bundled file")?;
            match fs::File::create_new(&target) {
                Ok(mut output) => io::Write::write_all(&mut output, data.as_bytes())?,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    ensure!(
                        target.symlink_metadata()?.is_file()
                            && fs::read(&target)? == data.as_bytes(),
                        "conflicting bundled file {file}"
                    );
                }
                Err(e) => return Err(e.into()),
            }
            let path = CString::new(target.as_os_str().as_encoded_bytes())?;
            mount(Some(&path), &path, None, MS_BIND, None)?;
            mount(
                None,
                &path,
                None,
                MS_BIND | MS_REMOUNT | MS_RDONLY | MS_NOSUID | MS_NODEV,
                None,
            )?;
        }
    }
    let volumes = state.join("volumes");
    let pool = volumes.join(project.name());
    if service.volumes.iter().any(|v| !v.bind()) {
        directory(&volumes)?;
        directory(&pool)?;
    }
    for volume in &service.volumes {
        let source = if volume.bind() {
            let mut path = match member.bind_root.as_deref() {
                Some(root) if Path::new(root).is_absolute() => std::path::PathBuf::from(root),
                _ => std::path::PathBuf::from("/run/locker-host"),
            };
            for part in volume.name.split('/').filter(|p| *p != ".") {
                path.push(part);
                let meta = path
                    .symlink_metadata()
                    .with_context(|| format!("checking bind source {part}"))?;
                ensure!(meta.is_file() || meta.is_dir(), "unsafe bind source");
            }
            path
        } else {
            let path = pool.join(&volume.name);
            directory(&path)?;
            path
        };
        let single = source.symlink_metadata()?.is_file();
        let rel = &volume.target[1..];
        let mut dest = std::path::PathBuf::new();
        for part in rel.split('/') {
            dest.push(part);
            if single && dest == Path::new(rel) {
                if !dest.try_exists()? {
                    fs::File::create_new(&dest)?;
                }
                ensure!(
                    dest.symlink_metadata()?.is_file(),
                    "unsafe file bind destination"
                );
            } else {
                directory(&dest)?;
            }
        }
        let target = CString::new(rel)?;
        let source = CString::new(source.as_os_str().as_encoded_bytes())?;
        mount(Some(&source), &target, None, MS_BIND, None)?;
        let flags = MS_BIND | MS_REMOUNT | MS_NOSUID | MS_NODEV | MS_NOEXEC;
        mount(
            None,
            &target,
            None,
            if volume.read_only {
                flags | MS_RDONLY
            } else {
                flags
            },
            None,
        )?;
    }
    Ok(())
}

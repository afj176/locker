//! Local inventory and guarded mutations. No logs, environment or launch
//! commands go into the inventory. Cluster leases have no local control lock.
use super::*;
mod protection;
use serde_json::{Value, json};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

fn children(path: &Path) -> Result<Vec<String>> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
        Ok(m) => ensure!(m.is_dir(), "unsafe Locker directory"),
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string()
            && valid_name(&name)
            && entry.file_type()?.is_dir()
        {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

fn identity(path: &Path) -> Result<String> {
    let m = path.symlink_metadata()?;
    ensure!(m.is_dir(), "not a local volume directory");
    Ok(format!(
        "{}-{}-{}-{}",
        m.dev(),
        m.ino(),
        m.ctime(),
        m.ctime_nsec()
    ))
}

fn project(dir: &Path, name: &str) -> Result<Option<Value>> {
    // Use a relative socket path like inspect, including on long home paths.
    env::set_current_dir(dir)?;
    let mut socket = match UnixStream::connect("control") {
        Ok(stream) => stream,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    };
    socket.set_read_timeout(Some(Duration::from_millis(650)))?;
    socket.write_all(b"inspect7")?;
    socket.shutdown(Shutdown::Write)?;
    let mut reply = String::new();
    socket.take(8 * 1024 * 1024).read_to_string(&mut reply)?;
    if reply.starts_with("ERROR unknown request") {
        return Ok(Some(
            json!({"project":name, "active":true, "legacy":true, "instances":[]}),
        ));
    }
    let data: Value = serde_json::from_str(&reply)?;
    ensure!(
        data["project"] == name && data["instances"].is_array(),
        "unexpected project data"
    );
    Ok(Some(data))
}

fn inventory() -> Result<Value> {
    let cache = cache_root()?;
    let root = cache.parent().unwrap();
    let mut projects = vec![];
    let mut volumes = vec![];
    let mut images = vec![];
    let pools = root.join("volumes");
    let states = root.join("projects");
    for name in children(&states)? {
        let dir = states.join(&name);
        if !dir.join("lock").is_file() {
            continue;
        }
        if let Some(row) = project(&dir, &name).unwrap_or_else(|_| {
            Some(json!({
                "project":name, "unavailable":true, "instances":[]
            }))
        }) {
            projects.push(row);
        }
    }
    for project in children(&pools)? {
        if !states.join(&project).join("lock").is_file() {
            continue;
        }
        let pool = pools.join(&project);
        for name in children(&pool)? {
            if let Ok(id) = identity(&pool.join(&name)) {
                volumes.push(json!({"project":project,"name":name,"id":id}));
            }
        }
    }
    if cache.join("refs").try_exists()? {
        let store = Store::inspect(cache.clone());
        for row in store.list()? {
            let busy = store.in_use(&row.manifest).ok();
            let local = row.manifest.snapshot(&cache).join("build-cache").is_file();
            images.push(
                json!({"name":row.name,"manifest":row.manifest,"source":row.source,
                               "busy":busy,"local":local}),
            );
        }
    }
    Ok(json!({"version":1,"projects":projects,"volumes":volumes,"images":images}))
}

fn directory(path: &Path, create: bool) -> Result<()> {
    if create {
        match fs::DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
    }
    ensure!(path.symlink_metadata()?.is_dir(), "unsafe Locker directory");
    Ok(())
}

fn lock_project(root: &Path, project: &str, name: &str, create: bool) -> Result<(File, File)> {
    ensure!(
        valid_name(project) && valid_name(name),
        "invalid project or volume name"
    );
    let states = root.join("projects");
    directory(&states, create)?;
    let dir = states.join(project);
    // Never claim an existing lockless directory owned by a cluster lease.
    let new = if create {
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
            Err(e) => return Err(e.into()),
        }
    } else {
        false
    };
    directory(&dir, false)?;
    let acquire = |file: &str| -> Result<File> {
        let lock = File::options()
            .read(true)
            .write(true)
            .create_new(new)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(file))
            .context("not a managed local project")?;
        ensure!(lock.metadata()?.is_file(), "invalid project lock");
        lock.try_lock()
            .context("stop the project before changing volumes")?;
        Ok(lock)
    };
    // Same order as up. The resident lock protects parked instances too.
    Ok((acquire("apply.lock")?, acquire("lock")?))
}

fn volume(root: &Path, project: &str, name: &str, expected: Option<&str>) -> Result<()> {
    let create = expected.is_none();
    let _locks = lock_project(root, project, name, create)?;
    let pools = root.join("volumes");
    directory(&pools, create)?;
    let pool = pools.join(project);
    directory(&pool, create)?;
    let path = pool.join(name);
    if let Some(expected) = expected {
        ensure!(
            identity(&path)? == expected,
            "volume changed, refresh first"
        );
        let prefix = path
            .canonicalize()?
            .to_str()
            .context("unsupported volume path")?
            .replace('\\', "\\134")
            .replace(' ', "\\040")
            .replace('\t', "\\011")
            .replace('\n', "\\012");
        let mounted = fs::read_to_string("/proc/self/mountinfo")?
            .lines()
            .filter_map(|line| line.split_whitespace().nth(4))
            .any(|mount| Path::new(mount).starts_with(&prefix));
        ensure!(!mounted, "volume contains a mount");
        fs::remove_dir_all(&path)?;
    } else {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .context("creating volume")?;
    }
    Ok(())
}

fn tools(name: &str, instance: &str, launch: &str, path: Option<&str>) -> Result<()> {
    ensure!(
        launch
            .strip_prefix("desk-")
            .is_some_and(|id| id.len() == 24 && id.bytes().all(|c| c.is_ascii_alphanumeric())),
        "invalid launch"
    );
    let data = project(&state(name)?, name)?.context("project stopped")?;
    ensure!(
        data["instances"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == instance && s["pid"].is_number() && s["tools"] == launch),
        "container changed, refresh and reconnect"
    );
    let mut stream =
        UnixStream::connect(format!("{launch}/io")).context("container disconnected")?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    writeln!(stream, "{}", json!(path))?;
    if path.is_some() {
        stream.set_read_timeout(Some(Duration::from_secs(6)))?;
        let mut reply = Vec::new();
        stream.take(1024 * 1024).read_to_end(&mut reply)?;
        let data: Value = serde_json::from_slice(&reply).context("file browser disconnected")?;
        if let Some(error) = data["error"].as_str() {
            bail!("{error}");
        }
        println!("{data}");
    } else {
        let mut input = stream.try_clone()?;
        std::thread::spawn(move || {
            let _ = io::copy(&mut io::stdin().lock(), &mut input);
            let _ = input.shutdown(Shutdown::Write);
        });
        let mut out = io::stdout().lock();
        let mut buffer = [0; 8192];
        loop {
            let count = stream.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            out.write_all(&buffer[..count])?;
            out.flush()?;
        }
    }
    Ok(())
}

pub(super) fn run(args: Vec<String>) -> Result<()> {
    let parts: Vec<_> = args.iter().map(String::as_str).collect();
    match parts.as_slice() {
        ["list"] => println!("{}", inventory()?),
        ["protect", project, name, action, guard, point] => protection::run(
            cache_root()?.parent().unwrap(),
            project,
            name,
            action,
            guard,
            point,
        )?,
        ["tools", name, instance, launch] => tools(name, instance, launch, None)?,
        ["tools", name, instance, launch, path] => tools(name, instance, launch, Some(path))?,
        ["untag", image, id] => {
            let digest = Digest::try_from(id.to_string()).map_err(anyhow::Error::msg)?;
            Store::inspect(cache_root()?).untag(&Reference::parse(image)?, &digest)?;
        }
        ["create-volume", project, name] => {
            let cache = cache_root()?;
            let root = cache.parent().unwrap();
            fs::create_dir_all(root)?;
            volume(root, project, name, None)?;
        }
        ["remove-volume", project, name, id] => {
            volume(cache_root()?.parent().unwrap(), project, name, Some(id))?
        }
        [
            "network",
            project,
            name,
            action @ ("pause" | "resume"),
            revision,
        ] => {
            ensure!(
                valid_name(name) && revision.parse::<u128>().is_ok(),
                "invalid network request"
            );
            env::set_current_dir(state(project)?)?;
            let mut socket = UnixStream::connect("control").context("no local supervisor")?;
            socket.write_all(format!("network73\n{action}\n{name}\n{revision}").as_bytes())?;
            socket.shutdown(Shutdown::Write)?;
            response(socket)?;
        }
        _ => bail!("invalid local operation"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn volumes_reject_active_stale_and_linked_targets() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let change = |id| volume(root, "demo", "db", id);
        assert!(volume(root, "demo", "../bad", None).is_err());
        change(None)?;
        let path = root.join("volumes/demo/db");
        let id = identity(&path)?;
        let lock = File::open(root.join("projects/demo/lock"))?;
        lock.lock()?;
        assert!(change(Some(&id)).is_err());
        drop(lock);
        fs::write(path.join("hello"), "data")?;
        assert!(change(Some("stale")).is_err());
        assert!(path.join("hello").exists());
        let current = identity(&path)?;
        change(Some(&current))?;
        std::os::unix::fs::symlink(root.join("projects"), &path)?;
        assert!(change(Some(&id)).is_err());
        assert!(root.join("projects/demo/lock").is_file());
        Ok(())
    }
}

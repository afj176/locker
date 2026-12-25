//! The local manager is the only writer for this project. The registration
//! contains no deployment data. Authenticate both ends before sending a bundle.
use super::{Deployment, Manager, random};
use anyhow::{Context, Result, bail, ensure};
use locker_core::{BUNDLE_LIMIT, Bundle, Cluster, valid_name};
use ring::hmac;
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File},
    io::{Read, Write},
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const LIMIT: u64 = BUNDLE_LIMIT + 16384;

#[derive(Serialize, Deserialize)]
struct Contact {
    port: u16,
    key: [u8; 32],
}

#[derive(Serialize, Deserialize)]
enum Request {
    Apply(Deployment),
    Preview(Deployment, bool),
    Status,
    Down,
}

fn directory(name: &str) -> Result<PathBuf> {
    ensure!(valid_name(name), "invalid project");
    #[cfg(windows)]
    let (var, root) = ("LOCALAPPDATA", "Locker/clusters");
    #[cfg(unix)]
    let (var, root) = ("HOME", ".local/share/locker/clusters");
    let base = PathBuf::from(env::var_os(var).context("missing user directory")?);
    ensure!(base.is_absolute(), "expected absolute user directory");
    Ok(base.join(root).join(format!("project-{name}")))
}

pub(crate) fn active(name: &str) -> Result<bool> {
    let path = directory(name)?.join("manager.lock");
    if !path.try_exists()? {
        return Ok(false);
    }
    let lock = File::options().write(true).open(path)?;
    match lock.try_lock() {
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(e) => Err(e.into()),
    }
}

fn authenticate(stream: &mut TcpStream, contact: &Contact, server: bool) -> Result<()> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &contact.key);
    let mut nonce = [0; 32];
    random(&mut nonce)?;
    stream.write_all(&nonce)?;
    let mut peer = [0; 32];
    stream.read_exact(&mut peer)?;
    let proof = |role: bool, a: &[u8; 32], b: &[u8; 32]| {
        let mut msg = [0; 65];
        msg[0] = u8::from(role);
        msg[1..33].copy_from_slice(a);
        msg[33..].copy_from_slice(b);
        msg
    };
    stream.write_all(hmac::sign(&key, &proof(server, &nonce, &peer)).as_ref())?;
    let mut signature = [0; 32];
    stream.read_exact(&mut signature)?;
    hmac::verify(&key, &proof(!server, &peer, &nonce), &signature)
        .map_err(|_| anyhow::anyhow!("wrong cluster manager"))
}

fn call(name: &str, request: Request) -> Result<u8> {
    let bytes = serde_json::to_vec(&request)?;
    ensure!(bytes.len() as u64 <= LIMIT, "deployment exceeds size limit");
    let path = directory(name)?.join("contact");
    let contact: Contact = serde_json::from_slice(&fs::read(path)?)?;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, contact.port))?;
    stream.set_read_timeout(Some(Duration::from_secs(180)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    authenticate(&mut stream, &contact, false)?;
    stream.write_all(&bytes)?;
    stream.shutdown(Shutdown::Write)?;
    stream.set_read_timeout(Some(Duration::from_secs(120 * 65)))?;
    let reply: std::result::Result<String, String> = serde_json::from_reader(stream.take(LIMIT))?;
    println!("{}", reply.map_err(anyhow::Error::msg)?);
    Ok(0)
}

pub(crate) fn deploy(bundle: Bundle, cluster: Cluster, preview: Option<bool>) -> Result<u8> {
    let name = bundle.project.name().to_owned();
    if let Some(json) = preview {
        if !active(&name)? {
            return super::plan(&bundle.project, &cluster, json);
        }
        return call(
            &name,
            Request::Preview(Deployment { bundle, cluster }, json),
        );
    }
    let dir = directory(&name)?;
    if !active(&name)? {
        let mut cmd = Command::new(env::current_exe()?);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            crate::direct::detach_pipes();
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd
            .args(["__locker_cluster", &name])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let start = Instant::now();
        loop {
            if active(&name)? && dir.join("contact").is_file() {
                break;
            }
            ensure!(
                child.try_wait()?.is_none() && start.elapsed() < Duration::from_secs(5),
                "unable to start cluster manager for {name}"
            );
            thread::sleep(Duration::from_millis(25));
        }
    }
    call(&name, Request::Apply(Deployment { bundle, cluster }))
}

pub(crate) fn manage(name: &str, op: &str) -> Result<u8> {
    if !active(name)? {
        println!("{name} is stopped");
        return Ok(0);
    }
    let request = match op {
        "down" => Request::Down,
        "ps" => Request::Status,
        _ => bail!("remote log collection is not supported yet"),
    };
    call(name, request)
}

fn handle(name: &str, manager: &mut Manager, stream: &mut TcpStream) -> Result<(String, bool)> {
    let mut data = vec![];
    stream.take(LIMIT + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= LIMIT, "deployment exceeds size limit");
    let req: Request = serde_json::from_slice(&data)?;
    if let Request::Apply(d) | Request::Preview(d, _) = &req {
        let project = &d.bundle.project;
        ensure!(project.name() == name, "project name mismatch");
        d.bundle.validate()?;
        d.cluster.validate(project)?;
        ensure!(d.cluster.peers.is_empty(), "use the native manager");
        project.validate_execution()?;
    }
    match req {
        Request::Down => {
            manager.stop();
            Ok((format!("{name} stopped. Released worker leases."), true))
        }
        Request::Status => match &manager.desired {
            Some(d) => Ok((manager.describe(d, false, false)?, false)),
            None => Ok((format!("{name} is stopped"), false)),
        },
        Request::Apply(d) => Ok((manager.apply(d)?, false)),
        Request::Preview(d, json) => Ok((manager.describe(&d, true, json)?, false)),
    }
}

pub(crate) fn serve(name: &str) -> Result<u8> {
    let dir = directory(name)?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(&dir)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("manager.lock"))?;
    lock.try_lock().context("manager already running")?;
    let path = dir.join("contact");
    if path.try_exists()? {
        fs::remove_file(&path)?;
    }
    env::set_current_dir(&dir)?;
    let mut manager = Manager::new()?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let mut contact = Contact {
        port: listener.local_addr()?.port(),
        key: [0; 32],
    };
    random(&mut contact.key)?;
    let mut info = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(&mut info, &contact)?;
    info.persist(&path)?;
    let started = Instant::now();
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                // Winsock inherits the listener's nonblocking mode.
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(3)))?;
                stream.set_write_timeout(Some(Duration::from_secs(3)))?;
                if authenticate(&mut stream, &contact, true).is_err() {
                    continue;
                }
                let result = handle(name, &mut manager, &mut stream);
                let stop = matches!(result, Ok((_, true))) || manager.desired.is_none();
                let reply = result.map(|(msg, _)| msg).map_err(|e| format!("{e:#}"));
                let _ = serde_json::to_writer(&mut stream, &reply);
                if stop {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if manager.desired.is_none() && started.elapsed() > Duration::from_secs(10) {
                    break;
                }
                thread::sleep(Duration::from_millis(40));
            }
            Err(e) => return Err(e.into()),
        }
        manager.repair();
    }
    fs::remove_file(path)?;
    Ok(0)
}

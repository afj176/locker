//! Enrolling this machine as a node. The identity files, their checks and the
//! pinned connections they open are in the `locker-fleet` crate, which the
//! phone apps share.
use super::*;
pub(super) use locker_fleet::Transport;
use locker_fleet::private_file;

pub(super) fn create(dir: &Path, project: &str, spec: &Cluster) -> Result<()> {
    locker_fleet::create(dir, project, &spec.peers)
}

pub(super) trait Invite {
    /// Write a private ticket for every peer in the plan that is not yet a member.
    fn invite(&self, spec: &Cluster) -> Result<membership::Additions>;
}

impl Invite for Transport {
    fn invite(&self, spec: &Cluster) -> Result<membership::Additions> {
        self.invite_peers(&spec.peers)
    }
}
pub(super) fn join(ticket: &Path, state: &Path) -> Result<()> {
    let id = provision(ticket, state)?;
    println!(
        "{} joined {}. Start locker node serve --state {}",
        id.id.name,
        id.id.project,
        state.display()
    );
    Ok(())
}

pub(super) fn provision(ticket: &Path, state: &Path) -> Result<Arc<Transport>> {
    let id = Transport::load(ticket, false)?;
    fs::create_dir_all(state)?;
    ensure!(
        !state.join("state.locker-raft").exists(),
        "existing Raft state in this directory"
    );
    private_file(&state.join("node.locker-id"), &serde_json::to_vec(&id.id)?)
        .context("this node is already enrolled or state is inaccessible")?;
    Ok(id)
}

#[cfg(target_os = "linux")]
fn managed_dir(operator: &str, name: &str, id: u64) -> Result<PathBuf> {
    ensure!(
        operator.len() == 43
            && operator
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            && locker_core::valid_name(name)
            && id != 0,
        "Invalid managed node"
    );
    let home = PathBuf::from(std::env::var_os("HOME").context("Set HOME")?);
    ensure!(home.is_absolute(), "Expected absolute HOME");
    Ok(home
        .join(".locker/fleets")
        .join(operator)
        .join(format!("{name}-{id}")))
}

#[cfg(target_os = "linux")]
pub(super) fn retire_managed() -> Result<u8> {
    use std::io::Read;
    let (pin, name, id): (String, String, u64) =
        serde_json::from_reader(std::io::stdin().take(1024))?;
    let dir = managed_dir(&pin, &name, id)?;
    if dir.try_exists()? {
        let peer = Transport::load(&dir.join("node.locker-id"), false)?;
        ensure!(
            peer.operator_pin() == pin
                && peer.id.name == name
                && peer.local_id == id
                && dir.join("desktop-managed").is_file(),
            "This process is not managed by Desktop"
        );
        let lock = fs::OpenOptions::new()
            .write(true)
            .open(dir.join("node.lock"))?;
        let marker = dir.join("retired");
        if !marker.try_exists()? {
            private_file(&marker, b"")?
        }
        let end = Instant::now() + Duration::from_secs(5);
        while lock.try_lock().is_err() {
            ensure!(Instant::now() < end, "Waiting for retired node to stop");
            std::thread::sleep(Duration::from_millis(80));
        }
    }
    println!("{}", serde_json::json!({"retired":name,"serial":id}));
    Ok(0)
}

// Enrollment via a trusted SSH account. Give each incarnation a distinct
// state directory. A retry may restart the same identity but cannot replace it.
#[cfg(target_os = "linux")]
pub(super) fn start_managed() -> Result<u8> {
    use std::{
        io::{Read, Write},
        os::unix::{fs::DirBuilderExt, process::CommandExt},
        process::{Command, Stdio},
    };
    let mut tmp = tempfile::NamedTempFile::new()?;
    let n = std::io::copy(&mut std::io::stdin().take(512 * 1024), &mut tmp)?;
    ensure!(n < 512 * 1024, "Oversized ticket");
    tmp.flush()?;
    let peer = Transport::load(tmp.path(), false)?;
    let dir = managed_dir(peer.operator_pin(), &peer.id.name, peer.local_id)?;
    ensure!(
        !dir.join("retired").try_exists()?,
        "Retired identity. Use a fresh invitation."
    );
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let id = dir.join("node.locker-id");
    if !id.try_exists()? {
        provision(tmp.path(), &dir)?;
    }
    let installed = Transport::load(&id, false)?;
    ensure!(
        installed.id.cert == peer.id.cert && installed.id.peers == peer.id.peers,
        "Existing node identity differs"
    );
    let marker = dir.join("desktop-managed");
    if !marker.try_exists()? {
        private_file(&marker, b"")?
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("node.lock"))?;
    if lock.try_lock().is_ok() {
        drop(lock);
        use std::os::unix::fs::OpenOptionsExt;
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(dir.join("node.log"))?;
        let mut child = Command::new(std::env::current_exe()?)
            .args(["node", "serve", "--state"])
            .arg(&dir)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()?;
        std::thread::sleep(Duration::from_millis(350));
        ensure!(
            child.try_wait()?.is_none(),
            "Node did not start. Check {}/node.log",
            dir.display()
        );
    }
    println!(
        "{}",
        serde_json::json!({"started":peer.id.name,"address":peer.id.peers[&peer.id.name],"serial":peer.local_id})
    );
    Ok(0)
}

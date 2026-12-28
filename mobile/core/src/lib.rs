//! Locker Remote's engine: saved machines, the device key and every remote
//! call. The app shell forwards requests and never holds a private key, a
//! host key or a command line.
//!
//! `cluster` reads a cluster as its operator. It is not yet reachable from the
//! apps: `mobile/ffi` has no binding for it and there are no screens.
//!
//! `demo` is a sample machine inside the app. A machine saved at its address
//! is answered from there through every call below, with no connection.
pub mod cluster;
pub mod demo;
pub mod host;
pub mod ssh;

use anyhow::{Context, Result, ensure};
use russh::keys::PrivateKey;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ssh::{Failure, Login, Session, Target};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct Machine {
    name: String,
    address: String,
    port: u16,
    user: String,
    /// The host key its owner approved, as an OpenSSH public key line.
    key: String,
}

struct Snapshot {
    index: usize,
    revision: u64,
    data: Value,
}

pub struct Remote {
    file: PathBuf,
    machines: Vec<Machine>,
    device: PrivateKey,
    clock: u64,
    list_id: u64,
    current: Option<Snapshot>,
    /// The sample data behind the demo machine. Kept in memory only.
    demo: Arc<Mutex<demo::Machine>>,
}

fn address_ok(address: &str) -> bool {
    (1..=253).contains(&address.len())
        && !address.starts_with(['-', '.'])
        && address
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-:".contains(&c))
}

fn user_ok(user: &str) -> bool {
    (1..=32).contains(&user.len())
        && !user.starts_with(['-', '.'])
        && user
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)?;
    Ok(())
}

/// What the app shows for a failed request: a kind to branch on and a sentence.
pub fn explain(error: &anyhow::Error) -> Value {
    let code = error
        .downcast_ref::<Failure>()
        .map_or("error", Failure::code);
    json!({"code":code,"message":format!("{error:#}")})
}

impl Remote {
    /// Open the app's private folder. The first run creates the device key.
    pub fn load(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let file = dir.join("connections.json");
        let machines = if file.try_exists()? {
            serde_json::from_slice(&fs::read(&file)?).context("Reading saved machines")?
        } else {
            vec![]
        };
        let key = dir.join("device.key");
        let device = if key.try_exists()? {
            ssh::decode(&fs::read_to_string(&key)?)?
        } else {
            let device = ssh::generate()?;
            private(&key, ssh::encode(&device)?.as_bytes())?;
            device
        };
        Ok(Self {
            file,
            machines,
            device,
            clock: 0,
            list_id: 0,
            current: None,
            demo: Arc::default(),
        })
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn save(&mut self, machines: Vec<Machine>) -> Result<()> {
        ensure!(machines.len() <= 32, "Save up to 32 machines");
        let staged = self.file.with_extension("new");
        fs::write(&staged, serde_json::to_vec(&machines)?)?;
        fs::rename(staged, &self.file)?;
        self.machines = machines;
        Ok(())
    }

    /// Saved machines and this device's public key. Starts a new list revision
    /// and drops any machine view, so stale screens cannot write.
    pub fn list(&mut self) -> Result<Value> {
        self.current = None;
        self.list_id = self.tick();
        let mut machines = vec![];
        for m in &self.machines {
            machines.push(
                json!({"name":m.name,"address":m.address,"port":m.port,"user":m.user,
                "fingerprint":ssh::fingerprint(&ssh::parse_public(&m.key)?),
                "demo":demo::is(&m.address)}),
            );
        }
        let public = self.device.public_key();
        Ok(json!({"revision":self.list_id,"machines":machines,
            "device":{"key":ssh::public_line(public)?,"fingerprint":ssh::fingerprint(public)}}))
    }

    /// Ask a machine for its host key before saving it. Signs nothing in. The
    /// demo machine's key is read from the app itself.
    pub async fn probe(address: &str, port: u16) -> Result<Value> {
        ensure!(
            address_ok(address) && port != 0,
            "Enter a host name or IP address and a port"
        );
        let demo = demo::is(address);
        let key = if demo {
            ssh::parse_public(demo::HOST_KEY)?
        } else {
            ssh::probe(address, port).await?
        };
        Ok(
            json!({"fingerprint":ssh::fingerprint(&key),"algorithm":key.algorithm().as_str(),
            "key":ssh::public_line(&key)?,"demo":demo}),
        )
    }

    pub fn add(
        &mut self,
        name: &str,
        address: &str,
        port: u16,
        user: &str,
        key: &str,
    ) -> Result<Value> {
        let name = name.trim();
        ensure!(
            (1..=40).contains(&name.chars().count()) && !name.chars().any(char::is_control),
            "Give the machine a name of up to 40 characters"
        );
        ensure!(
            address_ok(address) && port != 0,
            "Enter a host name or IP address and a port"
        );
        ensure!(user_ok(user), "Enter the account name on the machine");
        let key = ssh::public_line(&ssh::parse_public(key)?)?;
        let machine = Machine {
            name: name.to_owned(),
            address: address.to_owned(),
            port,
            user: user.to_owned(),
            key,
        };
        let mut next = self.machines.clone();
        next.retain(|m| (m.address.as_str(), m.port, m.user.as_str()) != (address, port, user));
        next.insert(0, machine);
        self.save(next)?;
        if demo::is(address) {
            // Adding the demo machine again starts its sample data over.
            self.demo = Arc::default();
        }
        self.list()
    }

    fn listed(&self, index: usize, revision: u64) -> Result<&Machine> {
        ensure!(
            revision == self.list_id,
            "Machines changed. Reopen the list."
        );
        self.machines.get(index).context("Unknown machine")
    }

    pub fn forget(&mut self, index: usize, revision: u64) -> Result<Value> {
        self.listed(index, revision)?;
        let mut next = self.machines.clone();
        next.remove(index);
        self.save(next)?;
        self.list()
    }

    /// The one place a machine is reached from. The demo machine is reached
    /// inside the app.
    async fn open(&self, machine: &Machine, login: Login<'_>) -> Result<Session> {
        if demo::is(&machine.address) {
            return Ok(Session::demo(self.demo.clone()).await);
        }
        let host_key = ssh::parse_public(&machine.key)?;
        Session::open(
            &Target {
                address: &machine.address,
                port: machine.port,
                user: &machine.user,
                host_key: &host_key,
            },
            login,
        )
        .await
    }

    /// Read one machine. The reply's `revision_id` authorizes later actions on
    /// exactly this view.
    pub async fn view(&mut self, index: usize, revision: u64) -> Result<Value> {
        self.current = None;
        let machine = self.listed(index, revision)?.clone();
        let mut session = self.open(&machine, Login::Key(&self.device)).await?;
        let result = host::inventory(&mut session).await;
        session.close().await;
        let mut data = result?;
        let revision = self.tick();
        self.current = Some(Snapshot {
            index,
            revision,
            data: data.clone(),
        });
        // Launch tokens for container tools stay on this side of the bridge.
        if let Some(instances) = data["instances"].as_array_mut() {
            for item in instances {
                item["tools"].take();
            }
        }
        data["revision_id"] = revision.into();
        Ok(data)
    }

    fn viewed(&self, index: usize, revision: u64) -> Result<&Snapshot> {
        self.current
            .as_ref()
            .filter(|s| s.index == index && s.revision == revision)
            .context("Remote state changed. Refresh before continuing.")
    }

    /// Start, stop or restart a service seen in the current view. The view is
    /// spent either way: read the machine again afterwards.
    pub async fn service(
        &mut self,
        index: usize,
        revision: u64,
        project: &str,
        instance: &str,
        action: &str,
    ) -> Result<Value> {
        self.viewed(index, revision)?;
        let view = self.current.take().unwrap().data;
        let machine = self.machines.get(index).context("Unknown machine")?.clone();
        let mut session = self.open(&machine, Login::Key(&self.device)).await?;
        let result = host::control(&mut session, &view, project, instance, action).await;
        session.close().await;
        result.map(|()| Value::Null)
    }

    pub async fn logs(
        &mut self,
        index: usize,
        revision: u64,
        project: &str,
        instance: &str,
    ) -> Result<Value> {
        let view = self.viewed(index, revision)?.data.clone();
        let machine = self.machines.get(index).context("Unknown machine")?.clone();
        let mut session = self.open(&machine, Login::Key(&self.device)).await?;
        let result = host::logs(&mut session, &view, project, instance).await;
        session.close().await;
        result
    }

    /// Sign in once with the account password and add this device's key to the
    /// account. The password is used for this session only and never stored.
    pub async fn authorize(
        &mut self,
        index: usize,
        revision: u64,
        password: &str,
    ) -> Result<Value> {
        let machine = self.listed(index, revision)?.clone();
        ensure!(!password.is_empty(), "Enter the account password");
        let mut session = self.open(&machine, Login::Password(password)).await?;
        let result = session.authorize(self.device.public_key()).await;
        session.close().await;
        result.map(|()| Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_unsafe_addresses_and_accounts() {
        for bad in [
            "",
            "-oProxyCommand=x",
            "a b",
            "host;id",
            "a/b",
            "x\n",
            ".local",
        ] {
            assert!(!address_ok(bad), "{bad}");
            assert!(!user_ok(bad), "{bad}");
        }
        for good in ["10.0.0.7", "fe80::1", "build-box.lan", "example.com"] {
            assert!(address_ok(good), "{good}");
        }
        assert!(user_ok("deploy") && user_ok("ci_runner") && !user_ok("root@host"));
    }

    #[test]
    fn keeps_one_device_key_and_guards_revisions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut first = Remote::load(dir.path())?;
        let listed = first.list()?;
        let key = listed["device"]["key"].as_str().unwrap().to_owned();
        assert!(key.starts_with("ssh-ed25519 ") && key.ends_with(" locker-remote"));
        assert!(
            listed["device"]["fingerprint"]
                .as_str()
                .unwrap()
                .starts_with("SHA256:")
        );
        // Any valid public key line serves as a host key here.
        let listed = first.add(" Build box ", "10.0.0.7", 22, "deploy", &key)?;
        assert_eq!(listed["machines"][0]["name"], "Build box");
        assert!(!listed.to_string().contains("PRIVATE"));
        let stale = listed["revision"].as_u64().unwrap() - 1;
        assert!(first.forget(0, stale).is_err());
        assert!(
            first
                .add("x", "10.0.0.7", 22, "deploy", "not a key")
                .is_err()
        );
        assert!(first.add("x", "host;id", 22, "deploy", &key).is_err());
        let again = first.add("Renamed", "10.0.0.7", 22, "deploy", &key)?;
        assert_eq!(again["machines"].as_array().unwrap().len(), 1);

        let mut second = Remote::load(dir.path())?;
        let reopened = second.list()?;
        assert_eq!(reopened["device"]["key"], key.as_str());
        assert_eq!(reopened["machines"][0]["name"], "Renamed");
        let revision = reopened["revision"].as_u64().unwrap();
        assert_eq!(
            second.forget(0, revision)?["machines"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        Ok(())
    }
}

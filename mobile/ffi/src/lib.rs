//! What the native apps see of the core: typed records in, typed records out.
//! Kotlin and Swift sources are generated from this file. Every call blocks,
//! so the apps run it off the main thread.
uniffi::setup_scaffolding!();

use locker_remote_core as core;
use serde::Deserialize;
use serde_json::Value;
use std::{
    fmt,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};

#[derive(uniffi::Record, Deserialize)]
pub struct Machine {
    pub name: String,
    pub address: String,
    pub port: u16,
    pub user: String,
    /// The pinned host key, as `SHA256:...`.
    pub fingerprint: String,
    /// The sample machine inside the app. Its screens say so.
    pub demo: bool,
}

/// This device's public key. The private half never crosses this boundary.
#[derive(uniffi::Record, Deserialize)]
pub struct Device {
    pub key: String,
    pub fingerprint: String,
}

#[derive(uniffi::Record, Deserialize)]
pub struct Listing {
    /// Pass this to `view`, `forget` and `authorize`.
    pub revision: u64,
    pub machines: Vec<Machine>,
    pub device: Device,
}

/// A host key read before saving a machine, for its owner to compare.
#[derive(uniffi::Record, Deserialize)]
pub struct HostKey {
    pub fingerprint: String,
    pub algorithm: String,
    pub key: String,
    /// Read from the app itself: the demo machine has no key to compare.
    pub demo: bool,
}

/// What "Try the demo" enters in the add screen.
#[derive(uniffi::Record)]
pub struct Sample {
    pub name: String,
    pub address: String,
    pub port: u16,
    pub user: String,
}

/// The demo machine. Check it and save it like any other: the core answers
/// for a machine at this address from sample data, and connects to nothing.
#[uniffi::export]
pub fn demo_machine() -> Sample {
    Sample {
        name: core::demo::NAME.into(),
        address: core::demo::ADDRESS.into(),
        port: core::demo::PORT,
        user: core::demo::USER.into(),
    }
}

#[derive(uniffi::Record, Deserialize)]
pub struct Service {
    pub project: String,
    pub name: String,
    pub image: Option<String>,
    pub state: String,
    pub memory_bytes: Option<u64>,
    pub tasks: Option<u64>,
    pub restarts: Option<u64>,
}

#[derive(uniffi::Record)]
pub struct Inventory {
    /// Pass this to `service` and `logs`. A service call spends it.
    pub revision: u64,
    pub projects: Vec<String>,
    /// Projects the machine listed without their services: busy just now, or
    /// started by an older Locker.
    pub unread: Vec<String>,
    pub services: Vec<Service>,
    pub images: u64,
    pub volumes: u64,
}

#[derive(uniffi::Record)]
pub struct Log {
    pub text: String,
    pub error: Option<String>,
}

/// Why a request failed. The apps choose their next screen by case.
#[derive(Debug, uniffi::Error)]
pub enum Trouble {
    Unreachable {
        reason: String,
    },
    /// The machine presented a different host key from the saved one.
    Changed {
        reason: String,
    },
    /// The machine does not accept this device's key yet.
    Key {
        reason: String,
    },
    Password {
        reason: String,
    },
    /// The account has no Locker command line.
    Missing {
        reason: String,
    },
    Other {
        reason: String,
    },
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::Unreachable { reason }
        | Self::Changed { reason }
        | Self::Key { reason }
        | Self::Password { reason }
        | Self::Missing { reason }
        | Self::Other { reason }) = self;
        f.write_str(reason)
    }
}

impl std::error::Error for Trouble {}

impl From<anyhow::Error> for Trouble {
    fn from(error: anyhow::Error) -> Self {
        let told = core::explain(&error);
        let reason = told["message"].as_str().unwrap_or_default().to_owned();
        match told["code"].as_str() {
            Some("unreachable") => Self::Unreachable { reason },
            Some("changed") => Self::Changed { reason },
            Some("key") => Self::Key { reason },
            Some("password") => Self::Password { reason },
            Some("missing") => Self::Missing { reason },
            _ => Self::Other { reason },
        }
    }
}

fn typed<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Trouble> {
    serde_json::from_value(value)
        .map_err(|e| anyhow::Error::new(e).context("Unexpected reply").into())
}

#[derive(uniffi::Object)]
pub struct Remote {
    state: Mutex<core::Remote>,
    runtime: tokio::runtime::Runtime,
}

impl Remote {
    fn state(&self) -> Result<MutexGuard<'_, core::Remote>, Trouble> {
        self.state.lock().map_err(|_| Trouble::Other {
            reason: "Restart Locker Remote".into(),
        })
    }
}

#[uniffi::export]
impl Remote {
    /// Open the app's private folder. The first call creates the device key.
    #[uniffi::constructor]
    pub fn open(dir: String) -> Result<Arc<Self>, Trouble> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(anyhow::Error::new)?;
        Ok(Arc::new(Self {
            state: Mutex::new(core::Remote::load(Path::new(&dir))?),
            runtime,
        }))
    }

    pub fn machines(&self) -> Result<Listing, Trouble> {
        typed(self.state()?.list()?)
    }

    pub fn probe(&self, address: String, port: u16) -> Result<HostKey, Trouble> {
        typed(self.runtime.block_on(core::Remote::probe(&address, port))?)
    }

    pub fn add(
        &self,
        name: String,
        address: String,
        port: u16,
        user: String,
        key: String,
    ) -> Result<Listing, Trouble> {
        typed(self.state()?.add(&name, &address, port, &user, &key)?)
    }

    pub fn forget(&self, index: u32, revision: u64) -> Result<Listing, Trouble> {
        typed(self.state()?.forget(index as usize, revision)?)
    }

    pub fn view(&self, index: u32, revision: u64) -> Result<Inventory, Trouble> {
        #[derive(Deserialize)]
        struct Project {
            name: String,
            legacy: Option<bool>,
            unavailable: Option<bool>,
        }
        #[derive(Deserialize)]
        struct Raw {
            revision_id: u64,
            projects: Vec<Project>,
            instances: Vec<Service>,
            images: Option<u64>,
            volumes: Option<u64>,
        }
        let mut state = self.state()?;
        let raw: Raw = typed(
            self.runtime
                .block_on(state.view(index as usize, revision))?,
        )?;
        Ok(Inventory {
            revision: raw.revision_id,
            unread: raw
                .projects
                .iter()
                .filter(|p| p.legacy == Some(true) || p.unavailable == Some(true))
                .map(|p| p.name.clone())
                .collect(),
            projects: raw.projects.into_iter().map(|p| p.name).collect(),
            services: raw.instances,
            images: raw.images.unwrap_or(0),
            volumes: raw.volumes.unwrap_or(0),
        })
    }

    /// `action` is `start`, `stop` or `restart`.
    pub fn service(
        &self,
        index: u32,
        revision: u64,
        project: String,
        instance: String,
        action: String,
    ) -> Result<(), Trouble> {
        let mut state = self.state()?;
        self.runtime.block_on(state.service(
            index as usize,
            revision,
            &project,
            &instance,
            &action,
        ))?;
        Ok(())
    }

    pub fn logs(
        &self,
        index: u32,
        revision: u64,
        project: String,
        instance: String,
    ) -> Result<Log, Trouble> {
        let mut state = self.state()?;
        let raw =
            self.runtime
                .block_on(state.logs(index as usize, revision, &project, &instance))?;
        Ok(Log {
            text: raw["log"].as_str().unwrap_or_default().to_owned(),
            error: match &raw["log_error"] {
                Value::Null => None,
                Value::String(text) => Some(text.clone()),
                other => Some(other.to_string()),
            },
        })
    }

    /// Sign in once with the account password and add this device's key to
    /// the account. The password is not kept.
    pub fn authorize(&self, index: u32, revision: u64, password: String) -> Result<(), Trouble> {
        let mut state = self.state()?;
        self.runtime
            .block_on(state.authorize(index as usize, revision, &password))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_listing_and_named_failures() {
        let dir = std::env::temp_dir().join(format!("locker-remote-ffi-{}", std::process::id()));
        let app = Remote::open(dir.to_string_lossy().into_owned()).unwrap();
        let listing = app.machines().unwrap();
        assert!(listing.machines.is_empty() && listing.device.key.starts_with("ssh-ed25519 "));
        let saved = app
            .add(
                "Box".into(),
                "127.0.0.1".into(),
                9,
                "deploy".into(),
                listing.device.key.clone(),
            )
            .unwrap();
        assert_eq!(saved.machines[0].fingerprint, listing.device.fingerprint);
        // Port 9 has no SSH server. The failure names its kind.
        assert!(matches!(
            app.view(0, saved.revision),
            Err(Trouble::Unreachable { .. })
        ));
        assert!(matches!(
            app.view(0, saved.revision - 1),
            Err(Trouble::Other { .. })
        ));
        assert!(matches!(
            app.probe("bad host".into(), 22),
            Err(Trouble::Other { .. })
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_demo_machine_through_the_typed_calls() {
        let dir =
            std::env::temp_dir().join(format!("locker-remote-ffi-demo-{}", std::process::id()));
        let app = Remote::open(dir.to_string_lossy().into_owned()).unwrap();
        // What the apps do for "Try the demo": fill the form in, check, save.
        let sample = demo_machine();
        let seen = app.probe(sample.address.clone(), sample.port).unwrap();
        assert!(seen.demo && seen.fingerprint.starts_with("SHA256:"));
        let saved = app
            .add(
                sample.name,
                sample.address,
                sample.port,
                sample.user,
                seen.key,
            )
            .unwrap();
        assert!(saved.machines[0].demo && saved.machines[0].name == "Demo machine");

        let view = app.view(0, saved.revision).unwrap();
        assert_eq!(view.projects, ["blog", "reports", "shop"]);
        assert!(view.unread.is_empty() && view.services.len() == 9);
        assert_eq!((view.images, view.volumes), (7, 5));
        let state = |view: &Inventory, name: &str| {
            let mut services = view.services.iter();
            let found = services.find(|s| s.project == "shop" && s.name == name);
            found.unwrap().state.clone()
        };
        assert_eq!(state(&view, "worker"), "unhealthy");

        let log = app
            .logs(0, view.revision, "shop".into(), "worker".into())
            .unwrap();
        assert!(log.text.contains("health check failed") && log.error.is_none());
        app.service(
            0,
            view.revision,
            "shop".into(),
            "worker".into(),
            "restart".into(),
        )
        .unwrap();
        // A service call spends the view, for the demo as for a machine.
        assert!(matches!(
            app.logs(0, view.revision, "shop".into(), "worker".into()),
            Err(Trouble::Other { .. })
        ));
        let view = app.view(0, saved.revision).unwrap();
        assert_eq!(state(&view, "worker"), "healthy");

        assert!(app.forget(0, saved.revision).unwrap().machines.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

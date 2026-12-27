//! A cluster, read as its operator. This is the view Locker Desktop shows for
//! a cluster: nodes, services, tasks and the rollout in progress.
//!
//! Reading is all this module can do. The requests that deploy, scale, roll
//! back or change membership are not in the `locker-fleet` console the phone
//! links against, so there is nothing here to call by mistake.
use anyhow::{Result, ensure};
use locker_fleet::{
    Transport,
    console::{self, Reports},
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

/// Which report to read with the cluster view.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Report {
    /// Nodes, services, tasks and rollout progress.
    Overview,
    /// The overview with volume health and replicas in `storage`.
    Storage,
    /// The overview with routing, load and autoscaling in `traffic`.
    Traffic,
}

pub struct Cluster {
    link: Arc<Transport>,
    leader: Option<String>,
}

impl Cluster {
    /// Open an operator identity: the whole contents of an `operator.locker-id`
    /// file. The identity is checked and kept in memory. It is not written
    /// anywhere, so the app decides where the file itself is stored.
    ///
    /// `pin` is the pin the app saved when the owner added this cluster, or
    /// `None` while adding it. `folder` is the app's private folder, where the
    /// cluster's current list of nodes is remembered between starts.
    pub fn open(identity: &[u8], pin: Option<&str>, folder: &Path) -> Result<Self> {
        let link = Transport::from_bytes(identity, Some(folder), None)?;
        ensure!(
            pin.is_none_or(|pin| pin == link.operator_pin()),
            "This is not the operator identity saved for this cluster. Add the cluster again."
        );
        Ok(Self { link, leader: None })
    }

    /// What the identity says without asking the cluster: the project, the pin
    /// to save, a short fingerprint to show and the nodes with their addresses.
    pub fn about(&self) -> Value {
        let mut about = console::info(&self.link);
        let pin = self.link.operator_pin();
        about["fingerprint"] = pin.chars().take(10).collect::<String>().into();
        about["kind"] = "fleet".into();
        about
    }

    /// Read the cluster. Asks the nodes in turn until the leader answers and
    /// gives up after eight seconds without a majority.
    pub async fn view(&mut self, report: Report) -> Result<Value> {
        let reports = Reports {
            storage: report == Report::Storage,
            traffic: report == Report::Traffic,
        };
        let mut data = console::read(&self.link, reports, &mut self.leader).await?;
        ensure!(
            data["nodes"].is_array() && data["services"].is_array() && data["tasks"].is_array(),
            "Invalid cluster view"
        );
        // The leader's view carries what an operator needs to act: the token
        // that approves a rollback, the fingerprint a routing change is checked
        // against and each task's key for its tools. A reader has no use for
        // them, so they stay on this side of the bridge, as in Locker Desktop.
        if let Some(traffic) = data.get_mut("traffic") {
            traffic["fingerprint"].take();
        }
        if let Some(tasks) = data["tasks"].as_array_mut() {
            for task in tasks {
                task["key"].take();
            }
        }
        data["cancel"] = json!(data["cancel"].is_string());
        Ok(data)
    }
}

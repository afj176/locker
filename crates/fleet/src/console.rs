//! Reading a cluster as its operator. `locker fleet console` prints these
//! views for Locker Desktop, and the phone apps read them directly.
//!
//! Only the requests that change nothing live here. Reviewing and submitting
//! a change needs the project file and stays in the `locker` command.
use crate::{Answer, Ask, Outcome, Roster, Transport, contact};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};

/// The read-only requests, spelled exactly as the nodes expect them.
#[derive(Serialize)]
pub enum Request {
    Dashboard,
    TrafficDashboard,
    Storage { json: bool },
}

/// The replies a read can get. Anything else a node sends is `Other`, so a
/// newer node is reported as an unexpected reply and not as a dead cluster.
#[derive(Deserialize)]
#[serde(from = "Value")]
pub enum Reply {
    Dashboard { roster: Roster, data: Value },
    Redirect(Option<String>),
    Error(String),
    Text(String),
    Other,
}

#[derive(Deserialize)]
enum Known {
    Dashboard { roster: Roster, data: Value },
    Redirect(Option<String>),
    Error(String),
    Text(String),
}

impl From<Value> for Reply {
    fn from(value: Value) -> Self {
        match serde_json::from_value(value) {
            Ok(Known::Dashboard { roster, data }) => Self::Dashboard { roster, data },
            Ok(Known::Redirect(leader)) => Self::Redirect(leader),
            Ok(Known::Error(reason)) => Self::Error(reason),
            Ok(Known::Text(text)) => Self::Text(text),
            Err(_) => Self::Other,
        }
    }
}

impl Ask for Request {
    type Reply = Reply;
}

impl Answer for Reply {
    fn outcome(&self) -> Outcome {
        match self {
            Self::Redirect(leader) => Outcome::Redirect(leader.clone()),
            Self::Error(reason) => Outcome::Refused(reason.clone()),
            Self::Dashboard { roster, .. } => Outcome::Done(Some(roster.clone())),
            Self::Text(_) | Self::Other => Outcome::Done(None),
        }
    }
}

/// One request with the console's patience: eight seconds to find the leader.
pub async fn query<Q: Ask>(
    t: &Transport,
    req: &Q,
    leader: &mut Option<String>,
) -> Result<Q::Reply> {
    tokio::time::timeout(Duration::from_secs(8), contact(t, req, leader))
        .await
        .context("No response from a majority. Check connectivity and that the nodes support fleet console.")?
}

/// What an operator file says without asking the cluster.
pub fn info(t: &Transport) -> Value {
    let roster = t.directory();
    json!({"version":1,"project":t.id.project,"pin":t.operator_pin(),"peers":roster.addresses(),
        "serials":roster.members.iter().map(|(n,p)|(n,p.id)).collect::<BTreeMap<_,_>>()})
}

/// Which reports to read with the dashboard.
#[derive(Clone, Copy, Default)]
pub struct Reports {
    /// Volume health, replicas and what each node holds.
    pub storage: bool,
    /// Routing, load and autoscaling for each service.
    pub traffic: bool,
}

/// The dashboard: nodes, services, tasks and the rollout in progress.
pub async fn read(t: &Transport, reports: Reports, leader: &mut Option<String>) -> Result<Value> {
    let request = if reports.traffic {
        Request::TrafficDashboard
    } else {
        Request::Dashboard
    };
    let Reply::Dashboard { mut data, .. } = query(t, &request, leader).await? else {
        bail!("Unexpected dashboard reply")
    };
    ensure!(
        data["project"] == *t.id.project && data["version"] == 1,
        "Wrong fleet or console version"
    );
    if reports.storage {
        let Reply::Text(body) = query(t, &Request::Storage { json: true }, leader).await? else {
            bail!("Unexpected storage reply")
        };
        let view: Value = serde_json::from_str(&body)?;
        ensure!(
            data["leader"] == view["leader"] && data["term"] == view["term"],
            "Leader changed during storage check. Refresh again."
        );
        data["storage"] = view;
    }
    Ok(data)
}

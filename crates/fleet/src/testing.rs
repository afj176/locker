//! A stand-in cluster for tests. The identities, pins and TLS are real: they
//! come from the same code that enrolls a real cluster. Only the answers are
//! canned, so a test decides which node leads and what it says.
use crate::{Roster, Transport, create, wire};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
};
use tokio::{net::TcpListener, task::JoinHandle};

/// Given the node that was asked and the request, the reply to send. `None`
/// closes the connection without answering.
pub type Script = dyn Fn(&str, &Value) -> Option<Value> + Send + Sync;

pub struct Cluster {
    /// Holds `operator.locker-id` and one ticket per node.
    pub keys: tempfile::TempDir,
    pub project: String,
    pub peers: BTreeMap<String, SocketAddr>,
    /// Every request the nodes received, in order, with the node asked.
    pub seen: Arc<Mutex<Vec<(String, Value)>>>,
    script: Arc<RwLock<Arc<Script>>>,
    nodes: BTreeMap<String, JoinHandle<()>>,
}

impl Cluster {
    /// Start one listening node per name on this machine. Until `answer` is
    /// called the nodes accept the operator and hang up without replying.
    pub async fn start(project: &str, names: &[&str]) -> Result<Self> {
        let mut listeners = vec![];
        let mut peers = BTreeMap::new();
        for name in names {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            peers.insert(name.to_string(), listener.local_addr()?);
            listeners.push((name.to_string(), listener));
        }
        let keys = tempfile::tempdir()?;
        create(&keys.path().join("keys"), project, &peers)?;
        let seen = Arc::new(Mutex::new(vec![]));
        let silent: Arc<Script> = Arc::new(|_, _| None);
        let script = Arc::new(RwLock::new(silent));
        let mut nodes = BTreeMap::new();
        for (name, listener) in listeners {
            let ticket = keys
                .path()
                .join("keys")
                .join(format!("{name}.locker-ticket"));
            let node = Transport::open(&ticket, false, None)?;
            let (script, seen, me) = (script.clone(), seen.clone(), name.clone());
            let task = tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let (node, script, seen, me) =
                        (node.clone(), script.clone(), seen.clone(), me.clone());
                    tokio::spawn(async move {
                        let _ = serve(&node, stream, &me, &script, &seen).await;
                    });
                }
            });
            nodes.insert(name, task);
        }
        Ok(Self {
            keys,
            project: project.into(),
            peers,
            seen,
            script,
            nodes,
        })
    }

    /// Decide what the nodes say from now on.
    pub fn answer(&self, script: impl Fn(&str, &Value) -> Option<Value> + Send + Sync + 'static) {
        *self.script.write().unwrap() = Arc::new(script);
    }

    pub fn operator_file(&self) -> PathBuf {
        self.keys.path().join("keys").join("operator.locker-id")
    }

    /// The operator file's contents, as a phone would hold them.
    pub fn operator(&self) -> Vec<u8> {
        std::fs::read(self.operator_file()).unwrap()
    }

    /// The membership every node starts with.
    pub fn roster(&self) -> Roster {
        let operator = Transport::from_bytes(&self.operator(), None, None).unwrap();
        (*operator.directory()).clone()
    }

    /// Stop a node. Its port then refuses connections.
    pub fn stop(&mut self, name: &str) {
        if let Some(task) = self.nodes.remove(name) {
            task.abort();
        }
    }

    /// The names the requests went to, in order.
    pub fn asked(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        seen.iter().map(|(node, _)| node.clone()).collect()
    }

    /// A follower's reply: ask the node it names.
    pub fn redirect(leader: &str) -> Value {
        json!({"Redirect":leader})
    }

    /// The leader's dashboard reply, with a membership and the view itself.
    pub fn dashboard(roster: &Roster, data: Value) -> Value {
        json!({"Dashboard":{"roster":roster,"data":data}})
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        for task in self.nodes.values() {
            task.abort();
        }
    }
}

async fn serve(
    node: &Transport,
    stream: tokio::net::TcpStream,
    me: &str,
    script: &RwLock<Arc<Script>>,
    seen: &Mutex<Vec<(String, Value)>>,
) -> Result<()> {
    let mut tls = node.server().accept(stream).await?;
    // Like a real node, answer only the operator this cluster was created with.
    ensure!(
        node.identify(tls.get_ref().1.peer_certificates())? == "operator",
        "not the operator"
    );
    let (kind, body) = wire::read(&mut tls).await?;
    ensure!(kind == wire::API, "not an operator request");
    let request: Value = serde_json::from_slice(&body)?;
    seen.lock().unwrap().push((me.to_owned(), request.clone()));
    let script = script.read().unwrap().clone();
    let reply = script(me, &request).context("no reply scripted")?;
    wire::send(&mut tls, wire::API, &serde_json::to_vec(&reply)?).await?;
    // Wait for the operator to hang up, so the reply is not cut short.
    let _ = wire::read(&mut tls).await;
    Ok(())
}

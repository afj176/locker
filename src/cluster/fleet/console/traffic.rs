//! Live edits use the same validated deployment and reviewed Raft proposal
//! as a file deployment. Only an approved file can expand listener scope.
use super::*;
use locker_core::{
    Balance,
    ingress::{Ingress, Route},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Edit {
    revision: u64,
    deployment: String,
    change: Change,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Change {
    Balance { mode: Balance },
    Rotate,
    Set { index: Option<usize>, route: Route },
    Remove { index: usize },
}
impl Edit {
    pub(super) fn resolve(self, s: &Data) -> Result<Box<Deployment>> {
        let w = &s.world;
        ensure!(
            w.index == self.revision
                && w.id == self.deployment
                && w.next.is_none()
                && w.goal.is_none()
                && !w.draining,
            "Traffic changed. Refresh before editing."
        );
        let old = &w
            .active
            .as_ref()
            .context("Deploy a project first")?
            .deployment;
        let mut cluster = old.cluster.clone();
        match self.change {
            Change::Balance { mode } => cluster.balance = mode,
            change => {
                let config = cluster
                    .ingress
                    .as_mut()
                    .context("Configure cluster.ingress in locker.toml first")?;
                let hosts = config.hosts();
                match change {
                    Change::Rotate => {
                        ensure!(
                            config.https.is_some() && !config.gateways.is_empty(),
                            "Rotation needs shared HTTPS"
                        );
                        config.tls_revision = config
                            .tls_revision
                            .checked_add(1)
                            .context("Certificate revision exhausted")?;
                    }
                    Change::Set {
                        index: Some(i),
                        route,
                    } => *config.routes.get_mut(i).context("Unknown route")? = route,
                    Change::Set { index: None, route } => config.routes.push(route),
                    Change::Remove { index } => {
                        ensure!(index < config.routes.len(), "Unknown route");
                        config.routes.remove(index);
                    }
                    Change::Balance { .. } => unreachable!(),
                }
                ensure!(
                    config.hosts() == hosts,
                    "Change domains in locker.toml and restart the gateways"
                );
            }
        }
        cluster.validate(&old.bundle.project)?;
        Ok(Box::new(Deployment {
            cluster,
            bundle: Bundle {
                project: scaling::resize(&old.bundle.project, &BTreeMap::new())?,
                files: old.bundle.files.clone(),
                bind_root: old.bundle.bind_root.clone(),
            },
        }))
    }
}
pub(crate) fn policy(c: &Cluster) -> Value {
    json!({"balance":c.balance,"ingress":c.ingress})
}
fn fingerprint(config: &Ingress) -> Result<String> {
    Ok(digest(&serde_json::to_vec(config)?))
}
pub(in super::super) fn attach(s: &Data, view: &mut Value) -> Result<()> {
    let mut data: Value = serde_json::from_str(&scaling::report(s, true)?)?;
    if !data["ingress"].is_null() {
        let c: Ingress = serde_json::from_value(data["ingress"].clone())?;
        data["fingerprint"] = fingerprint(&c)?.into();
    }
    view["traffic"] = data;
    Ok(())
}

// This process owns only the sockets that Desktop reviewed. EOF on the
// control pipe tears them down even if Desktop exits unexpectedly.
pub(super) async fn serve(
    t: Arc<Transport>,
    file: &Path,
    expected: &str,
    member: Option<String>,
) -> Result<()> {
    use std::io::{Read, Write};
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = std::io::stdin().read(&mut [0; 1]);
        let _ = tx.send(());
    });
    let mut closed = rx;
    let mut run = std::pin::pin!(async {
        let mut leader = None;
        let initial = query(&t, &Request::Status, &mut leader).await?;
        let config = match &initial {
            Reply::Status {
                ingress: Some(plan),
                pending: false,
                ..
            } => plan.config.clone(),
            _ => bail!("Wait for an active ingress deployment"),
        };
        ensure!(
            fingerprint(&config)? == expected,
            "Gateway configuration changed. Review it again."
        );
        ensure!(
            config.gateways.is_empty() == member.is_none(),
            "Choose the configured gateway"
        );
        let g = gateway::start(t.clone(), &config, initial, file, member).await?;
        writeln!(std::io::stdout().lock(), "READY")?;
        loop {
            tokio::time::sleep(Duration::from_millis(400)).await;
            if let Ok(Reply::Status { ingress, .. }) =
                query(&t, &Request::Status, &mut leader).await
            {
                ensure!(
                    ingress.as_ref().is_some_and(|p| g.compatible(&p.config)),
                    "Ingress scope changed. Review and restart the gateway."
                );
                g.install(ingress);
            }
        }
    });
    std::future::poll_fn(|cx| {
        if std::pin::Pin::new(&mut closed).poll(cx).is_ready() {
            return std::task::Poll::Ready(Ok(()));
        }
        run.as_mut().poll(cx)
    })
    .await
}

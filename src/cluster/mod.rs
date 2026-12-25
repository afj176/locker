//! One manager per active project. The scheduler owns desired state. Ingress
//! and worker heartbeats run independently of image pulls and updates.
mod control;
pub(crate) mod fleet;
mod ingress;
mod lease;
#[cfg(test)]
mod tests;
use anyhow::{Result, bail, ensure};
pub(crate) use control::{active, deploy, manage, serve};
use ingress::Ingress;
use lease::Lease;
use locker_core::{Bundle, Cluster, Project, Service};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

fn random(buf: &mut [u8]) -> Result<()> {
    SystemRandom::new()
        .fill(buf)
        .map_err(|_| anyhow::anyhow!("no system randomness"))
}

#[derive(Serialize, Deserialize)]
struct Deployment {
    bundle: Bundle,
    cluster: Cluster,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
struct Slot {
    service: String,
    number: u16,
}

type Live = BTreeMap<Slot, Arc<Lease>>;
type Placement = BTreeMap<Slot, String>;

impl Deployment {
    fn ports(&self) -> BTreeSet<u16> {
        self.bundle
            .project
            .workload()
            .services
            .values()
            .flat_map(|s| s.ports.iter().map(|p| p.host))
            .collect()
    }

    fn replica(&self, slot: &Slot) -> Service {
        let mut spec = self.bundle.project.workload().services[&slot.service].clone();
        // The fleet controller admits dependencies before starting consumers.
        // A worker receives one replica, with no local dependency graph.
        spec.after.clear();
        spec.wait_healthy.clear();
        spec.replicas = 1;
        spec.rolling = spec.volumes.is_empty();
        if !spec.isolated {
            spec.networks.entry("default".into()).or_default();
        }
        spec
    }

    fn unchanged(&self, previous: &Self, slot: &Slot) -> bool {
        if self.cluster.global.contains(&slot.service)
            != previous.cluster.global.contains(&slot.service)
        {
            return false;
        }
        let service = self.replica(slot);
        previous
            .bundle
            .project
            .workload()
            .services
            .contains_key(&slot.service)
            && service == previous.replica(slot)
            && service
                .files
                .iter()
                .all(|f| self.bundle.files.get(f) == previous.bundle.files.get(f))
    }
}

fn port_owners(project: &Project) -> BTreeMap<u16, &str> {
    project
        .workload()
        .services
        .iter()
        .flat_map(|(n, s)| s.ports.iter().map(|p| (p.host, n.as_str())))
        .collect()
}

fn slots(project: &Project) -> impl Iterator<Item = Slot> + '_ {
    project.workload().services.iter().flat_map(|(name, s)| {
        (1..=s.replicas).map(move |number| Slot {
            service: name.clone(),
            number,
        })
    })
}

// Keep live slots before assigning new ones. Prefer spreading each service,
// then the lowest total load. BTreeMap order breaks ties reproducibly.
fn place(
    project: &Project,
    cluster: &Cluster,
    current: &Placement,
    unavailable: &BTreeSet<String>,
) -> Placement {
    let mut result = Placement::new();
    let mut load = BTreeMap::<String, u16>::new();
    for slot in slots(project) {
        if let Some(node) = current.get(&slot)
            && let Some(cap) = cluster.nodes.get(node)
            && load.get(node).copied().unwrap_or(0) < *cap
        {
            *load.entry(node.clone()).or_default() += 1;
            result.insert(slot, node.clone());
        }
    }
    for slot in slots(project) {
        if result.contains_key(&slot) {
            continue;
        }
        let candidate = cluster
            .nodes
            .iter()
            .filter(|(node, cap)| {
                !unavailable.contains(*node) && load.get(*node).copied().unwrap_or(0) < **cap
            })
            .min_by_key(|(node, _)| {
                (
                    result
                        .iter()
                        .filter(|(s, n)| s.service == slot.service && n == node)
                        .count(),
                    load.get(*node).copied().unwrap_or(0),
                )
            });
        if let Some((node, _)) = candidate {
            *load.entry(node.clone()).or_default() += 1;
            result.insert(slot, node.clone());
        }
    }
    result
}

#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    slot: Slot,
    node: String,
    action: &'static str,
    ports: Vec<u16>,
}

fn report(name: &str, rows: &[Row], json: bool) -> Result<String> {
    if json {
        return Ok(serde_json::to_string_pretty(
            &serde_json::json!({"project":name, "replicas":rows}),
        )?);
    }
    let mut summary = format!(
        "Locker / {name}   cluster\nREPLICA               NODE              STATUS       LISTEN"
    );
    for row in rows {
        let id = format!("{}-{}", row.slot.service, row.slot.number);
        let ports = row
            .ports
            .iter()
            .map(|p| format!("127.0.0.1:{p}"))
            .collect::<Vec<_>>()
            .join(", ");
        summary.push_str(&format!(
            "\n{id:<21} {:<17} {:<12} {ports}",
            row.node, row.action
        ));
    }
    Ok(summary)
}

pub(crate) fn plan(project: &Project, cluster: &Cluster, json: bool) -> Result<u8> {
    if !cluster.peers.is_empty() {
        return fleet::plan(project, cluster, json);
    }
    let dest = place(project, cluster, &Placement::new(), &BTreeSet::new());
    let rows = dest
        .into_iter()
        .map(|(slot, node)| Row {
            ports: project.workload().services[&slot.service]
                .ports
                .iter()
                .map(|p| p.host)
                .collect(),
            slot,
            node,
            action: "place",
        })
        .collect::<Vec<_>>();
    println!("{}", report(project.name(), &rows, json)?);
    Ok(0)
}

struct Manager {
    desired: Option<Deployment>,
    live: Live,
    ingress: Ingress,
    retry: BTreeMap<String, Instant>,
    last_error: Option<String>,
}

impl Manager {
    fn new() -> Result<Self> {
        Ok(Self {
            desired: None,
            live: Live::new(),
            ingress: Ingress::new()?,
            retry: BTreeMap::new(),
            last_error: None,
        })
    }

    fn placement(&self, d: &Deployment) -> Placement {
        let keep = self
            .live
            .iter()
            .filter(|(_, l)| !l.endpoint.lost())
            .map(|(k, l)| (k.clone(), l.node.clone()))
            .collect();
        let unavailable = self
            .retry
            .iter()
            .filter(|(_, at)| **at > Instant::now())
            .map(|(n, _)| n.clone())
            .collect();
        place(&d.bundle.project, &d.cluster, &keep, &unavailable)
    }

    fn action(&self, d: &Deployment, slot: &Slot, node: &str) -> &'static str {
        match self.live.get(slot) {
            None => "create",
            Some(l) if l.node != node || !l.endpoint.ready() => "replace",
            Some(_)
                if self
                    .desired
                    .as_ref()
                    .is_some_and(|old| d.unchanged(old, slot)) =>
            {
                "keep"
            }
            Some(_) => "roll",
        }
    }

    fn describe(&self, d: &Deployment, preview: bool, json: bool) -> Result<String> {
        let dest = self.placement(d);
        let project = &d.bundle.project;
        let mut rows = Vec::new();
        for slot in slots(project) {
            let ports = project.workload().services[&slot.service]
                .ports
                .iter()
                .map(|p| p.host)
                .collect();
            let (node, action) = if preview {
                dest.get(&slot)
                    .map(|n| (n.clone(), self.action(d, &slot, n)))
            } else {
                self.live.get(&slot).map(|l| {
                    (
                        l.node.clone(),
                        if l.endpoint.ready() {
                            "ready"
                        } else {
                            "unready"
                        },
                    )
                })
            }
            .unwrap_or(("-".into(), "pending"));
            rows.push(Row {
                slot,
                node,
                action,
                ports,
            });
        }
        if preview {
            for (slot, l) in &self.live {
                if !rows.iter().any(|r| r.slot == *slot) {
                    rows.push(Row {
                        slot: slot.clone(),
                        node: l.node.clone(),
                        action: "remove",
                        ports: vec![],
                    });
                }
            }
        }
        let mut out = report(project.name(), &rows, json)?;
        if !preview && let Some(error) = &self.last_error {
            out.push_str(&format!("\nRecovery pending. {error}"));
        }
        Ok(out)
    }

    fn apply(&mut self, next: Deployment) -> Result<String> {
        let ports = next.ports();
        self.ingress.reserve(&ports)?;
        let mut staged = self.live.clone();
        let result = self.roll(&next, &mut staged);
        if let Err(err) = result {
            self.ingress.publish(&self.live);
            self.ingress.retain(
                &self
                    .desired
                    .as_ref()
                    .map(Deployment::ports)
                    .unwrap_or_default(),
            );
            retire(staged);
            return Err(err.context("deployment failed, previous routes retained"));
        }
        self.ingress.publish(&staged);
        self.ingress.retain(&ports);
        self.last_error = None;
        let status = self.describe_changes(&next, &staged)?;
        self.desired = Some(next);
        retire(std::mem::replace(&mut self.live, staged));
        Ok(status)
    }

    fn describe_changes(&self, d: &Deployment, staged: &Live) -> Result<String> {
        let mut changes = Vec::new();
        for (slot, l) in staged {
            changes.push(Row {
                slot: slot.clone(),
                node: l.node.clone(),
                action: self.action(d, slot, &l.node),
                ports: l.endpoint.ports.keys().copied().collect(),
            });
        }
        report(d.bundle.project.name(), &changes, false)
    }

    fn roll(&mut self, d: &Deployment, staged: &mut Live) -> Result<()> {
        let project = &d.bundle.project;
        let keys: BTreeSet<_> = slots(project).collect();
        // Transferring a port between services must be an atomic cutover.
        // Never blend traffic for different applications in a single pool.
        let incremental = self.desired.as_ref().is_none_or(|old| {
            let owners = port_owners(&old.bundle.project);
            port_owners(project)
                .iter()
                .all(|(p, s)| owners.get(p).is_none_or(|prior| prior == s))
        });
        let mut dest = self.placement(d);
        for slot in &keys {
            loop {
                let Some(node) = dest.get(slot).cloned() else {
                    bail!("no available node for {}-{}", slot.service, slot.number);
                };
                if self.action(d, slot, &node) == "keep" {
                    break;
                }
                match Lease::launch(d, slot, &node) {
                    Ok(lease) => {
                        staged.insert(slot.clone(), Arc::new(lease));
                        if incremental {
                            self.ingress.publish(staged);
                        }
                        break;
                    }
                    Err(e) if e.is::<lease::Unreachable>() => {
                        self.defer(&node);
                        let held = dest
                            .iter()
                            .filter(|(_, n)| **n != node)
                            .map(|(k, n)| (k.clone(), n.clone()))
                            .collect();
                        dest = place(
                            project,
                            &d.cluster,
                            &held,
                            &self.retry.keys().cloned().collect(),
                        );
                        if !dest.contains_key(slot) {
                            return Err(e);
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        staged.retain(|k, _| keys.contains(k));
        ensure!(
            staged.values().all(|l| l.endpoint.ready()),
            "a replica lost readiness during rollout"
        );
        Ok(())
    }

    fn defer(&mut self, node: &str) {
        self.retry
            .insert(node.into(), Instant::now() + Duration::from_secs(10));
    }

    fn repair(&mut self) {
        self.retry.retain(|_, at| *at > Instant::now());
        let failed: Vec<_> = self
            .live
            .iter()
            .filter(|(_, l)| l.endpoint.lost())
            .map(|(k, l)| (k.clone(), l.node.clone()))
            .collect();
        if !failed.is_empty() {
            for (slot, node) in failed {
                self.defer(&node);
                self.live.remove(&slot);
            }
            self.ingress.publish(&self.live);
        }
        let Some(d) = &self.desired else {
            return;
        };
        if self.live.len() == d.bundle.project.services().len() {
            self.last_error = None;
            return;
        }
        let Some((slot, node)) = self
            .placement(d)
            .into_iter()
            .find(|(k, _)| !self.live.contains_key(k))
        else {
            self.last_error = Some("waiting for an available node with a spare slot".into());
            return;
        };
        match Lease::launch(d, &slot, &node) {
            Ok(l) => {
                self.live.insert(slot, Arc::new(l));
                self.ingress.publish(&self.live);
                self.last_error = None;
            }
            Err(e) => {
                self.defer(&node);
                self.last_error = Some(format!("{e:#}"));
            }
        }
    }

    fn stop(&mut self) {
        self.ingress.publish(&Live::new());
        self.ingress.retain(&BTreeSet::new());
        retire(std::mem::take(&mut self.live));
    }
}

// Unchanged leases also have a reference in the new generation. Retired
// endpoints have one owner plus the connections which still need to drain.
fn retire(mut old: Live) {
    old.retain(|_, l| Arc::strong_count(l) == 1);
    let start = Instant::now();
    while old.values().any(|l| Arc::strong_count(&l.endpoint) > 1)
        && start.elapsed() < Duration::from_secs(10)
    {
        thread::sleep(Duration::from_millis(25));
    }
    for lease in old.values() {
        lease.signal();
    }
    drop(old);
}

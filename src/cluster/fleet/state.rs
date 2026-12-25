//! Only committed Raft entries may change assignments or traffic promotion.
//! The old revision stays live until the last step commits.
use super::super::lease::Lease;
use super::schedule::Budget;
use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Task {
    pub slot: Slot,
    pub node: String,
    pub key: String,
    pub volume: Option<(String, usize)>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Revision {
    pub deployment: Arc<Deployment>,
    pub tasks: Vec<Task>,
    owners: BTreeMap<u16, String>,
}
impl Revision {
    fn new(deployment: Arc<Deployment>, placements: Vec<(Slot, String)>) -> Result<Self> {
        let p = &deployment.bundle.project;
        let count = placements.len();
        let mut placement: Placement = placements.into_iter().collect();
        ensure!(
            count == placement.len() && count <= 64,
            "duplicate or excessive assignments"
        );
        let global = &deployment.cluster.global;
        let mut owners_per_service = BTreeSet::new();
        let mut desired = slots(p)
            .filter(|s| !global.contains(&s.service))
            .collect::<Vec<_>>();
        for (slot, node) in &placement {
            if global.contains(&slot.service) {
                ensure!(
                    deployment.cluster.nodes.contains_key(node)
                        && (1..=64).contains(&slot.number)
                        && owners_per_service.insert((&slot.service, node)),
                    "invalid global assignment"
                );
                desired.push(slot.clone());
            }
        }
        let ports: BTreeMap<_, _> = p
            .workload()
            .services
            .iter()
            .filter(|(_, s)| !s.ports.is_empty())
            .map(|(k, s)| (k, &s.ports))
            .collect();
        let mut tasks = Vec::new();
        for slot in desired {
            let service = deployment.replica(&slot);
            let files: BTreeMap<_, _> = service
                .files
                .iter()
                .map(|name| (name, &deployment.bundle.files[name]))
                .collect();
            let node = placement.remove(&slot).context("missing assignment")?;
            let key = if global.contains(&slot.service) {
                digest(&serde_json::to_vec(&(
                    "global", &node, &slot, &service, &files, &ports,
                ))?)
            } else {
                digest(&serde_json::to_vec(&(&slot, &service, &files, &ports))?)
            };
            let volume = service.volumes.first().map(|v| {
                (
                    v.name.clone(),
                    deployment.cluster.storage[&v.name] as usize * 1024,
                )
            });
            tasks.push(Task {
                slot,
                key,
                node,
                volume,
            });
        }
        ensure!(placement.is_empty(), "unknown assignment");
        // Dependencies precede consumers even when the scheduler places the
        // most constrained services first.
        tasks.sort_by_key(|t| {
            p.waves()
                .iter()
                .position(|wave| wave.iter().any(|n| p.logical(n) == t.slot.service))
        });
        let owners = super::super::port_owners(p)
            .into_iter()
            .map(|(p, n)| (p, n.to_owned()))
            .collect();
        Ok(Self {
            owners,
            deployment,
            tasks,
        })
    }
    pub fn placement(&self) -> Placement {
        self.tasks
            .iter()
            .map(|t| (t.slot.clone(), t.node.clone()))
            .collect()
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum Change {
    Resize(String, Box<Deployment>, membership::Additions),
    Rebalance(Vec<(Slot, String)>),
    Finish,
    Begin(String, Box<Deployment>, Vec<(Slot, String)>),
    Promote,
    Rollback(String),
    Repair(Vec<(Slot, String)>),
    Scale(String, u16, Vec<(Slot, String)>),
    Down(String),
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct World {
    #[serde(default)]
    pub ledger: Arc<coordination::Ledger>,
    #[serde(default)]
    pub policy: locker_core::StoragePolicy,
    #[serde(default)]
    pub storage_order: Vec<String>,
    #[serde(default)]
    pub storage_caps: BTreeMap<String, u64>,
    // Preserve only the volume limits and retention after down, never the
    // project bundle, secrets or operator's backup path.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub retained_limits: BTreeMap<String, (u32, usize)>,
    #[serde(default)]
    pub scrub_request: u64,
    // One outstanding mutation per single-writer mount. Keep only its last
    // durable receipt, including across log compaction and a leader change.
    #[serde(default)]
    pub receipts: BTreeMap<String, String>,
    #[serde(default)]
    pub gc: u64,
    pub goal: Option<(Arc<Deployment>, membership::Additions)>,
    pub draining: bool,
    pub active: Option<Revision>,
    pub next: Option<Revision>,
    pub promoted: usize,
    pub id: String,
    pub error: Option<String>,
    pub index: u64,
    // Storage entries advance applied without invalidating rollout readiness.
    pub applied: u64,
}
impl World {
    // A replacement takes exclusive write authority before it starts.
    // Old open handles cannot write once that handoff commits.
    pub fn writer(&self, name: &str) -> Option<&Task> {
        self.next
            .iter()
            .flat_map(|r| r.tasks.iter().take(self.promoted + 1))
            .chain(self.active.iter().flat_map(|r| r.tasks.iter()))
            .find(|t| t.volume.as_ref().is_some_and(|(n, _)| n == name))
    }
    fn stage(&mut self, mut revision: Revision) {
        for task in &mut revision.tasks {
            if let Some((name, _)) = &task.volume {
                if let Some(prev) = self.writer(name)
                    && prev.node == task.node
                    && prev.key.split('.').next() == Some(&task.key)
                    && prev.volume == task.volume
                    && self.policy.batch_kib == revision.deployment.cluster.storage_policy.batch_kib
                {
                    task.key.clone_from(&prev.key);
                } else {
                    task.key = format!("{}.{}", task.key, self.applied + 1);
                }
            }
        }
        // A label filter can match no members. There is then nothing to promote.
        if revision.tasks.is_empty() {
            self.active = Some(revision);
            self.next = None;
        } else {
            self.next = Some(revision);
        }
    }
    pub fn apply(&mut self, change: Change) -> Result<()> {
        match change {
            Change::Resize(id, d, additions) => {
                self.id = id;
                self.goal = Some((Arc::from(d), additions));
                self.error = None;
            }
            Change::Rebalance(placement) => {
                let target = if let Some((d, _)) = self.goal.take() {
                    self.draining = true;
                    d
                } else {
                    self.active
                        .as_ref()
                        .context("no active workload")?
                        .deployment
                        .clone()
                };
                self.stage(Revision::new(target, placement)?);
                self.promoted = 0;
                self.error = None;
            }
            Change::Finish => self.draining = false,
            Change::Begin(id, d, placement) => {
                self.goal = None;
                self.stage(Revision::new(Arc::from(d), placement)?);
                self.id = id;
                self.promoted = 0;
                self.error = None;
            }
            Change::Promote => {
                self.promoted += 1;
                if self.promoted == self.next.as_ref().context("missing release")?.tasks.len() {
                    self.active = self.next.take();
                    self.promoted = 0;
                }
            }
            Change::Rollback(reason) => {
                self.goal = None;
                self.draining = false;
                self.error = Some(reason);
                if let Some(r) = &mut self.active {
                    for t in &mut r.tasks {
                        if t.volume.is_some() {
                            t.key = format!(
                                "{}.{}",
                                t.key.split('.').next().unwrap(),
                                self.applied + 1
                            );
                        }
                    }
                }
                self.next = None;
                self.promoted = 0;
            }
            Change::Scale(name, count, placements) => {
                let current = &self
                    .active
                    .as_ref()
                    .context("no workload to scale")?
                    .deployment;
                let next = scaling::scaled(current, &name, count)?;
                self.stage(Revision::new(Arc::new(next), placements)?);
                self.promoted = 0;
            }
            Change::Repair(placements) => {
                let map: Placement = placements.into_iter().collect();
                if let Some(active) = &mut self.active {
                    let global = &active.deployment.cluster.global;
                    active
                        .tasks
                        .retain(|t| !global.contains(&t.slot.service) || map.contains_key(&t.slot));
                    for t in &mut active.tasks {
                        let node = map.get(&t.slot).context("missing repair assignment")?;
                        ensure!(
                            !global.contains(&t.slot.service) || node == &t.node,
                            "cannot move a global task"
                        );
                        if t.node != *node && t.volume.is_some() {
                            t.key = format!(
                                "{}.{}",
                                t.key.split('.').next().unwrap(),
                                self.applied + 1
                            );
                        }
                        t.node.clone_from(node);
                    }
                }
            }
            Change::Down(id) => {
                if let Some(active) = &self.active {
                    let c = &active.deployment.cluster;
                    for (name, capacity) in &c.storage {
                        self.retained_limits.insert(
                            name.clone(),
                            (*capacity, c.protection.get(name).map_or(3, |p| p.keep)),
                        );
                    }
                }
                *self = Self {
                    retained_limits: std::mem::take(&mut self.retained_limits),
                    ledger: std::mem::take(&mut self.ledger),
                    gc: self.gc,
                    policy: self.policy,
                    storage_order: std::mem::take(&mut self.storage_order),
                    storage_caps: std::mem::take(&mut self.storage_caps),
                    scrub_request: self.scrub_request,
                    id,
                    ..Self::default()
                };
            }
        }
        Ok(())
    }
    // A departing voter can still have a valid certificate and stale
    // readiness reports after its last link closes. Fence ingress using the
    // committed target before removing it from the trust directory.
    pub fn leaving(&self, node: &str) -> bool {
        self.draining
            && self.next.is_none()
            && self
                .active
                .as_ref()
                .is_some_and(|r| !r.deployment.cluster.peers.contains_key(node))
    }
    pub fn ports(&self) -> BTreeSet<u16> {
        self.active
            .iter()
            .chain(&self.next)
            .flat_map(|r| r.deployment.ports())
            .collect()
    }
    pub fn wanted(&self, node: &str) -> BTreeMap<String, (Arc<Deployment>, Slot)> {
        let mut out = BTreeMap::new();
        // A global replacement is stop-first on its node. Keep the other
        // nodes on the previous revision until each one's turn arrives.
        let replacing: BTreeSet<_> = self
            .next
            .iter()
            .flat_map(|r| {
                r.tasks
                    .iter()
                    .take(self.promoted + 1)
                    .filter(|t| {
                        t.node == node && r.deployment.cluster.global.contains(&t.slot.service)
                    })
                    .map(|t| t.slot.service.as_str())
            })
            .collect();
        for (rev, count, previous) in self
            .active
            .iter()
            .map(|r| (r, r.tasks.len(), true))
            .chain(self.next.iter().map(|r| (r, self.promoted + 1, false)))
        {
            for t in rev.tasks.iter().take(count).filter(|t| t.node == node) {
                if previous && replacing.contains(t.slot.service.as_str()) {
                    continue;
                }
                if let Some((n, _)) = &t.volume
                    && !self
                        .writer(n)
                        .is_some_and(|p| p.key == t.key && p.node == node)
                {
                    continue;
                }
                out.insert(t.key.clone(), (rev.deployment.clone(), t.slot.clone()));
            }
        }
        out
    }
    pub fn routes(&self, port: u16) -> Vec<Task> {
        let mut tasks = BTreeMap::new();
        let old = self.active.as_ref().and_then(|r| r.owners.get(&port));
        if let Some(r) = &self.active {
            for t in &r.tasks {
                if Some(&t.slot.service) == old {
                    tasks.insert(t.slot.clone(), t.clone());
                }
            }
        }
        if let Some(r) = &self.next {
            let new = r.owners.get(&port);
            if old.is_none() || old == new {
                for t in r.tasks.iter().take(self.promoted) {
                    if Some(&t.slot.service) == new {
                        tasks.insert(t.slot.clone(), t.clone());
                    }
                }
            }
        }
        tasks.into_values().collect()
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Health {
    pub budget: Budget,
    pub ready: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub traffic: BTreeMap<String, traffic::Sample>,
    #[serde(default)]
    pub warm: BTreeSet<String>,
    #[serde(default)]
    pub low_headroom: bool,
    // The leader's suggestions are keyed by committed writer assignment.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub standby_plan: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub promoted: BTreeSet<String>,
    pub failed: BTreeMap<String, String>,
    pub binding_error: Option<String>,
    pub applied: u64,
    #[serde(default)]
    pub synced: u64,
    #[serde(default)]
    pub storage: maintenance::Sample,
    #[serde(default)]
    pub retiring: bool,
}

#[derive(Default)]
pub(super) struct Data {
    #[cfg(test)]
    pub partition: BTreeSet<String>,
    #[cfg(test)]
    pub drop_reply: bool,
    pub world: World,
    pub disks: disk::Pool,
    pub depot: Option<Arc<blocks::Depot>>,
    pub snapshots: BTreeMap<String, Vec<locker_core::storage::Tree>>,
    pub last_storage: u64,
    pub verified: u64,
    // Local only. An inspection can cover concurrent commits only when
    // every intervening change had all its blocks durably verified here.
    pub last_gap: u64,
    pub verified_since: u64,
    // Missing digests in commit order, only above a clean, verified base.
    // A local receipt may trail the metadata when a spare wins a write.
    pub late_pages: Vec<(u64, String)>,
    pub clean_epoch: u64,
    pub maintenance: maintenance::Sample,
    pub last_write: Option<Instant>,
    pub write_spike: Option<Instant>,
    // Routing hint only. A fresh report restores normal priority.
    pub slow_pushes: BTreeMap<String, blocks::SlowPush>,
    pub ingress: Arc<()>,
    pub upgrading: bool,
    pub meter: traffic::Meter,
    pub publications: BTreeMap<u16, u16>,
    pub stats: BTreeMap<String, (Instant, Health)>,
    pub links: BTreeMap<String, wire::Contact>,
    pub headroom: detector::Headroom,
    pub local: BTreeMap<String, Arc<Lease>>,
    pub leader: Option<String>,
    pub term: u64,
}
impl Data {
    pub fn failover(&self) -> Duration {
        Duration::from_millis(self.world.policy.failover_ms)
    }
    pub fn health(&self, name: &str) -> Option<&Health> {
        self.stats
            .get(name)
            .filter(|(seen, _)| seen.elapsed() < self.expiry(name))
            .map(|(_, h)| h)
    }
    pub fn ready(&self, t: &Task) -> bool {
        self.health(&t.node)
            .is_some_and(|h| h.ready.contains(&t.key))
    }
    #[cfg(test)]
    pub fn capacities(&self) -> BTreeMap<String, Budget> {
        self.stats
            .keys()
            .filter_map(|n| Some((n.clone(), self.health(n)?.budget)))
            .collect()
    }
}
pub(super) type Shared = Arc<std::sync::RwLock<Data>>;

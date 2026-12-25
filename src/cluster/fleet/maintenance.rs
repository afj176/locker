//! Replica maintenance runs outside the Raft loop. Reports travel over
//! existing authenticated health links. Only a committed sweep may drop data.
use super::*;
use blocks::Depot;
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) const SCRUB: &[u8] = b"storage-scrub-v1";
const MIB: u64 = 1024 * 1024;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Sample {
    pub packs: u64,
    pub blocks: u64,
    pub stored_bytes: u64,
    pub filesystem_free_mib: Option<u64>,
    pub capacity_mib: Option<u64>,
    pub pressure_events: u64,
    pub peak_mib: u64,
    pub sweeps: u64,
    pub sweep_errors: u64,
    pub sweep_failed: bool,
    pub reclaimed_bytes: u64,
    pub sent_bytes: u64,
    pub written_bytes: u64,
    pub faults: u64,
    pub checked: u64,
    pub verified_commits: u64,
    pub repairs: u64,
    pub copied_blocks: u64,
    pub copied_bytes: u64,
    pub scrub_runs: u64,
    pub adaptive_batches: u64,
    pub scan_batch: usize,
    pub repairing: bool,
    pub repair_batches: u64,
    pub repair_wait_ms: u64,
    pub write_hedges: u64,
    pub confirmed_retries: u64,
    pub write_ewma_us: u64,
    pub slow_writes: bool,
    pub recovery_rate_mib: u32,
    pub recovery_priority: recovery::Priority,
    pub priority_changes: u64,
    pub limited_batches: u64,
    pub urgent_batches: u64,
    pub scrubbed_through: u64,
    pub last_scrub_unix: Option<u64>,
    pub scanning: bool,
    pub scan_total: u64,
    pub scan_done: u64,
    pub unresolved: u64,
    pub last_error: Option<String>,
}

impl state::Data {
    // A failed foreground read revokes a previous verification immediately,
    // even if the next scheduled pass isn't due yet.
    pub fn synced(&self) -> u64 {
        let Some(db) = &self.depot else {
            return self.verified;
        };
        let mut through = self.verified;
        if through != 0 && !self.late_pages.is_empty() {
            through = self
                .late_pages
                .iter()
                .find(|(_, id)| !db.known(id))
                .map_or(self.last_storage, |(index, _)| index - 1);
        }
        if db.faults.load(Ordering::Acquire) == self.clean_epoch {
            through
        } else {
            0
        }
    }

    // Track only missing digests, never payloads. If the base was already
    // incomplete or the bounded list overflows, defer to the ordinary scan.
    pub fn track_patch(
        &mut self,
        index: u64,
        pages: &[locker_core::storage::Page],
        current: bool,
    ) -> bool {
        const MAX_LATE_PAGES: usize = 256;
        let Some(db) = &self.depot else { return false };
        let mut complete = true;
        for (id, _) in pages {
            if db.known(id) {
                continue;
            }
            if !current && self.late_pages.is_empty() {
                return false;
            }
            if self.late_pages.len() == MAX_LATE_PAGES {
                self.late_pages.clear();
                return false;
            }
            self.late_pages.push((index, id.clone()));
            complete = false;
        }
        complete
    }

    pub fn finish_inspection(&mut self, index: u64) {
        let through = self.synced();
        if through == 0
            || (through < self.last_gap && (self.late_pages.is_empty() || through < index))
        {
            self.verified_since = index;
        }
        if self.last_gap <= index {
            self.verified = index.max(self.last_storage);
            self.late_pages.clear();
        } else {
            // An older scrub must not roll back receipts that arrived
            // while the scrub was checking its original page set.
            self.verified = index.max(through);
            self.late_pages.retain(|(i, _)| *i > self.verified);
        }
    }

    pub fn record_health(&mut self, name: &str, mut h: state::Health) {
        let p = self.world.policy;
        let b = &mut h.budget;
        let previous = self.stats.get(name).map(|(_, h)| &h.budget);
        let old = previous.is_some_and(|b| b.pressure);
        h.synced = self.synced();
        let m = &mut self.maintenance;
        m.slow_writes = self
            .write_spike
            .is_some_and(|at| at.elapsed() < Duration::from_millis(650));
        m.filesystem_free_mib = b.disk_mib;
        m.capacity_mib = self.world.storage_caps.get(name).copied();
        let used = m.stored_bytes.div_ceil(MIB);
        if let (Some(cap), Some(free)) = (m.capacity_mib, b.disk_mib) {
            b.disk_mib = Some(free.min(cap.saturating_sub(used)));
        }
        // Releasing a replica must not by itself make the node eligible to
        // pull the exact same bytes straight back.
        let threshold = if old {
            p.resume_free_mib
                .unwrap_or_else(|| p.min_free_mib.saturating_add((p.min_free_mib / 10).max(1)))
                .saturating_add(m.peak_mib.saturating_sub(used))
        } else {
            p.min_free_mib
        };
        // A worker may report before the depot opens. Until its first disk
        // sample it is ineligible, but has not crossed a pressure threshold.
        let lost = old || previous.is_some_and(|b| b.disk_mib.is_some());
        b.pressure = p.min_free_mib > 0 && b.disk_mib.map_or(lost, |v| v < threshold);
        if b.pressure {
            if !old {
                m.pressure_events += 1;
            }
            m.peak_mib = m.peak_mib.max(used);
        } else {
            m.peak_mib = 0;
        }
        if let Some(db) = &self.depot {
            m.sweeps = db.sweeps.load(Ordering::Relaxed);
            m.sweep_errors = db.sweep_errors.load(Ordering::Relaxed);
            m.sweep_failed = db.sweep_failed.load(Ordering::Relaxed);
            m.reclaimed_bytes = db.reclaimed.load(Ordering::Relaxed);
            m.sent_bytes = db.sent.load(Ordering::Relaxed);
            m.written_bytes = db.writes.load(Ordering::Relaxed);
            m.faults = db.faults.load(Ordering::Acquire);
        }
        h.low_headroom = self
            .headroom
            .forecast(Instant::now(), b.disk_mib, p.min_free_mib);
        h.storage = m.clone();
        self.slow_pushes.remove(name);
        self.stats.insert(name.to_owned(), (Instant::now(), h));
    }
}

pub(super) fn pressure(s: &state::Data, roster: &membership::Roster) -> Vec<String> {
    roster
        .voters()
        .filter(|n| s.health(n).is_some_and(|h| h.budget.pressure))
        .cloned()
        .collect()
}

pub(super) fn targets(s: &state::Data, roster: &membership::Roster) -> Vec<String> {
    let mut order = locality::ranked(&s.world, roster);
    order.retain(|n| s.health(n).is_some() && locality::allowed(s, n));
    order.truncate(s.world.policy.replicas.unwrap_or(usize::MAX));
    order
}

// Snapshot the operator's question once. Network probes run independently
// of the Raft loop and cannot advance the requested version mid-report.
pub(super) struct View {
    roster: Arc<membership::Roster>,
    cut: u64,
    term: u64,
    storage: u64,
    policy: locker_core::StoragePolicy,
    gc: u64,
    request: u64,
    owners: Vec<String>,
    samples: BTreeMap<String, state::Health>,
    volumes: BTreeMap<String, serde_json::Value>,
    observations: BTreeMap<String, serde_json::Value>,
    summary: String,
}

impl state::Data {
    pub fn proof(&self, cut: u64) -> (u64, Sample) {
        let index = self.synced();
        // A later verification of different contents cannot retroactively
        // certify an earlier version that included a gap.
        let through = if self.world.applied < cut || self.verified_since > cut {
            0
        } else {
            index.min(cut)
        };
        (through, self.maintenance.clone())
    }
}

// The sender can acknowledge a spare before the preferred owner's pack
// sync finishes. Wait under the same deadline as the Raft notification.
// The cut stays pinned and no state lock spans an await.
pub(super) async fn inspect(t: &Transport, shared: &state::Shared, cut: u64) -> (u64, Sample) {
    let until = Instant::now() + Duration::from_millis(120);
    loop {
        {
            let s = shared.read().unwrap();
            let pending = s.world.applied < cut
                || (!s.late_pages.is_empty()
                    && s.synced() < cut.min(s.last_storage)
                    && blocks::owner(t, &s, true));
            if !pending || Instant::now() >= until {
                return s.proof(cut);
            }
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

impl View {
    pub fn capture(s: &state::Data, t: &Transport) -> Self {
        let roster = t.directory();
        let cut = s.world.applied;
        let mut samples = BTreeMap::new();
        for name in roster.members.keys() {
            if let Some(h) = s.health(name) {
                let mut sample = h.clone();
                if name == &t.id.name {
                    (sample.synced, sample.storage) = s.proof(cut);
                } else {
                    // A stale heartbeat must never stand in for a failed probe.
                    sample.synced = 0;
                }
                samples.insert(name.clone(), sample);
            }
        }
        let mut lines = String::new();
        let mut volumes = BTreeMap::new();
        for (name, tree) in &s.disks {
            let task = s.world.writer(name);
            let writer = task.map(|t| &t.node);
            let epoch = task
                .and_then(|t| t.key.rsplit_once('.'))
                .and_then(|(_, n)| n.parse::<u64>().ok());
            let snapshots = s.snapshots.get(name).map_or(0, Vec::len);
            let warm: Vec<_> = roster
                .voters()
                .filter(|n| {
                    task.is_some_and(|w| {
                        **n != w.node && s.health(n).is_some_and(|h| h.warm.contains(&w.key))
                    })
                })
                .collect();
            let promoted = task.is_some_and(|w| {
                s.health(&w.node)
                    .is_some_and(|h| h.promoted.contains(&w.key))
            });
            volumes.insert(name.clone(),serde_json::json!({
                "writer":writer,"writer_epoch":epoch,"writer_ready":task.is_some_and(|t| s.ready(t)),
                "warm_standbys":warm,"promoted_from_standby":promoted,
                "standby_plan":task.and_then(|w| s.health(&t.id.name)?.standby_plan.get(&w.key)),
                "vault":1,"logical_bytes":tree.size(),"version":tree.version,"snapshots":snapshots,"page_bytes":tree.page_bytes
            }));
            lines.push_str(&format!(
                "\n  volume {name}   {} bytes   version {}   {snapshots} snapshots   writer {}",
                tree.size(),
                tree.version,
                writer.map_or("retained", String::as_str)
            ));
            if s.world.policy.warm_standbys > 0 {
                lines.push_str(&format!(
                    "   warm standbys {}/{} {:?}   promoted {}",
                    warm.len(),
                    s.world.policy.warm_standbys,
                    warm,
                    promoted
                ));
            }
        }

        Self {
            observations: roster
                .voters()
                .map(|n| (n.clone(), s.observation(n)))
                .collect(),
            owners: targets(s, &roster),
            roster,
            cut,
            term: s.term,
            storage: s.last_storage,
            policy: s.world.policy,
            gc: s.world.gc,
            request: s.world.scrub_request,
            samples,
            volumes,
            summary: lines,
        }
    }

    pub async fn report(
        mut self,
        t: Arc<Transport>,
        shared: state::Shared,
        json: bool,
    ) -> Result<String> {
        let mut probes = tokio::task::JoinSet::new();
        for name in self.samples.keys().filter(|n| **n != t.id.name) {
            let (t, name, cut) = (t.clone(), name.clone(), self.cut);
            probes.spawn(async move {
                let proof = wire::verify(&t, &name, cut).await;
                (name, proof)
            });
        }
        if let Some(h) = self.samples.get_mut(&t.id.name)
            && h.synced < self.storage
            && self.owners.contains(&t.id.name)
        {
            (h.synced, h.storage) = inspect(&t, &shared, self.cut).await;
        }
        while let Some(result) = probes.join_next().await {
            if let Ok((name, Ok((synced, sample)))) = result
                && let Some(h) = self.samples.get_mut(&name)
            {
                h.synced = synced;
                h.storage = sample;
            }
        }
        let leader = &t.id.name;
        let owners = self.owners;
        let roster = self.roster;
        let count = roster.voters().count();
        let required = self.policy.replicas.unwrap_or(count / 2 + 1);
        let mut nodes = BTreeMap::new();
        let mut ready = 0;
        let mut lines = String::new();
        let mut alerts = 0;
        for (name, peer) in &roster.members {
            let target = owners.contains(name);
            let Some(h) = self.samples.get(name) else {
                nodes.insert(name, serde_json::json!({"online":false,"voter":peer.voter}));
                lines.push_str(&format!("\n  {name}   offline"));
                alerts += 1;
                continue;
            };
            let sample = &h.storage;
            let synced = h.synced;
            let full =
                synced >= self.storage && sample.unresolved == 0 && sample.last_error.is_none();
            if target && full {
                ready += 1;
            }
            let role = if !peer.voter {
                "learner"
            } else if target {
                "owner"
            } else {
                "spare"
            };
            let status = if sample.unresolved != 0 || sample.last_error.is_some() {
                "damaged"
            } else if h.budget.pressure {
                "pressure"
            } else if sample.repairing {
                "rebuilding"
            } else if target && !full {
                "catching-up"
            } else if h.budget.disk_mib.is_none() && self.policy.min_free_mib > 0 {
                "unmeasured"
            } else if sample.sweep_failed {
                "sweep-error"
            } else if sample.scanning {
                "checking"
            } else {
                "ok"
            };
            if !matches!(status, "checking" | "ok") {
                alerts += 1;
            }
            let free = h
                .budget
                .disk_mib
                .map_or_else(|| "?".to_string(), |v| v.to_string());
            lines.push_str(&format!(
            "\n  {name}   {role}   {status}   {free} MiB free   {} bytes stored   {} reclaimed\n    checked {}   faults {}   repaired {}   unresolved {}   synced {synced}   scrubbed through {}",
            sample.stored_bytes, sample.reclaimed_bytes, sample.checked, sample.faults,
            sample.repairs, sample.unresolved, sample.scrubbed_through
        ));
            if sample.scanning {
                lines.push_str(&format!(
                    "   scan {}/{}",
                    sample.scan_done, sample.scan_total
                ));
            }
            if sample.repairing {
                lines.push_str(&format!(
                    "   {:?}   budget {} MiB/s",
                    sample.recovery_priority, sample.recovery_rate_mib
                ));
            }
            if sample.copied_bytes > 0 || sample.repairing {
                lines.push_str(&format!(
                    "   copied {} bytes   paced {} ms",
                    sample.copied_bytes, sample.repair_wait_ms
                ));
            }
            if let Some(err) = &sample.last_error {
                lines.push_str(&format!("\n    {err}"));
            }
            nodes.insert(
                name,
                serde_json::json!({"online":true,"voter":peer.voter,"role":role,
            "status":status,"free_mib":h.budget.disk_mib,"pressure":h.budget.pressure,
            "synced_through":synced,"complete":full,"metrics":sample}),
            );
        }
        let level = if ready < required && !self.volumes.is_empty() {
            "degraded"
        } else if alerts > 0 {
            "attention"
        } else {
            "healthy"
        };
        let volumes = self.volumes;
        lines.push_str(&self.summary);
        if json {
            Ok(serde_json::to_string_pretty(&serde_json::json!({
                "leader":leader,"term":self.term,"health":level,"required_copies":required,"verified_owners":ready,
                "target_owners":owners,"verification_index":self.cut,"storage_index":self.storage,"sweep_index":self.gc,
                "scrub_request":self.request,"policy":self.policy,"nodes":nodes,"volumes":volumes,"failure_detection":self.observations
            }))?)
        } else {
            Ok(format!(
                "Storage   {level}   {ready} verified owners   {required} required   leader {leader}{lines}"
            ))
        }
    }
}

struct Pass {
    index: u64,
    fence: u64,
    full: bool,
    policy: locker_core::StoragePolicy,
    ids: Vec<(String, usize)>,
}

impl Pass {
    fn current(&self, s: &state::Data, t: &Transport) -> bool {
        s.world.gc == self.fence
            && self.policy == s.world.policy
            && locality::allowed(s, &t.id.name)
    }

    async fn repair(
        &self,
        t: &Transport,
        shared: &state::Shared,
        db: &Arc<Depot>,
        budget: &mut recovery::Budget,
        mut bad: &[(String, usize)],
    ) -> Result<u64> {
        {
            let mut s = shared.write().unwrap();
            s.verified = 0;
            s.late_pages.clear();
            s.maintenance.repairing = true;
        }
        let mut missing = 0;
        while !bad.is_empty() {
            let mut cost = 0;
            let mut ids = Vec::new();
            for (id, page) in bad {
                if cost + page > recovery::BURST {
                    break;
                }
                cost += page;
                ids.push(id.clone());
            }
            ensure!(!ids.is_empty(), "invalid page size");
            bad = &bad[ids.len()..];
            let rate = recovery::rate(&mut shared.write().unwrap(), t);
            let wait = budget.acquire(rate, cost).await;
            {
                let mut s = shared.write().unwrap();
                ensure!(self.current(&s, t), "storage assignment changed");
                s.maintenance.repair_wait_ms += wait.as_millis() as u64;
                s.maintenance.repair_batches += 1;
            }
            let bytes = blocks::fetch_repair(t, shared, &ids).await?;
            missing += (ids.len() - bytes.len()) as u64;
            if bytes.is_empty() {
                continue;
            }
            ensure!(
                self.current(&shared.read().unwrap(), t),
                "storage assignment changed"
            );
            let disk = db.clone();
            let generation = self.fence;
            let (repaired, copied, size, usage) =
                tokio::task::spawn_blocking(move || -> Result<_> {
                    let repaired = bytes.keys().filter(|id| disk.damaged(id)).count() as u64;
                    disk.store(&bytes, Some(generation))?;
                    for (id, b) in &bytes {
                        ensure!(disk.read(id)? == *b, "repair read-back failed");
                    }
                    disk.remember(bytes.keys().cloned());
                    Ok((
                        repaired,
                        bytes.len() as u64,
                        bytes.values().map(|b| b.len() as u64).sum::<u64>(),
                        disk.usage(),
                    ))
                })
                .await??;
            let mut s = shared.write().unwrap();
            let m = &mut s.maintenance;
            m.repairs += repaired;
            m.copied_blocks += copied;
            m.copied_bytes += size;
            (m.packs, m.blocks, m.stored_bytes) = usage;
        }
        Ok(missing)
    }

    async fn check(
        &self,
        t: &Transport,
        shared: &state::Shared,
        db: &Arc<Depot>,
        budget: &mut recovery::Budget,
    ) -> Result<u64> {
        if self.full {
            let disk = db.clone();
            tokio::task::spawn_blocking(move || disk.check_files()).await??;
        }
        let mut missing = 0;
        let mut rest = self.ids.as_slice();
        while !rest.is_empty() {
            let age = {
                let s = shared.read().unwrap();
                ensure!(self.current(&s, t), "storage assignment changed");
                s.last_write.map(|at| at.elapsed())
            };
            let (batch, pause) = recovery::window(&self.policy, age);
            let (chunk, next) = rest.split_at(batch.min(rest.len()));
            rest = next;
            let disk = db.clone();
            let ids = chunk.to_vec();
            let full = self.full;
            let (bad, checked) = tokio::task::spawn_blocking(move || {
                let mut bad = Vec::new();
                let mut good = Vec::new();
                for (id, page) in ids {
                    if !full && disk.known(&id) {
                        continue;
                    }
                    if disk.read(&id).is_ok() {
                        good.push(id);
                    } else {
                        bad.push((id, page));
                    }
                }
                let checked = good.len() + bad.len();
                disk.remember(good.into_iter());
                (bad, checked as u64)
            })
            .await?;
            {
                let mut s = shared.write().unwrap();
                let m = &mut s.maintenance;
                m.checked += checked;
                m.scan_batch = batch;
                if self.full && self.policy.adaptive_scrub && pause > Duration::from_millis(1) {
                    m.adaptive_batches += 1;
                }
            }
            if !bad.is_empty() {
                missing += self.repair(t, shared, db, budget, &bad).await?;
            }
            shared.write().unwrap().maintenance.scan_done += chunk.len() as u64;
            if self.full && bad.is_empty() && !rest.is_empty() {
                tokio::time::sleep(pause).await;
            }
        }
        Ok(missing)
    }
}

pub(super) async fn run(t: Arc<Transport>, shared: state::Shared, db: Arc<Depot>) {
    let started = Instant::now();
    let mut last = None::<Instant>;
    let mut retry_after = started;
    let mut budget = recovery::Budget::default();
    loop {
        tokio::time::sleep(Duration::from_millis(350)).await;
        let store = db.clone();
        let Ok((packs, blocks, stored_bytes)) =
            tokio::task::spawn_blocking(move || store.usage()).await
        else {
            continue;
        };
        let pass = {
            let mut s = shared.write().unwrap();
            s.maintenance.packs = packs;
            s.maintenance.blocks = blocks;
            s.maintenance.stored_bytes = stored_bytes;
            if Instant::now() < retry_after
                || !blocks::owner(&t, &s, started.elapsed() >= s.failover())
            {
                continue;
            }
            let full = last
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(s.world.policy.scrub_seconds))
                || s.maintenance.scrubbed_through < s.world.scrub_request
                || s.maintenance.scrubbed_through == 0 && !s.disks.is_empty();
            if !full && s.synced() >= s.last_storage {
                continue;
            }
            if s.disks.is_empty() && s.snapshots.is_empty() {
                s.verified_since = s.verified_since.max(s.last_gap);
                s.late_pages.clear();
                s.verified = s.world.applied;
                s.clean_epoch = db.faults.load(Ordering::Acquire);
                continue;
            }
            drop(s);
            let s = shared.read().unwrap();
            // Reserve the maximum original page length. Truncation can
            // shorten the reference while leaving the stored block intact.
            let mut sizes = BTreeMap::<String, (usize, bool)>::new();
            for (tree, live) in s
                .disks
                .values()
                .map(|v| (v, true))
                .chain(s.snapshots.values().flatten().map(|v| (v, false)))
            {
                for id in tree.hashes() {
                    let (size, current) = sizes.entry(id.clone()).or_default();
                    *size = (*size).max(tree.page_bytes);
                    *current |= live;
                }
            }
            let mut ids = Vec::with_capacity(sizes.len());
            let mut history = Vec::new();
            for (id, (size, live)) in sizes {
                if live {
                    ids.push((id, size))
                } else {
                    history.push((id, size))
                }
            }
            ids.extend(history);
            Pass {
                index: s.world.applied,
                fence: s.world.gc,
                full,
                policy: s.world.policy,
                ids,
            }
        };
        {
            let mut s = shared.write().unwrap();
            s.maintenance.scanning = true;
            s.maintenance.scan_total = pass.ids.len() as u64;
            s.maintenance.scan_done = 0;
        }
        let before = db.faults.load(Ordering::Acquire);
        let result = pass.check(&t, &shared, &db, &mut budget).await;
        let mut s = shared.write().unwrap();
        s.maintenance.scanning = false;
        s.maintenance.repairing = false;
        if !pass.current(&s, &t) || !blocks::owner(&t, &s, started.elapsed() >= s.failover()) {
            continue;
        }
        if pass.full {
            last = Some(Instant::now());
            s.maintenance.scrub_runs += 1;
            s.maintenance.last_scrub_unix = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs());
        }
        match result {
            Ok(0) => {
                s.maintenance.unresolved = 0;
                s.maintenance.last_error = None;
                if pass.full {
                    s.maintenance.scrubbed_through = pass.index;
                }
                s.finish_inspection(pass.index);
                // An unrelated concurrent read fault forces one more pass.
                s.clean_epoch = before;
            }
            other => {
                retry_after =
                    Instant::now() + Duration::from_secs(s.world.policy.scrub_seconds.min(5));
                s.verified = 0;
                s.late_pages.clear();
                s.maintenance.scrubbed_through = 0;
                s.maintenance.unresolved = other.as_ref().copied().unwrap_or(0);
                s.maintenance.last_error = Some(if other.is_err() {
                    "inspection or replica write failed".into()
                } else {
                    "no verified source for one or more protected blocks".into()
                });
            }
        }
    }
}

pub(super) struct Task(tokio::task::JoinHandle<()>);
impl Task {
    pub fn start(t: Arc<Transport>, s: state::Shared, db: Arc<Depot>) -> Self {
        Self(tokio::spawn(run(t, s, db)))
    }
}
impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

// Only a stable leader may authorize dropping all data on a spare. Pressure
// never lowers the requested replica count. With no fresh proof the sweep
// can still reclaim obsolete records, keeping every protected reference.
pub(super) fn prune(
    s: &state::Data,
    roster: &membership::Roster,
    leader: &str,
    pressed: &[String],
) -> Vec<String> {
    let Some(n) = s.world.policy.replicas else {
        return vec![];
    };
    let ranked = locality::ranked(&s.world, roster);
    let owners: Vec<_> = ranked
        .iter()
        .filter(|name| !pressed.contains(name))
        .take(n)
        .collect();
    if owners.len() != n
        || !owners.iter().all(|&name| {
            let Some(h) = s.health(name) else {
                return false;
            };
            let synced = if name == leader { s.synced() } else { h.synced };
            let m = if name == leader {
                &s.maintenance
            } else {
                &h.storage
            };
            locality::allowed(s, name)
                && synced >= s.last_storage
                && m.last_error.is_none()
                && m.scrubbed_through > 0
                && m.scrubbed_through >= s.world.scrub_request
                && (pressed.is_empty() || m.scrubbed_through >= s.last_storage)
        })
    {
        return vec![];
    }
    ranked
        .iter()
        .filter(|n| !owners.contains(n))
        .cloned()
        .collect()
}

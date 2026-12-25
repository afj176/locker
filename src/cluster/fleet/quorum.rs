//! Dynamic group. Each member stores its own term, vote and log.
//! Every committed checkpoint includes the fleet and its durable file trees.
use super::*;
use identity::Transport;
use journal::{Journal, Store};
use locker_core::storage::Answer;
use membership::Roster;
use protobuf::Message as _;
use raft::{
    Config, RawNode, SnapshotStatus, StateRole,
    eraftpb::{ConfChange, ConfChangeType, Entry, EntryType},
};
use state::{Change, Data, Shared};
use tokio::sync::mpsc;
use wire::{Event, Outgoing};

const CONFIRM: &[u8] = b"locker-confirm-write-v1";

pub(super) fn apply(s: &mut Data, entry: &Entry, respond: bool) -> Result<(Answer, bool)> {
    ensure!(
        entry.index == s.world.applied + 1,
        "missing committed command"
    );
    let mut reply = Answer::Saved;
    let mut extends = false;
    if entry.context.as_ref() == coordination::CONTEXT {
        let (at, action): (u64, coordination::Action) = serde_json::from_slice(&entry.data)?;
        let granted = action.commit(&mut s.world, at);
        s.world.applied = entry.index;
        return Ok((reply, granted));
    }
    if entry.context.as_ref() == CONFIRM {
        // Only a newly committed barrier can confirm a lost reply. A
        // partitioned former leader cannot answer from its snapshot.
        s.maintenance.confirmed_retries += 1;
    } else if entry.context.as_ref() == depot::CONTEXT {
        // A sweep can remove superseded digests. Carry forward only the
        // proven prefix, never an outstanding receipt from an older fence.
        if !s.late_pages.is_empty() {
            s.verified = s.synced();
            s.late_pages.clear();
        }
        s.world.gc = entry.index;
    } else if entry.context.as_ref() == maintenance::SCRUB {
        s.world.scrub_request = entry.index;
    } else if entry.context.as_ref() == archive::CONTEXT {
        let (id, op) = serde_json::from_slice(&entry.data)?;
        archive::commit(s, op, id);
        s.last_storage = entry.index;
        s.world.index = entry.index;
    } else if entry.context.as_ref() == disk::CONTEXT {
        let record: disk::Record = serde_json::from_slice(&entry.data)?;
        let through = s.synced();
        let current = through != 0 && through >= s.last_storage;
        if !s.late_pages.is_empty() {
            // Fold only the contiguous prefix into the base. A later
            // overwrite is never proof that the missing page arrived.
            s.verified = through;
            s.late_pages
                .retain(|(index, _)| through != 0 && *index > through);
        }
        use locker_core::storage::Edit;
        extends = match record.call.change.as_ref().map(|m| &m.edit) {
            Some(Edit::Patch { pages, .. }) => s.track_patch(entry.index, pages, current),
            Some(Edit::Write { .. }) => {
                s.late_pages.clear();
                false
            }
            _ => s.depot.is_some(), // Metadata edits introduce no new digest.
        };
        reply = record.commit(s, respond)?;
        if current && extends {
            s.verified = entry.index;
            s.maintenance.verified_commits += 1;
        }
        s.last_storage = entry.index;
    } else {
        if entry.get_entry_type() == EntryType::EntryNormal && !entry.data.is_empty() {
            s.world.apply(serde_json::from_slice(&entry.data)?)?;
        }
        s.world.index = entry.index;
    }
    if let Some(active) = s.world.active.as_ref().or(s.world.next.as_ref()) {
        let policy = active.deployment.cluster.storage_policy;
        if entry.context.as_ref() != disk::CONTEXT && !active.deployment.cluster.storage.is_empty()
        {
            s.world.storage_caps = active
                .deployment
                .cluster
                .storage_nodes
                .iter()
                .filter_map(|(n, x)| Some((n.clone(), x.capacity_mib?)))
                .collect();
            let order = locality::order(&active.deployment.cluster);
            if order != s.world.storage_order {
                s.world.storage_order = order;
                s.last_storage = entry.index;
            }
        }
        if s.world.policy != policy {
            s.world.policy = policy;
            s.last_storage = entry.index;
        }
    }
    if let Some(db) = &s.depot {
        db.compress.store(
            s.world.policy.compression,
            std::sync::atomic::Ordering::Relaxed,
        );
    }
    if s.last_storage == entry.index && !extends {
        if entry.context.as_ref() != disk::CONTEXT {
            s.late_pages.clear();
        }
        s.last_gap = entry.index;
    }
    s.world.applied = entry.index;
    Ok((reply, false))
}

struct Pending {
    index: u64,
    term: u64,
    reply: tokio::sync::oneshot::Sender<Answer>,
}
struct Group {
    raw: RawNode<Store>,
    pending: Option<Pending>,
    admissions: BTreeMap<u64, (u64, tokio::sync::oneshot::Sender<Reply>)>,
    transfers: BTreeMap<u64, Instant>,
    journal: Journal,
    checkpoints: checkpoint::Checkpoints,
    out: Outgoing,
    shared: Shared,
    t: Arc<Transport>,
    since: Instant,
    leader_since: Instant,
    problem: Option<String>,
    last_balance: Instant,
    scaler: scaling::Controller,
    last_gc: Instant,
    pressure: Vec<String>,
}

impl Group {
    fn flush(&mut self) -> Result<()> {
        let raw = &mut self.raw;
        let store = raw.raft.raft_log.store.clone();
        while raw.has_ready() {
            let mut ready = raw.ready();
            let incoming = !ready.snapshot().is_empty();
            if incoming {
                let snap = ready.snapshot();
                ensure!(
                    snap.get_metadata().index > self.journal.hard.commit,
                    "stale checkpoint"
                );
                let mut state = self.shared.write().unwrap();
                let roster = journal::restore(snap, &mut state)?;
                state.maintenance.scrubbed_through = 0;
                self.t.install(roster)?;
                if let Some(db) = &state.depot {
                    db.reset(state.world.gc);
                    db.compress.store(
                        state.world.policy.compression,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                }
                wire::refresh(&self.t, &self.shared, &mut self.out);
                let current = self.t.directory();
                state
                    .stats
                    .retain(|name, _| current.members.contains_key(name));
                state
                    .links
                    .retain(|name, _| current.members.contains_key(name));
                store.install(snap)?;
                self.journal.entries.clear();
                self.journal.hard.commit = snap.get_metadata().index;
                self.pending = None;
                self.admissions.clear();
                self.since = Instant::now();
            }
            let mut dirty = false;
            if let Some(first) = ready.entries().first() {
                ensure!(
                    first.index > self.journal.hard.commit,
                    "attempted committed log overwrite"
                );
                let base = if incoming {
                    ready.snapshot().get_metadata().index
                } else {
                    self.journal.base()
                };
                self.journal.truncate((first.index - base - 1) as usize);
                self.journal.entries.extend_from_slice(ready.entries());
                store.mem.wl().append(ready.entries())?;
                dirty = true;
            }
            if let Some(hs) = ready.hs() {
                self.journal.hard = hs.clone();
                store.mem.wl().set_hardstate(hs.clone());
                dirty = true;
            }
            // Raft separates messages safe before persistence from replies that
            // must wait. Overlap follower appends with the leader's disk sync.
            // Leave snapshot bookkeeping and backpressure to the normal path.
            let mut send = vec![];
            for msg in ready.take_messages() {
                if msg.get_msg_type() == raft::eraftpb::MessageType::MsgAppend
                    && let Some(queue) = self.out.get(&msg.to)
                {
                    if let Err(e) = queue.try_send(msg) {
                        send.push(e.into_inner());
                    }
                } else {
                    send.push(msg);
                }
            }
            if incoming {
                self.journal.replace(ready.snapshot().clone())?;
                eprintln!("Installed checkpoint {}", self.journal.base());
            } else if dirty {
                self.journal.persist()?;
            }
            send.extend(ready.take_persisted_messages());
            let mut committed = ready.take_committed_entries();
            let mut light = raw.advance(ready);
            if let Some(index) = light.commit_index() {
                self.journal.hard.commit = index;
                store.mem.wl().mut_hard_state().commit = index;
                self.journal.persist()?;
            }
            send.extend(light.take_messages());
            committed.extend(light.take_committed_entries());
            if !committed.is_empty() {
                let mut state = self.shared.write().unwrap();
                for entry in committed {
                    if entry.get_entry_type() == EntryType::EntryConfChange {
                        let cc = ConfChange::parse_from_bytes(&entry.data)?;
                        let roster: Roster = serde_json::from_slice(&entry.context)?;
                        let cs = raw.apply_conf_change(&cc)?;
                        store.mem.wl().set_conf_state(cs);
                        self.t.install(roster)?;
                        wire::refresh(&self.t, &self.shared, &mut self.out);
                        let current = self.t.directory();
                        state
                            .stats
                            .retain(|name, _| current.members.contains_key(name));
                        state
                            .links
                            .retain(|name, _| current.members.contains_key(name));
                    }
                    let matches = self
                        .pending
                        .as_ref()
                        .is_some_and(|p| p.index == entry.index && p.term == entry.term);
                    let (response, granted) = apply(&mut state, &entry, matches)?;
                    if let Some((term, tx)) = self.admissions.remove(&entry.index)
                        && term == entry.term
                        && entry.context.as_ref() == coordination::CONTEXT
                    {
                        let _ = tx.send(Reply::Granted(granted));
                    }
                    if entry.context.as_ref() == depot::CONTEXT {
                        let prune: Vec<String> = serde_json::from_slice(&entry.data)?;
                        let keep = !prune.contains(&self.t.id.name);
                        let mut live = BTreeSet::new();
                        if keep {
                            for tree in state
                                .disks
                                .values()
                                .chain(state.snapshots.values().flatten())
                            {
                                live.extend(tree.hashes().cloned());
                            }
                        } else {
                            state.verified = 0;
                            state.last_gap = entry.index;
                            state.maintenance.scrubbed_through = 0;
                            state.maintenance.unresolved = 0;
                            state.maintenance.last_error = None;
                        }
                        let db = state.depot.clone().context("block store unavailable")?;
                        db.start(entry.index);
                        tokio::task::spawn_blocking(move || {
                            if let Err(e) = db.sweep(entry.index, live) {
                                db.sweep_failed
                                    .store(true, std::sync::atomic::Ordering::Relaxed);
                                db.sweep_errors
                                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                eprintln!("block sweep: {e:#}");
                            }
                        });
                    }
                    if matches && let Some(p) = self.pending.take() {
                        let _ = p.reply.send(response);
                    }
                    if ![
                        disk::CONTEXT,
                        depot::CONTEXT,
                        maintenance::SCRUB,
                        CONFIRM,
                        coordination::CONTEXT,
                    ]
                    .contains(&entry.context.as_ref())
                    {
                        self.since = Instant::now();
                        self.problem = None;
                    }
                }
            }
            raw.advance_apply();
            for msg in send {
                let target = msg.to;
                if msg.has_snapshot() {
                    self.transfers.insert(target, Instant::now());
                }
                if let Some(queue) = self.out.get(&target)
                    && queue.try_send(msg).is_err()
                {
                    raw.report_unreachable(target);
                }
            }
        }
        if raw.raft.state != StateRole::Leader {
            self.pending = None;
            self.admissions.clear();
            self.pressure.clear();
        }
        let interval = self.shared.read().unwrap().world.policy.checkpoint_entries;
        self.checkpoints
            .poll(&mut self.journal, &store, &self.t.directory(), interval)?;
        let mut s = self.shared.write().unwrap();
        let leader = self
            .t
            .directory()
            .members
            .iter()
            .find_map(|(n, p)| (p.id == raw.raft.leader_id).then(|| n.clone()));
        if leader != s.leader || s.term != raw.raft.term {
            s.leader = leader;
            s.term = raw.raft.term;
            self.leader_since = Instant::now();
            self.since = Instant::now();
            eprintln!(
                "term {}  leader {}",
                s.term,
                s.leader.as_deref().unwrap_or("electing")
            );
        }
        Ok(())
    }
    fn idle(&self) -> bool {
        // Unapplied gateway entries affect only the ingress ledger. Waiting for
        // a gap in a steady stream of requests would starve writes and updates.
        let log = &self.raw.raft.raft_log;
        let applied = log.applied();
        let last = log.last_index();
        last == applied
            || (last - applied == self.admissions.len() as u64
                && self
                    .admissions
                    .first_key_value()
                    .is_some_and(|(&k, _)| k == applied + 1)
                && self
                    .admissions
                    .last_key_value()
                    .is_some_and(|(&k, _)| k == last))
    }
    fn propose(&mut self, change: Change) -> Result<()> {
        ensure!(
            self.raw.raft.state == StateRole::Leader && self.idle(),
            "election or change in progress"
        );
        let data = serde_json::to_vec(&change)?;
        ensure!(data.len() <= 3 * 1024 * 1024, "deployment too large");
        self.raw.propose(vec![], data)?;
        Ok(())
    }
    fn storage(
        &mut self,
        stamp: blocks::Stamp,
        record: disk::Record,
        reply: tokio::sync::oneshot::Sender<Answer>,
    ) -> Result<()> {
        let s = self.shared.read().unwrap();
        let roster = self.t.directory();
        if stamp != (roster.epoch, s.world.gc, s.world.policy)
            || self.raw.raft.state != StateRole::Leader
            || !self.idle()
            || self.checkpoints.backlogged(&self.journal)
            || !roster.majority(&s)
            || self.raw.raft.lead_transferee.is_some()
        {
            let _ = reply.send(Answer::Retry);
            return Ok(());
        }
        if !roster.members.get(&record.node).is_some_and(|p| p.voter) {
            let _ = reply.send(Answer::Fenced);
            return Ok(());
        }
        if record.duplicate(&s) {
            self.raw.propose(CONFIRM.to_vec(), vec![])?;
        } else if record.quota(&s).is_none() {
            let _ = reply.send(Answer::Fenced);
            return Ok(());
        } else {
            ensure!(
                !record
                    .call
                    .change
                    .as_ref()
                    .is_some_and(|m| matches!(m.edit, locker_core::storage::Edit::Write { .. })),
                "inline payload rejected"
            );
            let data = serde_json::to_vec(&record)?;
            self.raw.propose(disk::CONTEXT.to_vec(), data)?;
        }
        self.pending = Some(Pending {
            index: self.raw.raft.raft_log.last_index(),
            term: self.raw.raft.term,
            reply,
        });
        Ok(())
    }
    // Never acknowledge admission before application of this exact entry.
    fn coordinate(
        &mut self,
        action: coordination::Action,
        tx: tokio::sync::oneshot::Sender<Reply>,
    ) {
        let s = self.shared.read().unwrap();
        if !self.t.directory().majority(&s)
            || self.admissions.len() >= 128
            || self.raw.raft.lead_transferee.is_some()
            || self.checkpoints.backlogged(&self.journal)
        {
            let _ = tx.send(Reply::Error("gateway quorum unavailable".into()));
            return;
        }
        drop(s);
        let Ok(bytes) = serde_json::to_vec(&(coordination::now(), action)) else {
            return;
        };
        let expected = self.raw.raft.raft_log.last_index() + 1;
        if bytes.len() > 128 * 1024
            || self
                .raw
                .propose(coordination::CONTEXT.to_vec(), bytes)
                .is_err()
            || self.raw.raft.raft_log.last_index() != expected
        {
            let _ = tx.send(Reply::Error("gateway proposal refused".into()));
            return;
        }
        self.admissions.insert(expected, (self.raw.raft.term, tx));
    }
    fn command(&mut self, req: Request) -> Result<Reply> {
        if self.raw.raft.state != StateRole::Leader {
            return Ok(Reply::Redirect(self.shared.read().unwrap().leader.clone()));
        }
        let shared = self.shared.clone();
        let s = shared.read().unwrap();
        let roster = self.t.directory();
        ensure!(roster.majority(&s), "no live majority");
        let w = &s.world;
        let mut review = None;
        let req = match req {
            Request::Vault {
                name,
                expect,
                id,
                change,
            } => {
                let data = archive::desktop::catalog(&s, roster.epoch, &name)?;
                let Some(expect) = expect else {
                    return Ok(Reply::Dashboard {
                        roster: (*roster).clone(),
                        data,
                    });
                };
                if w.id == id {
                    return Ok(Reply::Accepted);
                }
                ensure!(
                    data["guard"] == expect && data["pending"] == false,
                    "Volume or deployment changed. Review it again."
                );
                if let Some(op) = change {
                    ensure!(
                        op.name == name && op.keep == data["keep"].as_u64().unwrap() as usize,
                        "Volume policy changed"
                    );
                    if let Some(tree) = &op.restore {
                        let bytes = data["limit"]
                            .as_u64()
                            .context("Unknown quota. Deploy the volume first.")?;
                        tree.validate(bytes as usize).map_err(|_| {
                            anyhow::anyhow!("Restore exceeds declared volume limit")
                        })?;
                    }
                    Request::Protect { id, op }
                } else {
                    ensure!(
                        w.active.is_some() && self.idle(),
                        "Project stopped or another operation is in progress"
                    );
                    Request::Down(id)
                }
            }
            Request::Dashboard | Request::TrafficDashboard => {
                let mut data = console::snapshot(&s, &roster, &self.t, self.problem.as_deref());
                if matches!(req, Request::TrafficDashboard) {
                    // Use the same lock for the deployment, policy and counters.
                    console::traffic::attach(&s, &mut data)?;
                }
                return Ok(Reply::Dashboard {
                    roster: (*roster).clone(),
                    data,
                });
            }
            Request::CancelRollout { expect } => {
                ensure!(
                    console::cancel_token(&s, &roster, self.t.operator_pin()).as_ref()
                        == Some(&expect),
                    "Rollout changed. Check progress before rolling back."
                );
                drop(s);
                self.propose(Change::Rollback("Rolled back by operator".into()))?;
                return Ok(Reply::Accepted);
            }
            Request::Operate {
                id,
                change,
                expect,
                additions,
            } => {
                if expect.is_some() && w.id == id {
                    return Ok(Reply::Accepted);
                }
                ensure!(w.goal.is_none(), "Waiting for membership changes to finish");
                let deployment = change.resolve(&s)?;
                let preview = expect.is_none().then_some(true);
                review = Some(expect);
                Request::Apply {
                    id,
                    deployment,
                    preview,
                    epoch: roster.epoch,
                    additions,
                }
            }
            other => other,
        };
        match req {
            Request::Vault { .. }
            | Request::Dashboard
            | Request::TrafficDashboard
            | Request::CancelRollout { .. }
            | Request::Operate { .. } => {
                unreachable!()
            }
            Request::Certificate => Ok(Reply::Certificate(Box::new(w.ledger.cert.clone()))),
            Request::Coordinate(_) => bail!("gateway request needs the leader"),
            Request::Traffic { json } => Ok(Reply::Text(scaling::report(&s, json)?)),
            Request::Storage { .. } => bail!("status requires a live majority"),
            Request::Scrub => {
                ensure!(!s.disks.is_empty(), "no retained volumes");
                ensure!(self.idle(), "another commit in progress");
                self.raw.propose(maintenance::SCRUB.to_vec(), vec![])?;
                Ok(Reply::Text(
                    "Scrub proposed. Check locker volume status --json for progress.".into(),
                ))
            }
            Request::Inspect {
                name,
                version,
                list,
            } => archive::inspect(&s, name, version, list),
            Request::Protect { id, op } => {
                if w.id == id {
                    return Ok(Reply::Accepted);
                }
                ensure!(self.idle(), "another commit in progress");
                archive::validate(&s, &op, roster.epoch)?;
                let bytes = serde_json::to_vec(&(id, op))?;
                ensure!(bytes.len() <= 4 * 1024 * 1024, "manifest too large");
                self.raw.propose(archive::CONTEXT.to_vec(), bytes)?;
                Ok(Reply::Accepted)
            }
            Request::Status => Ok(Reply::Status {
                ingress: w
                    .active
                    .as_ref()
                    .and_then(|r| gateway::snapshot(&r.deployment)),
                id: w.id.clone(),
                active: w.active.is_some(),
                gc: w.gc,
                pending: w.next.is_some() || w.goal.is_some() || w.draining,
                awaiting_join: w.goal.as_ref().is_some_and(|(d, _)| {
                    d.cluster
                        .peers
                        .keys()
                        .all(|n| roster.members.contains_key(n))
                        && d.cluster
                            .peers
                            .keys()
                            .any(|n| !roster.members[n].voter && s.health(n).is_none())
                }),
                roster: (*roster).clone(),
                error: w.error.clone(),
                text: format!(
                    "{}\nRaft checkpoint {}   tail {} entries   async {} completed   pending {}",
                    display(&s, &self.t.id.name, &roster, self.problem.as_deref()),
                    self.journal.base(),
                    self.journal.entries.len(),
                    self.checkpoints.completed,
                    self.checkpoints.pending()
                ),
            }),
            Request::Down(id) => {
                if w.id == id {
                    return Ok(Reply::Accepted);
                }
                drop(s);
                self.propose(Change::Down(id))?;
                Ok(Reply::Accepted)
            }
            Request::Apply {
                id,
                deployment: mut d,
                preview,
                epoch,
                additions,
            } => {
                ensure!(
                    d.bundle.project.name() == self.t.id.project,
                    "deployment does not match enrollment"
                );
                d.bundle.validate()?;
                d.bundle.project.validate_execution()?;
                d.cluster.validate(&d.bundle.project)?;
                if let Some(active) = &w.active {
                    scaling::carry(&mut d, &active.deployment)?;
                }
                disk::validate(&s, &d.cluster)?;
                if w.id == id {
                    return Ok(Reply::Accepted);
                }
                ensure!(
                    epoch == roster.epoch,
                    "membership changed. Run preview again"
                );
                ensure!(
                    w.next.is_none() && !w.draining,
                    "another rollout is in progress"
                );
                roster.check_target(&d.cluster)?;
                let actions = roster.actions(&d.cluster);
                let keep = w.active.as_ref().map(|r| r.placement()).unwrap_or_default();
                let mut live = roster.live(&s);
                // Model unjoined capacity from TOML for preview. The final
                // placement is computed again using actual worker reports.
                for n in d.cluster.peers.keys() {
                    if !roster.members.get(n).is_some_and(|p| p.voter) {
                        live.insert(
                            n.clone(),
                            schedule::Budget {
                                cpu: u32::MAX,
                                ram: u32::MAX,
                                free: u32::MAX,
                                disk_mib: Some(u64::MAX),
                                ..Default::default()
                            },
                        );
                    }
                }
                let placement =
                    schedule::balanced(&d.bundle.project, &d.cluster, Some(&live), &keep)?;
                let rows = rows(&d.bundle.project, &placement, |slot, node| {
                    match &w.active {
                        Some(old) if keep.get(slot).is_some_and(|n| n == node) => {
                            if d.unchanged(&old.deployment, slot)
                                && catalogue(&d) == catalogue(&old.deployment)
                                && d.bundle.project.workload().services[&slot.service]
                                    .volumes
                                    .iter()
                                    .all(|v| {
                                        d.cluster.storage.get(&v.name)
                                            == old.deployment.cluster.storage.get(&v.name)
                                            && d.cluster.storage_policy.batch_kib
                                                == old.deployment.cluster.storage_policy.batch_kib
                                    })
                            {
                                "keep"
                            } else if !d.bundle.project.workload().services[&slot.service]
                                .volumes
                                .is_empty()
                            {
                                "restart"
                            } else {
                                "roll"
                            }
                        }
                        _ if keep.contains_key(slot) => "move",
                        _ => "create",
                    }
                });
                let removed = || keep.iter().filter(|(k, _)| !placement.contains_key(*k));
                let removed_rows = || {
                    removed().map(|(slot,node)| serde_json::json!({
                    "service":slot.service,"number":slot.number,"node":node,"action":"remove"
                })).collect::<Vec<_>>()
                };
                if let Some(expect) = review {
                    let token = console::token(&s, &roster, self.t.operator_pin(), &d, &rows)?;
                    if let Some(expected) = expect {
                        ensure!(
                            token == expected,
                            "Placement or deployment changed. Review again."
                        );
                    } else {
                        let removed = removed_rows();
                        let changed = !actions.is_empty()
                            || placement != keep
                            || match &w.active {
                                None => true,
                                Some(old) => {
                                    serde_json::to_vec(&*d)?
                                        != serde_json::to_vec(&*old.deployment)?
                                }
                            };
                        let services: BTreeMap<_,_>=d.bundle.project.workload().services.iter()
                            .map(|(name,s)|(name,serde_json::json!({"image":s.image,"replicas":placement.keys().filter(|k| k.service == *name).count(),"global":d.cluster.global.contains(name),"stateful":!s.volumes.is_empty()}))).collect();
                        let doc = serde_json::json!({"version":1,"project":self.t.id.project,"review":token,
                            "epoch":roster.epoch,"revision":w.index,"changed":changed,"replicas":rows,"removed":removed,
                            "traffic_before":w.active.as_ref().map(|r| console::traffic::policy(&r.deployment.cluster)),
                            "traffic_after":console::traffic::policy(&d.cluster),
                            "membership":actions,"peers":d.cluster.peers,"services":services,"storage":d.cluster.storage});
                        return Ok(Reply::Text(doc.to_string()));
                    }
                }
                if let Some(json) = preview {
                    let mut text = report(&self.t.id.project, &rows, json)?;
                    if json {
                        let mut doc: serde_json::Value = serde_json::from_str(&text)?;
                        doc["membership"] = serde_json::to_value(actions)?;
                        doc["removed"] = removed_rows().into();
                        text = serde_json::to_string_pretty(&doc)?;
                    } else {
                        for (slot, node) in removed() {
                            text.push_str(&format!(
                                "\n  {}-{} on {node}   remove",
                                slot.service, slot.number
                            ));
                        }
                        for (n, action) in actions {
                            text.push_str(&format!("\n  {n}   {action}"));
                        }
                    }
                    return Ok(Reply::Text(disk::preview(
                        text,
                        json,
                        &d.bundle.project,
                        &d.cluster,
                        Some(&live),
                        &placement,
                    )?));
                }
                roster.check_additions(&d.cluster, &additions)?;
                if !actions.is_empty() {
                    ensure!(
                        roster.members.len() + additions.len() <= 64,
                        "finish outstanding removals first"
                    );
                    drop(s);
                    self.propose(Change::Resize(id, d, additions))?;
                    return Ok(Reply::Accepted);
                }
                if let Some(old) = &w.active
                    && w.goal.is_none()
                    && placement == keep
                    && serde_json::to_vec(&*d)? == serde_json::to_vec(&*old.deployment)?
                {
                    return Ok(Reply::Text(report(&self.t.id.project, &rows, false)?));
                }
                drop(s);
                self.propose(Change::Begin(id, d, placement.into_iter().collect()))?;
                Ok(Reply::Accepted)
            }
        }
    }

    // Single-server Raft changes only. Wait for each entry to commit and
    // apply before deriving the next roster. Never promote an empty log.
    fn configure(
        &mut self,
        mut next: Roster,
        id: u64,
        kind: ConfChangeType,
        s: &Data,
    ) -> Result<()> {
        ensure!(
            next.majority(s),
            "waiting for a majority of the proposed voters"
        );
        ensure!(
            !self.raw.raft.has_pending_conf(),
            "membership change in progress"
        );
        if kind == ConfChangeType::RemoveNode && s.last_storage != 0 {
            let ready = next
                .voters()
                .filter(|n| {
                    if **n == self.t.id.name {
                        s.synced() >= s.last_storage
                    } else {
                        s.health(n).is_some_and(|h| h.synced >= s.last_storage)
                    }
                })
                .count();
            ensure!(
                ready
                    >= s.world
                        .policy
                        .replicas
                        .unwrap_or_else(|| next.voters().count() / 2 + 1),
                "waiting for replicated blocks on surviving voters"
            );
        }
        next.epoch += 1;
        let mut cc = ConfChange {
            node_id: id,
            ..Default::default()
        };
        cc.set_change_type(kind);
        self.raw
            .propose_conf_change(serde_json::to_vec(&next)?, cc)?;
        Ok(())
    }

    fn caught_up(&self, s: &Data, n: &str, id: u64) -> bool {
        s.health(n).is_some_and(|h| {
            h.applied >= s.world.index && h.budget.cpu > 0 && h.synced >= s.last_storage
        }) && self
            .raw
            .raft
            .prs()
            .get(id)
            .is_some_and(|p| p.matched >= s.world.index)
    }

    // Return false while invitations are outstanding so the original
    // workload can still be repaired during an arbitrarily long join.
    fn expand(&mut self, s: &Data, roster: &Roster) -> Result<bool> {
        let w = &s.world;
        let Some((d, invitations)) = &w.goal else {
            return Ok(false);
        };
        let target = &d.cluster.peers;
        let mut next = roster.clone();
        for name in target.keys() {
            if !roster.members.contains_key(name) {
                let p = invitations.get(name).context("missing ticket")?;
                ensure!(
                    p.id == roster.serial + 1,
                    "inconsistent membership sequence"
                );
                next.serial = p.id;
                next.members.insert(name.clone(), p.clone());
                self.configure(next, p.id, ConfChangeType::AddLearnerNode, s)?;
                return Ok(true);
            }
        }
        // All newcomers must know the full group before any of them
        // can win an election. Tickets only need to trust the old group.
        let mut learners = target.keys().filter(|n| !roster.members[*n].voter);
        if learners
            .clone()
            .any(|n| !self.caught_up(s, n, roster.members[n].id))
        {
            return Ok(false);
        }
        if let Some(name) = learners.next() {
            next.members.get_mut(name).unwrap().voter = true;
            self.configure(next, roster.members[name].id, ConfChangeType::AddNode, s)?;
            return Ok(true);
        }
        let keep = w.active.as_ref().map(|r| r.placement()).unwrap_or_default();
        let placement =
            schedule::balanced(&d.bundle.project, &d.cluster, Some(&roster.live(s)), &keep)?;
        self.propose(Change::Rebalance(placement.into_iter().collect()))?;
        Ok(true)
    }

    fn shrink(&mut self, s: &Data, roster: &Roster) -> Result<()> {
        let active = s
            .world
            .active
            .as_ref()
            .context("missing replacement workload")?;
        let desired = &active.deployment.cluster.peers;
        if !active.tasks.iter().all(|t| s.ready(t))
            || roster
                .voters()
                .any(|n| s.health(n).is_some_and(|h| h.applied < s.world.index))
        {
            return Ok(());
        }
        let mut leaving = roster
            .members
            .iter()
            .filter(|(n, _)| !desired.contains_key(*n))
            .collect::<Vec<_>>();
        // Removing unavailable members first preserves the widest majority.
        leaving.sort_by_key(|(n, p)| (p.id == self.t.local_id, s.health(n).is_some()));
        let Some(&(name, p)) = leaving.first() else {
            return self.propose(Change::Finish);
        };
        if let Some(h) = s.health(name)
            && (h.applied < s.world.index || h.retiring || !h.ready.is_empty())
        {
            return Ok(());
        }
        if p.id == self.t.local_id {
            if self.raw.raft.lead_transferee.is_none()
                && let Some(id) = desired.keys().find_map(|n| {
                    let id = roster.members[n].id;
                    self.caught_up(s, n, id).then_some(id)
                })
            {
                self.raw.transfer_leader(id);
            }
            return Ok(());
        }
        let mut next = roster.clone();
        next.members.remove(name);
        self.configure(next, p.id, ConfChangeType::RemoveNode, s)
    }

    fn reconcile(&mut self) -> Result<()> {
        if self.raw.raft.state != StateRole::Leader || !self.idle() {
            return Ok(());
        }
        let shared = self.shared.clone();
        let s = shared.read().unwrap();
        let roster = self.t.directory();
        if !roster.majority(&s) {
            return Ok(());
        }
        let w = &s.world;
        let pressed = maintenance::pressure(&s, &roster);
        let stable = !s.disks.is_empty()
            && w.active.is_some()
            && w.next.is_none()
            && w.goal.is_none()
            && !w.draining;
        if stable && pressed != self.pressure {
            // Require a fresh read of replacement copies before an evacuation.
            self.raw.propose(maintenance::SCRUB.to_vec(), vec![])?;
            self.pressure = pressed;
            self.last_balance = Instant::now()
                .checked_sub(STALE)
                .unwrap_or_else(Instant::now);
            return Ok(());
        }
        let interval = if pressed.is_empty() {
            w.policy.gc_seconds
        } else {
            w.policy.gc_seconds.min(w.policy.pressure_gc_seconds)
        };
        if stable
            && self.last_gc.elapsed() >= Duration::from_secs(interval)
            && !roster
                .voters()
                .any(|n| s.health(n).is_some_and(|h| h.storage.scanning))
        {
            let prune = maintenance::prune(&s, &roster, &self.t.id.name, &pressed);
            self.raw
                .propose(depot::CONTEXT.to_vec(), serde_json::to_vec(&prune)?)?;
            self.last_gc = Instant::now();
            return Ok(());
        }
        if let Some(next) = &w.next {
            let key = &next.tasks[w.promoted];
            for name in roster.voters() {
                if let Some(h) = s.health(name)
                    && h.applied >= w.index
                    && let Some(err) = &h.binding_error
                {
                    return self.propose(Change::Rollback(format!("{name}: {err}")));
                }
            }
            for t in next.tasks.iter().take(w.promoted + 1) {
                if let Some(h) = s.health(&t.node)
                    && h.applied >= w.index
                    && let Some(error) = h.failed.get(&t.key)
                {
                    return self.propose(Change::Rollback(format!(
                        "{}-{} on {}: {error}",
                        t.slot.service, t.slot.number, t.node
                    )));
                }
            }
            if roster
                .live(&s)
                .keys()
                .all(|name| s.health(name).is_some_and(|h| h.applied >= w.index))
                && s.health(&key.node).is_some_and(|h| h.applied >= w.index)
                && next.tasks.iter().take(w.promoted + 1).all(|t| s.ready(t))
            {
                self.propose(Change::Promote)?;
            } else if self.since.elapsed() > Duration::from_secs(130)
                || (self.since.elapsed() > STALE
                    && next
                        .tasks
                        .iter()
                        .take(w.promoted + 1)
                        .any(|t| s.health(&t.node).is_none()))
            {
                self.propose(Change::Rollback("readiness deadline or worker loss".into()))?;
            }
            return Ok(());
        }
        if self.leader_since.elapsed() < s.failover() / 5 {
            return Ok(());
        }
        if self.expand(&s, &roster)? {
            return Ok(());
        }
        if let Some(active) = &w.active {
            let mut caps = roster.live(&s);
            for t in &active.tasks {
                if !active.deployment.cluster.global.contains(&t.slot.service)
                    && s.health(&t.node)
                        .is_some_and(|h| h.failed.contains_key(&t.key))
                {
                    caps.remove(&t.node);
                }
            }
            if active.tasks.iter().any(|t| !caps.contains_key(&t.node)) {
                let dest = schedule::recover(active, &caps, &s)?;
                self.propose(Change::Repair(dest.into_iter().collect()))?;
            } else if w.draining {
                self.shrink(&s, &roster)?;
            } else if w.goal.is_none()
                && w.error.is_none()
                && let Some(scale) =
                    self.scaler
                        .decide(&s, active, &caps, roster.voters().count())?
            {
                self.propose(scale)?;
            } else if w.goal.is_none()
                && w.error.is_none()
                && self.since.elapsed() > STALE
                && self.last_balance.elapsed() > STALE
            {
                self.last_balance = Instant::now();
                let d = &active.deployment;
                let keep = active.placement();
                let dest = schedule::maintain(&d.bundle.project, &d.cluster, &caps, &keep)?;
                if dest != keep {
                    self.propose(Change::Rebalance(dest.into_iter().collect()))?;
                }
                self.problem = None;
            }
        }
        Ok(())
    }
}

fn catalogue(d: &Deployment) -> BTreeMap<&str, &Vec<locker_core::Port>> {
    d.bundle
        .project
        .workload()
        .services
        .iter()
        .filter(|(_, s)| !s.ports.is_empty())
        .map(|(name, s)| (name.as_str(), &s.ports))
        .collect()
}

fn display(s: &Data, leader: &str, roster: &Roster, problem: Option<&str>) -> String {
    let w = &s.world;
    let mut text = format!(
        "Leader {leader}   term {}   committed {}   {}",
        s.term,
        w.applied,
        if w.next.is_some() {
            "rolling"
        } else if w.goal.is_some() {
            "joining"
        } else if w.draining {
            "draining"
        } else if w.active.is_some() {
            "active"
        } else {
            "stopped"
        }
    );
    text.push_str(&format!(
        "   {} voters   epoch {}",
        roster.voters().count(),
        roster.epoch
    ));
    for (n, p) in &roster.members {
        let role = if !p.voter {
            "learner"
        } else if w.leaving(n) {
            "draining"
        } else {
            "voter"
        };
        let n_display = format!("{n}   {role} #{}", p.id);
        let Some(health) = s.health(n) else {
            text.push_str(&format!("\n  {n_display}   offline"));
            continue;
        };
        let b = health.budget;
        text.push_str(&format!(
            "\n  {n_display}   {} mCPU   {} MiB   {} MiB available",
            b.cpu, b.ram, b.free
        ));
        if let Some(mib) = b.disk_mib {
            text.push_str(&format!("   disk {mib} MiB free"));
        }
        if b.pressure {
            text.push_str("   PRESSURE");
        }
        if health.storage.last_error.is_some() {
            text.push_str("   integrity alert");
        }
        if health.storage.repairs > 0 {
            text.push_str(&format!("   {} repaired", health.storage.repairs));
        }
        if !s.disks.is_empty() && maintenance::targets(s, roster).iter().any(|v| v == n) {
            text.push_str("   storage owner");
        }
    }
    if let Some(r) = w.next.as_ref().or(w.active.as_ref()) {
        let rows = rows(&r.deployment.bundle.project, &r.placement(), |slot, _| {
            if r.tasks.iter().any(|t| &t.slot == slot && s.ready(t)) {
                "ready"
            } else {
                "pending"
            }
        });
        text.push('\n');
        text.push_str(&report(r.deployment.bundle.project.name(), &rows, false).unwrap());
        if !r.deployment.cluster.autoscale.is_empty()
            && let Ok(summary) = scaling::report(s, false)
        {
            text.push('\n');
            text.push_str(&summary);
        }
    }
    for (n, tree) in &s.disks {
        let owner = w.writer(n).map_or("retained", |t| t.node.as_str());
        text.push_str(&format!(
            "\n  volume {n}   {owner}   {} bytes   version {}",
            tree.size(),
            tree.version
        ));
    }
    for (name, list) in &s.snapshots {
        if let Some(last) = list.last() {
            text.push_str(&format!(
                "\n  {name}   {} snapshots   latest {}",
                list.len(),
                last.version
            ));
        }
    }
    if let Some(db) = &s.depot
        && !s.disks.is_empty()
    {
        use std::sync::atomic::Ordering;
        text.push_str(&format!(
            "\nStorage   {}   compression {}   GC {}s   fence {}",
            w.policy
                .replicas
                .map_or("all voters".to_string(), |n| format!("{n} copies")),
            w.policy.compression,
            w.policy.gc_seconds,
            w.gc
        ));
        text.push_str(&format!("\nLeader writes   {} encoded bytes   {} sweeps   {} blocks removed   {} bytes reclaimed",db.encoded.load(Ordering::Relaxed),db.sweeps.load(Ordering::Relaxed),db.removed.load(Ordering::Relaxed),db.reclaimed.load(Ordering::Relaxed)));
        text.push_str(&format!(
            "\nBlocks on leader   {} bytes stored   {} bytes written   {} bytes sent   verified through {}",
            s.maintenance.stored_bytes,
            db.writes.load(Ordering::Relaxed),
            db.sent.load(Ordering::Relaxed),
            s.synced()
        ));
    }
    if let Some(err) = &w.error {
        text.push_str(&format!("\nPrevious rollout failed. {err}"));
    }
    if let Some(p) = problem {
        text.push_str(&format!("\nPlacement pending. {p}"));
    }
    text
}

pub(super) async fn run(
    t: Arc<Transport>,
    dir: &Path,
    shared: Shared,
    mut rx: mpsc::Receiver<Event>,
    mut out: Outgoing,
) -> Result<()> {
    let depot = blocks::Depot::node(dir)?;
    let mut journal = Journal::open(dir.join("state.locker-raft"))?;
    let store = Store::default();
    let mut config = raft::eraftpb::ConfState {
        voters: (1..=t.directory().genesis).collect(),
        ..Default::default()
    };
    {
        let mut state = shared.write().unwrap();
        if !journal.snapshot.is_empty() {
            let roster = journal::restore(&journal.snapshot, &mut state)?;
            t.install(roster)?;
            if !journal.legacy || state.disks.is_empty() {
                store.install(&journal.snapshot)?;
            }
            config = journal.snapshot.get_metadata().get_conf_state().clone();
        }
        for entry in journal.committed() {
            if entry.get_entry_type() == EntryType::EntryConfChange {
                let roster: Roster = serde_json::from_slice(&entry.context)?;
                (config.voters, config.learners) = roster.config();
                t.install(roster)?;
            }
            apply(&mut state, entry, false)?;
        }
        depot.reset(state.world.gc);
        depot.compress.store(
            state.world.policy.compression,
            std::sync::atomic::Ordering::Relaxed,
        );
        (
            state.maintenance.packs,
            state.maintenance.blocks,
            state.maintenance.stored_bytes,
        ) = depot.usage();
        state.depot = Some(depot.clone());
        if journal.legacy
            && journal.entries[journal.committed().len()..]
                .iter()
                .any(|entry| entry.context.as_ref() == disk::CONTEXT)
        {
            bail!(
                "uncommitted legacy volume edits. Finish the shutdown on Phase 6.3 before upgrading"
            )
        }
        if journal.legacy && !state.disks.is_empty() {
            // Convert committed inline bytes before publishing the new
            // checkpoint. A failed migration leaves the original log readable.
            depot.legacy(&mut state.disks)?;
            let count = journal.committed().len();
            let term = journal
                .committed()
                .last()
                .map_or(journal.snapshot.get_metadata().term, |e| e.term);
            let image = journal::encode(&state, &t.directory(), term)?;
            journal.entries.drain(..count);
            journal.replace(image)?;
            store.install(&journal.snapshot)?;
        }
        store.mem.wl().set_conf_state(config);
        store.mem.wl().append(&journal.entries)?;
        store.mem.wl().set_hardstate(journal.hard.clone());
    }
    wire::refresh(&t, &shared, &mut out);
    let config = Config {
        id: t.local_id,
        election_tick: 16,
        heartbeat_tick: 3,
        check_quorum: true,
        pre_vote: true,
        applied: journal.hard.commit,
        max_size_per_msg: 4 * 1024 * 1024,
        max_inflight_msgs: 8,
        ..Default::default()
    };
    let raw = RawNode::new(
        &config,
        store,
        &slog::Logger::root(slog::Discard, slog::o!()),
    )?;
    let _maintenance = maintenance::Task::start(t.clone(), shared.clone(), depot);
    let mut group = Group {
        raw,
        pending: None,
        admissions: BTreeMap::new(),
        transfers: BTreeMap::new(),
        journal,
        checkpoints: checkpoint::Checkpoints::default(),
        out,
        shared,
        t,
        since: Instant::now(),
        leader_since: Instant::now(),
        problem: None,
        last_balance: Instant::now(),
        scaler: scaling::Controller::default(),
        last_gc: Instant::now(),
        pressure: vec![],
    };
    let mut tick = Instant::now();
    loop {
        // Scale Raft and health reporting together. Only a committed
        // policy changes the cadence. The default remains a 100 ms tick.
        let period = group.shared.read().unwrap().failover() / 30;
        if tick.elapsed() >= period {
            group.raw.tick();
            group.transfers.retain(|id, at| {
                if at.elapsed() < Duration::from_secs(4) {
                    return true;
                }
                if group
                    .raw
                    .raft
                    .prs()
                    .get(*id)
                    .is_some_and(|p| p.pending_snapshot > 0)
                {
                    group.raw.report_snapshot(*id, SnapshotStatus::Failure);
                }
                false
            });
            tick = Instant::now();
            if let Err(e) = group.reconcile() {
                group.problem = Some(e.to_string());
            }
        }
        group.flush()?;
        let wait = period
            .saturating_sub(tick.elapsed())
            .min(Duration::from_millis(50));
        match tokio::time::timeout(wait, rx.recv()).await {
            #[cfg(test)]
            Ok(Some(Event::Transfer(id))) => group.raw.transfer_leader(id),
            Ok(Some(Event::Peer(message))) => {
                if group
                    .t
                    .directory()
                    .members
                    .values()
                    .any(|p| p.id == message.from)
                {
                    group.raw.step(message)?;
                }
            }
            Ok(Some(Event::Disk(epoch, record, tx))) => {
                if let Err(e) = group.storage(epoch, record, tx) {
                    group.problem = Some(e.to_string());
                }
            }
            Ok(Some(Event::Client(req, tx))) => {
                if group.raw.raft.state == StateRole::Leader
                    && let Request::Coordinate(action) = *req
                {
                    group.coordinate(action, tx);
                    continue;
                }
                if let Request::Storage { json } = *req
                    && group.raw.raft.state == StateRole::Leader
                {
                    let s = group.shared.read().unwrap();
                    if group.t.directory().majority(&s) {
                        let view = maintenance::View::capture(&s, &group.t);
                        let shared = group.shared.clone();
                        let t = group.t.clone();
                        tokio::spawn(async move {
                            let reply = view
                                .report(t, shared, json)
                                .await
                                .map(Reply::Text)
                                .unwrap_or_else(|e| Reply::Error(format!("{e:#}")));
                            let _ = tx.send(reply);
                        });
                        continue;
                    }
                }
                let reply = group
                    .command(*req)
                    .unwrap_or_else(|e| Reply::Error(format!("{e:#}")));
                let _ = tx.send(reply);
            }
            Ok(None) => bail!("peer listener stopped"),
            Err(_) => {}
        }
    }
}
#[cfg(test)]
pub(super) fn replay(path: &Path) -> Result<state::World> {
    Ok(replay_data(path)?.world)
}
#[cfg(test)]
pub(super) fn replay_data(path: &Path) -> Result<Data> {
    let j = Journal::open(path.to_owned())?;
    let mut state = Data::default();
    if !j.snapshot.is_empty() {
        journal::restore(&j.snapshot, &mut state)?;
    }
    for e in j.committed() {
        apply(&mut state, e, false)?;
    }
    Ok(state)
}

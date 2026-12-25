//! Immutable pages travel outside Raft. Storage fences prevent a writer
//! from committing an upload that overlapped a sweep or membership change.
use super::*;
pub(super) use depot::Depot;
use locker_core::storage::{Edit, LARGE_PAGE, PAGE};
use std::sync::atomic::Ordering;
use tokio::task::JoinSet;
pub(super) const BATCH: usize = 128;
pub(super) type Batch = BTreeMap<String, Vec<u8>>;
pub(super) type Stamp = (u64, u64, locker_core::StoragePolicy);

impl Depot {
    pub fn legacy(&self, trees: &mut disk::Pool) -> Result<()> {
        for tree in trees.values_mut() {
            for f in tree.files.values_mut().filter(|f| !f.data.is_empty()) {
                let mut batch = Batch::new();
                f.length = f.size() as u64;
                for (i, bytes) in f.data.chunks(PAGE).enumerate() {
                    let id = digest(bytes);
                    f.blocks.insert(i as u32, (id.clone(), bytes.len() as u32));
                    batch.insert(id, bytes.to_vec());
                }
                self.save(&batch)?;
                f.data = vec![];
            }
        }
        Ok(())
    }
}

pub(super) fn put_frame(buf: &mut Vec<u8>, bytes: &[u8], compress: bool) -> Result<()> {
    ensure!(
        (1..=LARGE_PAGE).contains(&bytes.len()),
        "invalid block length"
    );
    let encoded = depot::encode(bytes, compress)?;
    let tag = if encoded.len() < bytes.len() {
        1 << 31
    } else {
        0
    };
    buf.extend(((encoded.len() as u32) | tag).to_be_bytes());
    buf.extend_from_slice(&encoded);
    Ok(())
}
pub(super) fn pack(batch: &Batch, compress: bool) -> Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(batch.values().map(|b| b.len() + 4).sum());
    for b in batch.values() {
        put_frame(&mut buf, b, compress)?;
    }
    Ok(buf)
}
// Authenticate the uncompressed identity and reuse the encoded payload on
// every disk. Bound both individual extents and the decoded batch.
pub(super) fn parse(mut buf: &[u8]) -> Result<Vec<depot::Encoded<'_>>> {
    ensure!(buf.len() <= BATCH * (LARGE_PAGE + 4), "oversized batch");
    let mut records = Vec::new();
    let mut total = 0;
    while !buf.is_empty() {
        ensure!(buf.len() >= 4 && records.len() < 257, "bad batch");
        let n = u32::from_be_bytes(buf[..4].try_into().unwrap());
        let len = (n & 0x7fff_ffff) as usize;
        ensure!(
            (1..=LARGE_PAGE).contains(&len) && buf.len() >= len + 4,
            "invalid extent"
        );
        let body = &buf[4..4 + len];
        let compressed = n >> 31 != 0;
        let decoded;
        let bytes = if compressed {
            decoded = depot::decode(body)?;
            &decoded[..]
        } else {
            body
        };
        total += bytes.len();
        ensure!(total <= BATCH * LARGE_PAGE, "oversized decoded batch");
        records.push(depot::Encoded {
            id: digest(bytes),
            bytes: body,
            compressed,
            raw: bytes.len(),
        });
        buf = &buf[len + 4..];
    }
    Ok(records)
}
pub(super) fn unpack(buf: &[u8]) -> Result<Batch> {
    parse(buf)?
        .into_iter()
        .map(|b| {
            Ok((
                b.id,
                if b.compressed {
                    depot::decode(b.bytes)?
                } else {
                    b.bytes.to_vec()
                },
            ))
        })
        .collect()
}
pub(super) fn select(depot: &Depot, ids: &[String]) -> Result<Batch> {
    ensure!(ids.len() <= BATCH, "too many pages requested");
    Ok(ids
        .iter()
        .filter_map(|id| Some((id.clone(), depot.read(id).ok()?)))
        .collect())
}
pub(super) fn depot(s: &state::Shared) -> Result<Arc<Depot>> {
    s.read().unwrap().depot.clone().context("starting storage")
}

pub(super) async fn fetch(t: &Transport, ids: &[String]) -> Result<Batch> {
    let out = fetch_available(t, ids).await?;
    ensure!(
        ids.iter().all(|id| out.contains_key(id)),
        "committed block unavailable"
    );
    Ok(out)
}

// Keep recoverable pages even if a different digest has no surviving copy.
pub(super) async fn fetch_available(t: &Transport, ids: &[String]) -> Result<Batch> {
    from_peers(
        t,
        ids,
        t.directory().voters().cloned().collect(),
        Duration::from_secs(6),
    )
    .await
}

pub(super) async fn fetch_repair(
    t: &Transport,
    shared: &state::Shared,
    ids: &[String],
) -> Result<Batch> {
    let mut peers: Vec<_> = t.directory().voters().cloned().collect();
    {
        let s = shared.read().unwrap();
        peers.sort_by_key(|n| match s.health(n) {
            Some(h) if h.synced > 0 && !h.storage.repairing && h.storage.last_error.is_none() => 0,
            Some(_) => 1,
            None => 2,
        });
    }
    // Bound a silent source during the liveness detection window.
    // Keep repairs serial so a hedge cannot bypass the receive budget.
    let deadline = shared.read().unwrap().failover() / 2;
    from_peers(t, ids, peers, deadline).await
}

async fn from_peers(
    t: &Transport,
    ids: &[String],
    peers: Vec<String>,
    deadline: Duration,
) -> Result<Batch> {
    let mut out = Batch::new();
    for n in peers.iter().filter(|n| **n != t.id.name) {
        let missing: Vec<_> = ids
            .iter()
            .filter(|id| !out.contains_key(*id))
            .cloned()
            .collect();
        if missing.is_empty() {
            break;
        }
        if let Ok(Ok(batch)) = tokio::time::timeout(deadline, wire::get(t, n, &missing)).await {
            for (id, bytes) in batch {
                ensure!(missing.contains(&id), "unexpected page");
                out.insert(id, bytes);
            }
        }
    }
    Ok(out)
}

// A replacement may need to read from a surviving copy before the
// background rebuild finishes. Race a stalled source against the next
// voter. Only foreground reads can issue overlapping requests.
async fn foreground(t: &Arc<Transport>, ids: &[String]) -> Result<Batch> {
    let roster = t.directory();
    let mut peers = roster
        .voters()
        .filter(|n| **n != t.id.name)
        .cloned()
        .collect::<Vec<_>>()
        .into_iter();
    let mut work = JoinSet::new();
    let mut out = Batch::new();
    loop {
        if let Some(n) = peers.next() {
            let wanted: Vec<_> = ids
                .iter()
                .filter(|id| !out.contains_key(*id))
                .cloned()
                .collect();
            let t = t.clone();
            work.spawn(async move { wire::get(&t, &n, &wanted).await });
        }
        let result = if peers.len() > 0 {
            match tokio::time::timeout(Duration::from_millis(20), work.join_next()).await {
                Ok(res) => res,
                Err(_) => continue,
            }
        } else {
            work.join_next().await
        };
        let Some(result) = result else { break };
        if let Ok(Ok(batch)) = result {
            for (id, bytes) in batch {
                ensure!(ids.contains(&id), "unexpected page");
                out.insert(id, bytes);
            }
            if ids.iter().all(|id| out.contains_key(id)) {
                return Ok(out);
            }
        }
    }
    bail!("committed block unavailable")
}

async fn load(t: &Arc<Transport>, store: &Depot, ids: &[String]) -> Result<Batch> {
    let mut out = Batch::new();
    for chunk in ids.chunks(BATCH) {
        out.extend(select(store, chunk)?);
    }
    let missing: Vec<_> = ids
        .iter()
        .filter(|id| !out.contains_key(*id))
        .cloned()
        .collect();
    if !missing.is_empty() {
        let mut extra = Batch::new();
        for chunk in missing.chunks(BATCH) {
            extra.extend(foreground(t, chunk).await?);
        }
        out.extend(extra);
    }
    Ok(out)
}

// The preferred owner's PUSH can still be in flight when a spare wins.
// Hold a short, bounded suffix of small writes for that owner. Nothing in
// this queue counts toward durability or blocks a foreground write.
type Payload = Arc<Vec<u8>>;
pub(super) struct SlowPush {
    stamp: Stamp,
    tx: tokio::sync::mpsc::Sender<Payload>,
}

async fn deliver(t: &Transport, db: &Arc<Depot>, name: &str, gc: u64, body: Payload) -> Result<()> {
    if t.id.name == name {
        let db = db.clone();
        tokio::task::spawn_blocking(move || db.receive(&body, Some(gc))).await??;
    } else {
        wire::push(t, name, gc, &body).await?;
        db.sent.fetch_add(body.len() as u64, Ordering::Relaxed);
    }
    Ok(())
}

impl SlowPush {
    fn follow(&self, stamp: Stamp, body: &Payload) {
        // At most 32 small frames (2 MiB) per slow owner. A long outage,
        // overflow or a new storage fence falls back to normal repair.
        if stamp == self.stamp && body.len() <= recovery::BURST {
            let _ = self.tx.try_send(body.clone());
        }
    }

    fn finish(
        mut work: JoinSet<Result<usize>>,
        shared: &state::Shared,
        t: &Arc<Transport>,
        db: &Arc<Depot>,
        stamp: Stamp,
        pending: impl Iterator<Item = (usize, String)>,
    ) {
        let roster = t.directory();
        let mut queues = BTreeMap::new();
        {
            let mut s = shared.write().unwrap();
            s.slow_pushes
                .retain(|name, _| roster.members.contains_key(name));
            for (i, name) in pending {
                let (tx, rx) = tokio::sync::mpsc::channel(32);
                s.slow_pushes.insert(
                    name.clone(),
                    SlowPush {
                        stamp,
                        tx: tx.clone(),
                    },
                );
                queues.insert(i, (name, tx, rx));
            }
        }
        if queues.is_empty() {
            return;
        }
        let (shared, t, db) = (shared.clone(), t.clone(), db.clone());
        tokio::spawn(async move {
            let finish = async {
                let mut tails = JoinSet::new();
                while let Some(result) = work.join_next().await {
                    let Ok(Ok(i)) = result else { continue };
                    let Some((name, tx, mut rx)) = queues.remove(&i) else {
                        continue;
                    };
                    // Only a durable reply reopens the fast path. A heartbeat
                    // may already have cleared or replaced this particular hint.
                    {
                        let mut s = shared.write().unwrap();
                        if s.slow_pushes
                            .get(&name)
                            .is_some_and(|p| p.tx.same_channel(&tx))
                        {
                            s.slow_pushes.remove(&name);
                        }
                    }
                    rx.close();
                    let (t, db) = (t.clone(), db.clone());
                    tails.spawn(async move {
                        while let Some(body) = rx.recv().await {
                            if t.directory().epoch != stamp.0
                                || deliver(&t, &db, &name, stamp.1, body).await.is_err()
                            {
                                break;
                            }
                        }
                    });
                }
                while tails.join_next().await.is_some() {}
            };
            let _ = tokio::time::timeout(Duration::from_millis(500), finish).await;
        });
    }
}

// Prefer stable owners, then fall back to spares. Explicit copy counts wait
// for every requested copy. The default fans out and waits for a majority.
async fn replicate(
    t: &Arc<Transport>,
    depot: &Arc<Depot>,
    batch: Batch,
    stamp: Stamp,
    shared: &state::Shared,
) -> Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let (epoch, gc, policy) = stamp;
    let roster = t.directory();
    ensure!(epoch == roster.epoch, "membership changed");
    let payload = Arc::new(pack(&batch, policy.compression)?);
    drop(batch);
    let mut work = JoinSet::new();
    let count = roster.voters().count();
    let wanted = policy.replicas.unwrap_or(count / 2 + 1);
    let mut targets = {
        let s = shared.read().unwrap();
        let mut names = locality::ranked(&s.world, &roster);
        names.retain(|n| locality::allowed(&s, n));
        names
    };
    let mut hedge_ms = policy.write_hedge_ms;
    if policy.replicas.is_some() {
        let s = shared.read().unwrap();
        if policy.adaptive_recovery
            && targets
                .iter()
                .any(|n| s.health(n).is_some_and(|h| h.storage.repairing))
        {
            hedge_ms = hedge_ms.min((2 * policy.write_target_us).div_ceil(1000));
        }
        // Avoid waiting for a dead owner's socket timeout when a live spare
        // is available. A health report alone never counts as a write ack.
        if policy.adaptive_recovery && !s.slow_pushes.is_empty() {
            for name in targets.iter().take(wanted) {
                if let Some(p) = s.slow_pushes.get(name) {
                    p.follow(stamp, &payload);
                }
            }
        }
        targets.sort_by_key(|peer| {
            (
                s.stats.contains_key(peer) && s.health(peer).is_none(),
                policy.adaptive_recovery && s.slow_pushes.contains_key(peer),
            )
        });
    }
    let mut peers = targets.iter().enumerate();
    let mut pending = vec![false; targets.len()];
    let mut ack = 0;
    let mut parallel = policy.replicas.unwrap_or(count);
    let interval = Duration::from_millis(hedge_ms);
    let mut hedge = tokio::time::Instant::now() + interval;
    loop {
        while work.len() + ack < parallel {
            let Some((index, name)) = peers.next() else {
                break;
            };
            pending[index] = true;
            let n = name.clone();
            let (t, body, db) = (t.clone(), payload.clone(), depot.clone());
            work.spawn(async move {
                deliver(&t, &db, &n, gc, body).await?;
                Ok::<_, anyhow::Error>(index)
            });
        }
        // Two silent owners need two spares. Stagger extra requests,
        // trying each voter at most once, and count durable replies only.
        let result = if hedge_ms > 0 && peers.len() > 0 {
            match tokio::time::timeout_at(hedge, work.join_next()).await {
                Ok(res) => res,
                Err(_) => {
                    hedge = tokio::time::Instant::now() + interval;
                    let extra = (wanted - ack).min(peers.len()).min(2);
                    parallel += extra;
                    shared.write().unwrap().maintenance.write_hedges += extra as u64;
                    continue;
                }
            }
        } else {
            work.join_next().await
        };
        let Some(result) = result else {
            break;
        };
        if let Ok(Ok(i)) = result {
            pending[i] = false;
            ack += 1;
        }
        if ack >= wanted {
            if policy.replicas.is_none() {
                work.detach_all();
            } else if policy.adaptive_recovery && parallel > wanted {
                let lagging = targets
                    .iter()
                    .take(wanted)
                    .enumerate()
                    .filter(|(i, _)| pending[*i])
                    .map(|(i, name)| (i, name.clone()));
                SlowPush::finish(work, shared, t, depot, stamp, lagging);
            }
            return Ok(());
        }
    }
    bail!("insufficient durable replicas")
}

pub(super) fn owner(t: &Transport, s: &state::Data, allow_spares: bool) -> bool {
    let w = &s.world;
    let roster = t.directory();
    if !locality::allowed(s, &t.id.name) {
        return false;
    }
    if w.goal.is_some() || w.draining || w.next.is_some() {
        return true;
    }
    let Some(n) = w.policy.replicas else {
        return true;
    };
    // A spare copies the entire protected set on loss of a preferred
    // owner, including unchanged files and saved versions. Only the leader
    // can authorize dropping those copies after the preferred set recovers.
    locality::ranked(w, &roster)
        .iter()
        .filter(|peer| {
            locality::allowed(s, peer)
                && (!allow_spares || **peer == t.id.name || s.health(peer).is_some())
        })
        .take(n)
        .any(|peer| *peer == t.id.name)
}
// Merge an unaligned byte write into just the affected pages. A shortened
// page is padded with zeros, including after truncate followed by growth.
pub(super) async fn prepare(
    t: &Arc<Transport>,
    s: &state::Shared,
    record: &mut disk::Record,
) -> Result<Stamp> {
    let epoch = {
        let state = s.read().unwrap();
        (t.directory().epoch, state.world.gc, state.world.policy)
    };
    let Some(change) = record.call.change.as_ref() else {
        return Ok(epoch);
    };
    let Edit::Write { ino, offset, data } = &change.edit else {
        ensure!(
            !matches!(change.edit, Edit::Patch { .. }),
            "remote patch refused"
        );
        return Ok(epoch);
    };
    ensure!(!data.is_empty(), "empty write");
    let start = *offset as usize;
    let end = start.checked_add(data.len()).context("invalid write")?;
    let stride = {
        let state = s.read().unwrap();
        // Let the Raft loop fence stale writers or confirm the exact
        // previous mutation without uploading any pages a second time.
        if record.quota(&state).is_none() {
            return Ok(epoch);
        }
        state.disks[&record.call.volume].page_bytes
    };
    let first = start / stride;
    let last = (end - 1) / stride;
    let (depot, prev) = {
        let s = s.read().unwrap();
        ensure!(
            s.leader.as_ref() == Some(&t.id.name) && record.quota(&s).is_some(),
            "invalid storage assignment"
        );
        let f = &s.disks[&record.call.volume].files[ino];
        let prev: Vec<_> = (first..=last)
            .map(|i| f.blocks.get(&(i as u32)).cloned())
            .collect();
        (s.depot.clone().context("storage unavailable")?, prev)
    };
    let need: Vec<_> = prev
        .iter()
        .enumerate()
        .filter_map(|(i, page)| {
            let pos = (first + i) * stride;
            let (id, n) = page.as_ref()?;
            (start > pos || end < pos + *n as usize).then(|| id.clone())
        })
        .collect();
    let old = load(t, &depot, &need).await?;
    let mut batch = Batch::new();
    let mut pages = vec![];
    for (i, page) in prev.iter().enumerate() {
        let pos = (first + i) * stride;
        let a = start.saturating_sub(pos);
        let b = (end - pos).min(stride);
        let mut buf = vec![0; b];
        if let Some((id, n)) = page
            && let Some(src) = old.get(id)
        {
            ensure!(*n as usize <= src.len(), "invalid page extent");
            buf.resize(b.max(*n as usize), 0);
            buf[..*n as usize].copy_from_slice(&src[..*n as usize]);
        }
        buf[a..b].copy_from_slice(&data[pos + a - start..pos + b - start]);
        let id = digest(&buf);
        let span = (id.clone(), buf.len() as u32);
        if Some(&span) != page.as_ref() {
            batch.insert(id, buf);
        }
        pages.push(span);
    }
    let edit = Edit::Patch {
        ino: *ino,
        first: first as u32,
        end: end as u64,
        pages,
    };
    replicate(t, &depot, batch, epoch, s).await?;
    record.call.change.as_mut().unwrap().edit = edit;
    Ok(epoch)
}

#[cfg(target_os = "linux")]
pub(super) async fn read(
    t: &Arc<Transport>,
    s: &state::Shared,
    name: &str,
    key: &str,
    q: locker_core::storage::Fetch,
) -> Result<Vec<u8>> {
    ensure!(
        q.size as usize <= locker_core::storage::CHUNK,
        "read too large"
    );
    let deadline = Instant::now();
    let (pages, len, stride) = loop {
        {
            let state = s.read().unwrap();
            ensure!(
                state
                    .world
                    .writer(name)
                    .is_some_and(|p| p.key == key && p.node == t.id.name),
                "retired writer"
            );
            if let Some(tree) = state.disks.get(name)
                && tree.version >= q.version
            {
                ensure!(tree.version == q.version, "stale read");
                let f = tree.files.get(&q.ino).context("missing inode")?;
                let len = (f.size().saturating_sub(q.offset as usize)).min(q.size as usize);
                if len == 0 {
                    return Ok(vec![]);
                }
                let stride = tree.page_bytes;
                let first = q.offset as usize / stride;
                let last = (q.offset as usize + len - 1) / stride;
                break (
                    f.blocks
                        .range(first as u32..=last as u32)
                        .map(|(i, p)| (*i, p.clone()))
                        .collect::<Vec<_>>(),
                    len,
                    stride,
                );
            }
        }
        ensure!(
            deadline.elapsed() < Duration::from_secs(5),
            "waiting for local metadata"
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    };
    let db = depot(s)?;
    let data = load(
        t,
        &db,
        &pages.iter().map(|(_, p)| p.0.clone()).collect::<Vec<_>>(),
    )
    .await?;
    let mut out = vec![0; len];
    let offset = q.offset as usize;
    for (i, (id, n)) in pages {
        let pos = i as usize * stride;
        let a = offset.max(pos);
        let b = (offset + len).min(pos + n as usize);
        ensure!(data[&id].len() >= n as usize, "bad page");
        if b > a {
            out[a - offset..b - offset].copy_from_slice(&data[&id][a - pos..b - pos]);
        }
    }
    Ok(out)
}

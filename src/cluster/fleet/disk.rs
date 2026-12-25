//! A mount is a committed read barrier and a new write generation.
//! Mutations use both the assignment key and a monotonically increasing
//! per-volume version. A delayed packet can never overwrite a newer writer.
use super::*;
use locker_core::storage::{Answer, Mutation, Tree};
pub(super) type Pool = BTreeMap<String, Tree>;
pub(super) const CONTEXT: &[u8] = b"locker-storage-v1";

#[derive(Serialize, Deserialize)]
pub(super) struct Call {
    pub volume: String,
    pub key: String,
    pub change: Option<Mutation>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Record {
    pub node: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
    #[serde(skip)]
    pub retry: bool,
    pub call: Call,
}
impl Record {
    // Only a retry of the same bytes from the current assignment can
    // confirm an ambiguous commit. A fresh mount invalidates this proof.
    pub fn duplicate(&self, s: &state::Data) -> bool {
        let c = &self.call;
        self.retry
            && self.receipt.is_some()
            && s.world.receipts.get(&c.volume) == self.receipt.as_ref()
            && s.world
                .writer(&c.volume)
                .is_some_and(|w| w.node == self.node && w.key == c.key)
            && c.change.as_ref().is_some_and(|m| {
                s.disks
                    .get(&c.volume)
                    .is_some_and(|tree| m.version.checked_add(1) == Some(tree.version))
            })
    }

    pub fn quota(&self, s: &state::Data) -> Option<usize> {
        let task = s.world.writer(&self.call.volume)?;
        if task.node != self.node || task.key != self.call.key {
            return None;
        }
        let limit = task.volume.as_ref()?.1;
        if s.disks
            .get(&self.call.volume)
            .is_some_and(|tree| tree.size() > limit)
        {
            return None;
        }
        if let Some(m) = &self.call.change {
            s.disks.get(&self.call.volume)?.check(m, limit).ok()?;
        }
        Some(limit)
    }
    pub fn commit(self, s: &mut state::Data, respond: bool) -> Result<Answer> {
        let limit = self.quota(s).context("invalid committed storage command")?;
        if let Some(id) = self.receipt {
            s.world.receipts.insert(self.call.volume.clone(), id);
        } else {
            s.world.receipts.remove(&self.call.volume);
        }
        let tree = s.disks.entry(self.call.volume).or_insert_with(|| Tree {
            page_bytes: locker_core::storage::page_size(limit),
            ..Default::default()
        });
        if let Some(m) = self.call.change {
            // Each voter observes committed writes, including voters that
            // never host the application. Do not count journal replay.
            if s.depot.is_some() && matches!(m.edit, locker_core::storage::Edit::Patch { .. }) {
                s.last_write = Some(Instant::now());
            }
            tree.apply(m, limit)
                .map_err(|e| anyhow::anyhow!("replicated file error: {e:?}"))?;
        } else {
            tree.version += 1;
            if respond {
                return Ok(Answer::Mounted {
                    tree: tree.clone(),
                    limit,
                    batch: s.world.next.as_ref().map_or(s.world.policy.batch_kib, |r| {
                        r.deployment.cluster.storage_policy.batch_kib
                    }) * 1024,
                });
            }
        }
        Ok(Answer::Saved)
    }
}
pub(super) fn validate(s: &state::Data, c: &Cluster) -> Result<()> {
    // During a handoff the old deployment may keep writing for an
    // arbitrary time before the new one is admitted. Reserve both sets.
    let mut reserved: BTreeMap<_, _> = s.disks.iter().map(|(n, t)| (n.clone(), t.size())).collect();
    if let Some(r) = &s.world.active {
        for t in &r.tasks {
            if let Some((name, limit)) = &t.volume {
                reserved.insert(name.clone(), *limit);
            }
        }
    }
    for (n, k) in &c.storage {
        let size = *k as usize * 1024;
        ensure!(
            reserved.get(n).is_none_or(|old| size >= *old),
            "storage for {n} is below the live reservation or retained contents. Stop the service before shrinking its reservation"
        );
        reserved.insert(n.clone(), size);
    }
    let pages: usize = reserved
        .iter()
        .map(|(n, size)| {
            size.div_ceil(
                s.disks
                    .get(n)
                    .map_or_else(|| locker_core::storage::page_size(*size), |d| d.page_bytes),
            )
        })
        .sum();
    ensure!(
        pages <= locker_core::storage::MAX_PAGES
            && reserved.len() <= 16
            && reserved.values().sum::<usize>() <= locker_core::storage::MAX_KIB as usize * 1024,
        "fleet storage including live and retained volumes exceeds 2097152 KiB, 65536 blocks or 16 names. Existing volumes retain their original block size"
    );
    Ok(())
}

pub(super) fn preview(
    mut report: String,
    json: bool,
    project: &Project,
    spec: &Cluster,
    live: Option<&BTreeMap<String, schedule::Budget>>,
    placement: &Placement,
) -> Result<String> {
    if !spec.global.is_empty() {
        let counts: std::collections::BTreeMap<_, _> = spec
            .global
            .iter()
            .map(|name| {
                (
                    name,
                    placement
                        .keys()
                        .filter(|slot| slot.service == *name)
                        .count(),
                )
            })
            .collect();
        if json {
            let mut doc: serde_json::Value = serde_json::from_str(&report)?;
            doc["global"] = serde_json::to_value(counts)?;
            report = serde_json::to_string_pretty(&doc)?;
        } else {
            for (name, count) in counts {
                report.push_str(&format!("\n  global {name}   {count} eligible nodes"));
            }
        }
    }
    if let Some(edge) = &spec.ingress {
        if json {
            let mut doc: serde_json::Value = serde_json::from_str(&report)?;
            doc["ingress"] = serde_json::to_value(edge)?;
            report = serde_json::to_string_pretty(&doc)?;
        } else {
            if let Some(addr) = edge.http {
                report.push_str(&format!("\n  HTTP   {addr}"));
            }
            if let Some(addr) = edge.https {
                report.push_str(&format!("\n  HTTPS   {addr}   {:?}", edge.tls));
            }
            for r in &edge.routes {
                report.push_str(&format!("\n  {}{} -> {}", r.host, r.path, r.service));
                if let Some(name) = &r.canary {
                    report.push_str(&format!("   {name} {}%", r.canary_percent));
                }
                if let Some(rate) = r.rate_per_second {
                    report.push_str(&format!(
                        "   {rate}/s per IP   burst {}",
                        r.burst.unwrap_or(rate)
                    ));
                }
            }
        }
    }
    if !spec.autoscale.is_empty() || spec.balance != locker_core::Balance::RoundRobin {
        if json {
            let mut doc: serde_json::Value = serde_json::from_str(&report)?;
            doc["balance"] = serde_json::to_value(spec.balance)?;
            doc["autoscale"] = serde_json::to_value(&spec.autoscale)?;
            if let Some(a) = &spec.availability {
                doc["local_availability"] = serde_json::to_value(a)?;
            }
            report = serde_json::to_string_pretty(&doc)?;
        } else {
            report.push_str(&format!("\n  TCP balancing   {:?}", spec.balance));
            for (name, p) in &spec.autoscale {
                report.push_str(&format!("\n  autoscale {name}   {}..{} replicas   {} connections each   up {}s   down {}s",p.min,p.max,p.target_connections,p.scale_up_seconds,p.scale_down_seconds));
            }
            if spec.availability.is_some() {
                report.push_str("\n  local HTTP test   locker fleet availability");
            }
        }
    }
    if spec.storage.is_empty() {
        return Ok(report);
    }
    let owners = locality::candidates(spec, live);
    let standby = schedule::standbys(project, spec, live, placement);
    let mut volumes = BTreeMap::new();
    for (name, service) in &project.workload().services {
        if let Some(v) = service.volumes.first() {
            let kib = spec.storage[&v.name];
            let page = locker_core::storage::page_size(kib as usize * 1024);
            let policy = spec.storage_policy;
            if json {
                volumes.insert(&v.name,serde_json::json!({"writer":name,"mount":v.target,"kib":kib,"replication":"blocks","preferred_owners":owners,"warm_standbys":standby.get(&v.name).cloned().unwrap_or_default(),"page_bytes":page,"policy":policy,"protection":spec.protection.get(&v.name)}));
            } else {
                report.push_str(&format!(
                    "\n  volume {}   {} KiB   single writer {name}   {}   {} KiB blocks",
                    v.name,
                    kib,
                    v.target,
                    page / 1024
                ));
                if let Some(nodes) = standby.get(&v.name) {
                    report.push_str(&format!(
                        "\n    warm standbys   {}/{}   {}",
                        nodes.len(),
                        policy.warm_standbys,
                        nodes.join(", ")
                    ));
                }
            }
        }
    }
    if !json {
        let p = spec.storage_policy;
        report.push_str(&format!(
            "\n  storage   {}   compression {}   batch {} KiB   GC every {}s",
            p.replicas.map_or_else(
                || "all voters, majority ack".to_owned(),
                |r| format!("{r} copies")
            ),
            p.compression,
            p.batch_kib,
            p.gc_seconds
        ));
        report.push_str(&format!("\n  preferred owners   {}   prefer local {}   disk floor {} MiB   async checkpoint every {} entries",owners.join(", "),p.prefer_local,p.min_free_mib,p.checkpoint_entries));
        report.push_str(&format!(
            "\n  integrity   every {}s   {} blocks per batch   pressure GC {}s",
            p.scrub_seconds, p.scrub_batch, p.pressure_gc_seconds
        ));
        let cap = if p.repair_mib_per_sec == 0 {
            "unlimited".to_string()
        } else {
            format!("{} MiB/s per receiver", p.repair_mib_per_sec)
        };
        report.push_str(&format!(
            "\n  recovery   {cap}   adaptive scrub {}   write hedge {} ms",
            p.adaptive_scrub, p.write_hedge_ms
        ));
        report.push_str(&format!(
            "\n  failover   peer expiry {} ms   write retry budget {} ms",
            p.failover_ms, p.write_retry_ms
        ));
        if p.adaptive_failover {
            report.push_str(&format!(
                "\n  adaptive peer expiry   {}..{} ms",
                detector::floor(p.failover_ms),
                p.failover_ms
            ));
        }
        if p.predictive_standbys {
            report.push_str("\n  predictive standbys   live link stability and disk headroom");
        }
        if let Some(plan) = &spec.chaos {
            report.push_str(&format!(
                "\n  local drill only   locker fleet chaos   {}   {}s load each   target <{} ms",
                plan.scenarios.join(", "),
                plan.load_seconds,
                plan.max_failover_ms
            ));
        }
        if p.adaptive_recovery && p.repair_mib_per_sec > 0 {
            report.push_str(&format!(
                "\n  dynamic recovery   floor {} MiB/s   write target {} us",
                recovery::floor(&p),
                p.write_target_us
            ));
        }
        for (name, p) in &spec.protection {
            if let Some(every) = p.every_seconds {
                report.push_str(&format!(
                    "\n  backup {name}   every {every}s via operator   {}",
                    p.backup_dir
                ));
            }
        }
    }
    if json {
        let mut doc: serde_json::Value = serde_json::from_str(&report)?;
        doc["storage"] = serde_json::to_value(volumes)?;
        if let Some(plan) = &spec.chaos {
            doc["local_chaos"] = serde_json::to_value(plan)?;
        }
        report = serde_json::to_string_pretty(&doc)?;
    }
    Ok(report)
}

// Bound the whole operation, including hung streams. A lost response may
// be retried on the next leader. An explicit fence always stops the mount.
#[cfg(any(test, target_os = "linux"))]
pub(super) async fn submit(t: &Transport, s: &state::Shared, call: &Call) -> Result<Answer> {
    let policy = s.read().unwrap().world.policy;
    let budget = Duration::from_millis(policy.write_retry_ms);
    let attempt = Duration::from_millis(policy.failover_ms);
    tokio::time::timeout(budget, async {
        let mut backoff = 1;
        let mut uncertain = false;
        loop {
            let leader = {
                let state = s.read().unwrap();
                if !state
                    .world
                    .writer(&call.volume)
                    .is_some_and(|w| w.node == t.id.name && w.key == call.key)
                {
                    return Answer::Fenced;
                }
                state.leader.clone()
            };
            if let Some(n) = leader {
                let exchange = wire::exchange(t, &n, call, uncertain);
                tokio::pin!(exchange);
                let started = Instant::now();
                loop {
                    // Notice a new leader on a silent connection without
                    // delaying the normal single round trip.
                    match tokio::time::timeout(Duration::from_millis(25), &mut exchange).await {
                        Ok(Ok(Answer::Retry)) => break,
                        Ok(Ok(answer)) => return answer,
                        Err(_)
                            if started.elapsed() < attempt
                                && s.read().unwrap().leader.as_ref() == Some(&n) =>
                        {
                            continue;
                        }
                        _ => {
                            uncertain = call.change.is_some();
                            break;
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(backoff)).await;
            backoff = (backoff * 2).min(16);
        }
    })
    .await
    .context("storage quorum unavailable")
}

// Each Linux supervisor gets a private socket in a fresh mode-0700
// directory. The volume name and assignment come from the worker, never
// from the filesystem client. No fleet credential crosses into a workload.
#[cfg(target_os = "linux")]
pub(super) fn socket(
    t: Arc<Transport>,
    s: state::Shared,
    key: String,
    volume: String,
    prepared: Option<tempfile::TempDir>,
) -> Result<tempfile::TempDir> {
    use locker_core::storage::MAX_FRAME;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = match prepared {
        Some(dir) => dir,
        None => socket_dir()?,
    };
    let listener = tokio::net::UnixListener::bind(dir.path().join("volume"))?;
    tokio::spawn(async move {
        let serve = async {
            let (mut stream, _) =
                tokio::time::timeout(Duration::from_secs(15), listener.accept()).await??;
            loop {
                let len = match stream.read_u32().await {
                    Ok(n) => n as usize,
                    Err(_) => return Ok::<_, anyhow::Error>(()),
                };
                ensure!(
                    len <= locker_core::storage::CHUNK + 1024,
                    "oversized filesystem operation"
                );
                let mut bytes = vec![0; len];
                stream.read_exact(&mut bytes).await?;
                if let Ok(q) = serde_json::from_slice::<locker_core::storage::Fetch>(&bytes) {
                    let data = blocks::read(&t, &s, &volume, &key, q).await?;
                    let buf = serde_json::to_vec(&Answer::Bytes(data))?;
                    stream.write_u32(buf.len() as u32).await?;
                    stream.write_all(&buf).await?;
                    continue;
                }
                let call = Call {
                    volume: volume.clone(),
                    key: key.clone(),
                    change: if bytes.first() == Some(&b'W') {
                        Some(Mutation::parse_write(&bytes).context("invalid write")?)
                    } else {
                        serde_json::from_slice(&bytes)?
                    },
                };
                let reply = submit(&t, &s, &call).await?;
                let bytes = serde_json::to_vec(&reply)?;
                ensure!(bytes.len() <= MAX_FRAME, "oversized volume");
                stream.write_u32(bytes.len() as u32).await?;
                stream.write_all(&bytes).await?;
            }
        };
        if let Err(e) = serve.await {
            eprintln!("volume {volume}: {e:#}");
        }
    });
    Ok(dir)
}

#[cfg(target_os = "linux")]
pub(super) fn socket_dir() -> Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    Ok(tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?)
}

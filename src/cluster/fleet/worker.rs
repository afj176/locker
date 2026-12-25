//! Runtime leases belong to the node, independent of who currently leads.
use super::super::lease::Lease;
use super::*;
use identity::Transport;
use schedule::Budget;
use state::{Health, Shared};
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::net::TcpListener;

pub(super) async fn run(t: Arc<Transport>, shared: Shared) {
    let meter = shared.read().unwrap().meter.clone();
    let lab = std::env::var_os("LOCKER_LAB_CHILD").is_some();
    let mut listeners = BTreeMap::<u16, tokio::task::JoinHandle<()>>::new();
    let mut starting = BTreeSet::new();
    #[cfg(target_os = "linux")]
    let mut standbys = standby::Pool::default();
    #[cfg(target_os = "linux")]
    let mut promoted = BTreeSet::new();
    let mut failures = BTreeMap::<String, (Instant, String)>::new();
    let (finished, mut results) = tokio::sync::mpsc::unbounded_channel::<(String, Result<Lease>)>();
    let drains = Arc::new(AtomicUsize::new(0));
    let mut draining_since = None;
    let mut last_quorum = None;
    let mut measured = Instant::now() - Duration::from_secs(2);
    let mut budget = Budget::default();
    loop {
        let (world, majority, quorum, voter) = {
            let s = shared.read().unwrap();
            let roster = t.directory();
            let voter = roster
                .members
                .get(&t.id.name)
                .is_some_and(|p| p.id == t.local_id && p.voter);
            let majority = roster.majority(&s);
            (
                s.world.clone(),
                majority,
                majority && s.leader.is_some(),
                voter,
            )
        };
        if quorum {
            last_quorum = Some(Instant::now());
        }
        let serving = voter && last_quorum.is_some_and(|at| at.elapsed() < Duration::from_secs(8));
        let wanted = if serving {
            let mut wanted = world.wanted(&t.id.name);
            // Keep a surviving writer through an election. Retire its
            // lease when this voter loses contact with a majority.
            if !majority {
                wanted.retain(|_, (d, slot)| d.replica(slot).volumes.is_empty());
            }
            wanted
        } else {
            BTreeMap::new()
        };
        let leaving = world.leaving(&t.id.name);
        let draining_ingress = if leaving {
            draining_since.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(10)
                && Arc::strong_count(&shared.read().unwrap().ingress) > 1
        } else {
            draining_since = None;
            false
        };
        let ports = if serving && (!leaving || draining_ingress) {
            world.ports()
        } else {
            BTreeSet::new()
        };
        let mut health = Health {
            applied: world.index,
            traffic: meter.sample(&world),
            ..Health::default()
        };
        if measured.elapsed() >= Duration::from_secs(1) {
            budget = Budget::detect();
            #[cfg(target_os = "linux")]
            if let Ok(db) = blocks::depot(&shared) {
                budget.disk_mib = db.available_mib();
            }
            measured = Instant::now();
        }
        health.budget = budget;
        #[cfg(target_os = "linux")]
        {
            promoted.retain(|key| wanted.contains_key(key));
            health.promoted.clone_from(&promoted);
        }
        listeners.retain(|p, handle| {
            if ports.contains(p) {
                true
            } else {
                shared.write().unwrap().publications.remove(p);
                handle.abort();
                false
            }
        });
        for port in ports {
            if let std::collections::btree_map::Entry::Vacant(entry) = listeners.entry(port) {
                // Colocated test voters use distinct ephemeral publications.
                match TcpListener::bind((Ipv4Addr::LOCALHOST, if lab { 0 } else { port })).await {
                    Ok(listener) => {
                        let Ok(addr) = listener.local_addr() else {
                            health.binding_error = Some("listener address unavailable".to_string());
                            continue;
                        };
                        shared
                            .write()
                            .unwrap()
                            .publications
                            .insert(port, addr.port());
                        entry.insert(tokio::spawn(wire::route(
                            listener,
                            port,
                            t.clone(),
                            Some(shared.clone()),
                        )));
                    }
                    Err(e) => health.binding_error = Some(format!("binding 127.0.0.1:{port}: {e}")),
                }
            }
        }
        let mut retiring = vec![];
        while let Ok((key, result)) = results.try_recv() {
            starting.remove(&key);
            match result {
                Ok(lease) => {
                    let old = shared.write().unwrap().local.insert(key, Arc::new(lease));
                    retiring.extend(old);
                }
                Err(e) => {
                    eprintln!("replica failed: {e:#}");
                    failures.insert(
                        key,
                        (Instant::now(), format!("{e:#}").chars().take(500).collect()),
                    );
                }
            }
        }
        failures.retain(|key, (at, _)| {
            wanted.contains_key(key) && at.elapsed() < Duration::from_secs(10)
        });
        let mut launches = vec![];
        {
            let mut s = shared.write().unwrap();
            s.local.retain(|key, l| {
                let keep = wanted.contains_key(key) && !l.endpoint.lost();
                if !keep {
                    retiring.push(l.clone());
                }
                keep
            });
            for (key, (d, slot)) in wanted {
                if let Some(l) = s.local.get(&key) {
                    if l.endpoint.ready() {
                        health.ready.insert(key);
                    }
                } else if let Some((_, error)) = failures.get(&key) {
                    health.failed.insert(key, error.clone());
                } else if health.binding_error.is_none()
                    && (!d.cluster.global.contains(&slot.service)
                        || (retiring.is_empty()
                            && drains.load(Ordering::Acquire) == 0
                            && starting.is_empty()))
                    && starting.len() < 4
                    && starting.insert(key.clone())
                {
                    launches.push((key, d, slot));
                }
            }
            if !retiring.is_empty() {
                drains.fetch_add(1, Ordering::Relaxed);
            }
            health.retiring =
                draining_ingress || !starting.is_empty() || drains.load(Ordering::Acquire) > 0;
        }
        if !retiring.is_empty() {
            let drains = drains.clone();
            tokio::task::spawn_blocking(move || {
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(10)
                    && retiring.iter().any(|l| Arc::strong_count(&l.endpoint) > 1)
                {
                    std::thread::sleep(Duration::from_millis(25));
                }
                for l in &retiring {
                    l.signal();
                }
                drop(retiring);
                drains.fetch_sub(1, Ordering::Release);
            });
        }
        for (key, d, slot) in launches {
            let (node, tx) = (t.id.name.clone(), finished.clone());
            #[cfg(target_os = "linux")]
            let (prepared, dir) = if let Some((p, dir)) = standbys.take(&slot, &d) {
                promoted.insert(key.clone());
                (Some(p), Some(dir))
            } else {
                promoted.remove(&key);
                (None, None)
            };
            #[cfg(target_os = "linux")]
            let bridge = d.bundle.project.workload().services[&slot.service]
                .volumes
                .first()
                .map(|v| disk::socket(t.clone(), shared.clone(), key.clone(), v.name.clone(), dir))
                .transpose();
            #[cfg(not(target_os = "linux"))]
            let bridge: Result<Option<tempfile::TempDir>> = Ok(None);
            tokio::task::spawn_blocking(move || {
                let result = bridge.and_then(|b| {
                    #[cfg(target_os = "linux")]
                    if let Some(p) = prepared {
                        return p.activate();
                    }
                    Lease::local(
                        &d,
                        &slot,
                        &node,
                        b.as_ref().map(|dir| dir.path().join("volume")),
                    )
                });
                let _ = tx.send((key, result));
            });
        }
        #[cfg(target_os = "linux")]
        standbys.refresh(&t, &shared, &world, voter && majority, &mut health);
        shared.write().unwrap().record_health(&t.id.name, health);
        let ms = (world.policy.failover_ms / 16).min(125);
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
}

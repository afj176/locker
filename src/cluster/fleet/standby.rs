//! Park an image-pinned native supervisor without a volume socket. Only
//! the local worker processing a committed assignment can create that socket.
use super::super::lease::{Lease, Prepared};
use super::*;
use tokio::sync::oneshot;

type Parked = (Prepared, tempfile::TempDir);
enum Stage {
    Starting(oneshot::Receiver<Result<Parked>>),
    Ready(Box<Parked>),
    Retry(Instant),
}
struct Entry {
    deployment: Arc<Deployment>,
    stage: Stage,
}

#[derive(Default)]
pub(super) struct Pool {
    entries: BTreeMap<Slot, Entry>,
}

impl Pool {
    pub fn take(&mut self, slot: &Slot, d: &Arc<Deployment>) -> Option<Parked> {
        let entry = self.entries.get_mut(slot)?;
        if !Arc::ptr_eq(&entry.deployment, d) {
            return None;
        }
        if let Stage::Ready(parked) = &mut entry.stage
            && parked.0.alive()
        {
            let Stage::Ready(parked) = self.entries.remove(slot)?.stage else {
                unreachable!()
            };
            return Some(*parked);
        }
        None
    }

    pub fn refresh(
        &mut self,
        t: &Transport,
        shared: &state::Shared,
        world: &state::World,
        eligible: bool,
        health: &mut state::Health,
    ) {
        let active = world.active.as_ref().filter(|_| {
            eligible && world.next.is_none() && !world.draining && world.policy.warm_standbys > 0
        });
        let mut wanted = BTreeMap::new();
        if let Some(r) = active {
            let d = &r.deployment;
            let (caps, leader, advice) = {
                let s = shared.read().unwrap();
                let leader = s.leader.as_ref() == Some(&t.id.name);
                let advice = s
                    .leader
                    .as_ref()
                    .and_then(|n| s.health(n))
                    .map(|h| h.standby_plan.clone())
                    .unwrap_or_default();
                (t.directory().live(&s), leader, advice)
            };
            let candidates =
                schedule::standbys(&d.bundle.project, &d.cluster, Some(&caps), &r.placement());
            for task in &r.tasks {
                let Some((volume, _)) = &task.volume else {
                    continue;
                };
                if task.node == t.id.name && !leader {
                    continue;
                }
                let Some(local) = candidates.get(volume) else {
                    continue;
                };
                let targets = if world.policy.predictive_standbys && leader {
                    health.standby_plan.insert(task.key.clone(), local.clone());
                    local
                } else if world.policy.predictive_standbys {
                    advice.get(&task.key).unwrap_or(local)
                } else {
                    local
                };
                if task.node != t.id.name
                    && targets.contains(&t.id.name)
                    && caps
                        .get(&t.id.name)
                        .is_some_and(|b| locality::enough(b, world.policy.min_free_mib))
                {
                    wanted.insert(task.slot.clone(), (d.clone(), task.key.clone()));
                }
            }
        }
        // Release idle supervisors off the Raft and worker threads.
        for (slot, entry) in std::mem::take(&mut self.entries) {
            if wanted
                .get(&slot)
                .is_some_and(|(d, _)| Arc::ptr_eq(d, &entry.deployment))
            {
                self.entries.insert(slot, entry);
            } else {
                tokio::task::spawn_blocking(move || drop(entry));
            }
        }
        for (slot, (deployment, key)) in wanted {
            let entry = self.entries.entry(slot.clone()).or_insert_with(|| Entry {
                deployment: deployment.clone(),
                stage: Stage::Retry(Instant::now()),
            });
            if let Stage::Starting(rx) = &mut entry.stage {
                match rx.try_recv() {
                    Ok(Ok(parked)) => entry.stage = Stage::Ready(Box::new(parked)),
                    Ok(Err(e)) => {
                        eprintln!("standby {}: {e:#}", slot.service);
                        entry.stage = Stage::Retry(Instant::now() + Duration::from_secs(5));
                    }
                    Err(oneshot::error::TryRecvError::Empty) => continue,
                    Err(oneshot::error::TryRecvError::Closed) => {
                        entry.stage = Stage::Retry(Instant::now() + Duration::from_secs(5))
                    }
                }
            }
            match &mut entry.stage {
                Stage::Ready(parked) => {
                    if parked.0.alive() {
                        health.warm.insert(key);
                    } else {
                        entry.stage = Stage::Retry(Instant::now() + Duration::from_secs(1));
                    }
                }
                Stage::Retry(at) if Instant::now() >= *at => {
                    let (tx, rx) = oneshot::channel();
                    entry.stage = Stage::Starting(rx);
                    let node = t.id.name.clone();
                    tokio::task::spawn_blocking(move || {
                        let result = (|| {
                            let dir = disk::socket_dir()?;
                            let prepared = Lease::standby(
                                &deployment,
                                &slot,
                                &node,
                                dir.path().join("volume"),
                            )?;
                            Ok((prepared, dir))
                        })();
                        let _ = tx.send(result);
                    });
                }
                _ => {}
            }
        }
    }
}

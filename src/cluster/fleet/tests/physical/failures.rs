//! Exercise membership loss without killing the test process or touching a
//! deployed fleet. Dropping a Member cancels its worker, sockets and Raft loop.
use super::*;

const FIVE: &str = include_str!("../../../../../examples/five/locker.toml");
const MIB: usize = 1 << 20;
mod failover;
mod handoff;
mod verification;

async fn status(lab: &Lab) -> serde_json::Value {
    let Reply::Text(text) = contact(&lab.operator, &Request::Storage { json: true }, &mut None)
        .await
        .unwrap()
    else {
        panic!("no status")
    };
    serde_json::from_str(&text).unwrap()
}

fn current(lab: &Lab, node: &str, version: u64) -> bool {
    let s = lab.members[node].state.read().unwrap();
    s.disks
        .get("scratch")
        .is_some_and(|tree| tree.version == version)
        && s.synced() >= s.last_storage
        && !s.maintenance.scanning
}

async fn patch(lab: &Lab, v: &mut u64, data: Vec<u8>, offset: u64) {
    let reply = lab
        .send(Some(Mutation {
            version: *v,
            time: 0,
            edit: Edit::Write {
                ino: 2,
                offset,
                data,
            },
        }))
        .await;
    assert!(
        matches!(reply, Answer::Saved),
        "missing acknowledgement at {v}"
    );
    *v += 1;
}

async fn seed(lab: &Lab, v: &mut u64, count: usize) -> Vec<u8> {
    let mut data = vec![0; count * MIB];
    SystemRandom::new().fill(&mut data).unwrap();
    for (i, bytes) in data.chunks(MIB).enumerate() {
        patch(lab, v, bytes.to_vec(), (i * MIB) as u64).await;
    }
    data
}

async fn lose_packs(lab: &Lab, root: &Path, node: &str) {
    let path = root.join(node).join("blocks");
    for entry in fs::read_dir(path).unwrap() {
        let file = entry.unwrap().path();
        if file.extension().is_some_and(|x| x == "lpk") {
            fs::remove_file(file).unwrap();
        }
    }
    assert!(matches!(
        contact(&lab.operator, &Request::Scrub, &mut None)
            .await
            .unwrap(),
        Reply::Text(_)
    ));
    eventually(|| {
        lab.members[node]
            .state
            .read()
            .unwrap()
            .maintenance
            .repairing
    })
    .await;
}

async fn restart(lab: &mut Lab, root: &Path, names: &[String]) {
    for n in names {
        let addr = lab.operator.directory().members[n].addr;
        let listener = TcpListener::bind(addr).await.unwrap();
        let m = simulated_node(root, n, &format!("{n}.locker-ticket"), listener);
        lab.members.insert(n.clone(), m);
    }
    eventually(|| {
        let leader = lab.members["birch"].state.read().unwrap().leader.clone();
        leader.is_some()
            && lab
                .members
                .values()
                .all(|m| m.state.read().unwrap().leader == leader)
    })
    .await;
    lab.leader = lab.members["birch"]
        .state
        .read()
        .unwrap()
        .leader
        .clone()
        .unwrap();
}

#[test]
fn two_voters_fail_together_during_rebuild_and_rejoin() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    runtime().unwrap().block_on(async {
        // A low target forces yielding until only a quorum is left.
        let mut lab = Lab::start(
            deployment(&FIVE.replace("write_target_us = 2000", "write_target_us = 100")),
            first.path(),
            second.path(),
        )
        .await;
        let mut version = 2;
        let mut bytes = seed(&lab, &mut version, 6).await;
        let owners = ["birch", "cedar", "dune"];
        eventually(|| owners.iter().all(|n| current(&lab, n, version))).await;
        assert_eq!(lab.writer.node, "birch");
        let receiver = if lab.leader == "cedar" {
            "dune"
        } else {
            "cedar"
        };
        lose_packs(&lab, first.path(), receiver).await;
        let failed: Vec<_> = lab
            .members
            .keys()
            .filter(|n| n.as_str() != receiver && n.as_str() != "birch" && **n != lab.leader)
            .take(2)
            .cloned()
            .collect();
        assert_eq!(failed.len(), 2);
        for n in &failed {
            drop(lab.members.remove(n).unwrap());
        }
        let start = Instant::now();
        let first_version = version;
        while lab.members[receiver]
            .state
            .read()
            .unwrap()
            .maintenance
            .repairing
        {
            assert!(start.elapsed() < Duration::from_secs(18));
            bytes[..8].copy_from_slice(&version.to_le_bytes());
            patch(&lab, &mut version, bytes[..4096].to_vec(), 0).await;
            tokio::time::sleep(Duration::from_millis(12)).await;
        }
        let m = lab.members[receiver]
            .state
            .read()
            .unwrap()
            .maintenance
            .clone();
        assert!(
            m.urgent_batches > 0 && m.limited_batches > 0,
            "urgent {} yielding {}",
            m.urgent_batches,
            m.limited_batches
        );
        assert!(version > first_version);
        eventually(|| lab.members.keys().all(|n| current(&lab, n, version))).await;
        let report = status(&lab).await;
        assert_eq!(report["verified_owners"], 3);
        assert_eq!(report["volumes"]["scratch"]["writer"], "birch");
        for n in &failed {
            assert_eq!(report["nodes"][n]["online"], false);
        }
        restart(&mut lab, first.path(), &failed).await;
        eventually(|| owners.iter().all(|n| current(&lab, n, version))).await;
        for n in owners {
            let state = lab.members[n].state.read().unwrap();
            let db = state.depot.as_ref().unwrap();
            let tree = &state.disks["scratch"];
            for (i, page) in bytes.chunks(4096).enumerate() {
                let id = &tree.files[&2].blocks[&(i as u32)].0;
                assert_eq!(digest(page), *id);
                assert_eq!(db.read(id).unwrap(), page);
            }
        }
        println!(
            "TWO_LOSSES {}",
            serde_json::json!({"receiver":receiver,"failed":failed,
            "writes":version-first_version,"urgent_batches":m.urgent_batches,
            "limited_batches":m.limited_batches,"verified_owners":owners,"digest":digest(&bytes)})
        );
    });
}

#[test]
fn losing_majority_during_rebuild_refuses_a_write_even_with_two_data_voters() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    runtime().unwrap().block_on(async {
        let plan = deployment(&FIVE.replace("replicas = 3", "replicas = 2"));
        let mut lab = Lab::start(plan, first.path(), second.path()).await;
        let mut version = 2;
        seed(&lab, &mut version, 2).await;
        eventually(|| current(&lab, "cedar", version)).await;
        lose_packs(&lab, first.path(), "cedar").await;
        let failed: Vec<_> = lab
            .members
            .keys()
            .filter(|n| n.as_str() != "birch" && **n != lab.leader)
            .take(3)
            .cloned()
            .collect();
        assert_eq!(failed.len(), 3);
        for n in &failed {
            drop(lab.members.remove(n).unwrap());
        }
        eventually(|| {
            lab.members
                .values()
                .all(|m| !lab.operator.directory().majority(&m.state.read().unwrap()))
        })
        .await;
        let call = disk::Call {
            volume: "scratch".into(),
            key: lab.writer.key.clone(),
            change: Some(Mutation {
                version,
                time: 0,
                edit: Edit::Write {
                    ino: 2,
                    offset: 0,
                    data: vec![80; 4096],
                },
            }),
        };
        let result = wire::storage(&lab.voter, &lab.leader, &call).await;
        assert!(!matches!(result, Ok(Answer::Saved)));
        assert!(
            lab.members
                .values()
                .all(|m| { m.state.read().unwrap().disks["scratch"].version == version })
        );
        restart(&mut lab, first.path(), &failed).await;
        eventually(|| {
            lab.members.values().all(|m| {
                let s = m.state.read().unwrap();
                s.disks["scratch"].version == version && lab.operator.directory().majority(&s)
            })
        })
        .await;
        eventually(|| current(&lab, "cedar", version)).await;
        // A new leader may have reassigned the volume while the voters
        // rejoined. Only the current assignment can resume writing.
        let write = failover::write_call(&lab.writer, version, 81);
        match lab.send(write.change).await {
            Answer::Saved => version += 1,
            Answer::Fenced => {
                let next = {
                    let s = lab.members[&lab.leader].state.read().unwrap();
                    assert_eq!(s.disks["scratch"].version, version);
                    s.world.writer("scratch").unwrap().clone()
                };
                assert_ne!(next.key, lab.writer.key, "current writer was fenced");
                println!("Recovery reassigned {} to {}", lab.writer.node, next.node);
                eventually(|| {
                    lab.members.values().all(|m| {
                        let s = m.state.read().unwrap();
                        s.world.writer("scratch").is_some_and(|w| w.key == next.key)
                            && s.disks["scratch"].version == version
                    })
                })
                .await;
                let dir = drive(&next.node, first.path(), second.path());
                let id = dir.join(&next.node).join("node.locker-id");
                lab.voter = Transport::load(&id, false).unwrap();
                lab.writer = next;
                let Answer::Mounted { tree, .. } = lab.send(None).await else {
                    panic!("replacement writer could not mount")
                };
                version += 1;
                assert_eq!(tree.version, version);
                patch(&lab, &mut version, vec![81; 4096], 0).await;
            }
            other => panic!("unexpected write response: {other:?}"),
        }
        eventually(|| current(&lab, "cedar", version) && current(&lab, "birch", version)).await;
        let report = serde_json::json!({
            "failed": failed, "version": version, "acknowledged_without_quorum": false
        });
        println!("MAJORITY_RESTORED {report}");
    })
}

#[test]
fn live_probes_cover_new_commits_during_a_full_scan() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    runtime().unwrap().block_on(async {
        let lab = Lab::start(deployment(FIVE), first.path(), second.path()).await;
        let mut v = 2;
        seed(&lab, &mut v, 2).await;
        let owners = ["birch", "cedar", "dune"];
        eventually(|| owners.iter().all(|n| current(&lab, n, v))).await;
        assert!(matches!(
            contact(&lab.operator, &Request::Scrub, &mut None)
                .await
                .unwrap(),
            Reply::Text(_)
        ));
        let lab = Arc::new(lab);
        let run = lab.clone();
        let writer = tokio::spawn(async move {
            for _ in 0..500 {
                let mut data = vec![9; 4096];
                data[..8].copy_from_slice(&v.to_le_bytes());
                patch(&run, &mut v, data, 0).await;
            }
            v
        });
        let mut seen = BTreeSet::new();
        while !writer.is_finished() {
            let doc = status(&lab).await;
            assert_eq!(doc["verified_owners"], 3, "{doc}");
            for owner in owners {
                let n = &doc["nodes"][owner];
                assert!(
                    n["synced_through"].as_u64().unwrap() >= doc["storage_index"].as_u64().unwrap()
                );
            }
            seen.insert(doc["storage_index"].as_u64().unwrap());
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let v = writer.await.unwrap();
        assert!(seen.len() >= 3);
        eventually(|| owners.iter().all(|n| current(&lab, n, v))).await;
    });
}

#[test]
fn pinned_inspection_rejects_a_later_repair_or_fault() {
    let mut s = state::Data {
        verified: 140,
        verified_since: 100,
        last_storage: 140,
        ..Default::default()
    };
    s.world.applied = 145;
    assert_eq!(s.proof(92).0, 0);
    assert_eq!(s.proof(130).0, 130);
    assert_eq!(s.proof(146).0, 0);
    let dir = tempfile::tempdir().unwrap();
    let db = blocks::Depot::node(dir.path()).unwrap();
    s.depot = Some(db.clone());
    db.faults.fetch_add(1, std::sync::atomic::Ordering::Release);
    assert_eq!(s.proof(130).0, 0);
}

#[test]
fn late_owner_pushes_cover_consecutive_hedged_writes() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    runtime().unwrap().block_on(async {
        let mut lab = Lab::start(deployment(FIVE), first.path(), second.path()).await;
        failover::lead(&mut lab, "dune").await;
        let mut version = 2;
        seed(&lab, &mut version, 1).await;
        let owners = ["birch", "cedar", "dune"];
        eventually(|| owners.iter().all(|n| current(&lab, n, version))).await;
        let state = &lab.members["birch"].state;
        let db = state.read().unwrap().depot.clone().unwrap();
        let (ready, blocked) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let disk = db.clone();
        let task = tokio::task::spawn_blocking(move || {
            disk.with_blocked_index(|| {
                ready.send(()).unwrap();
                let _ = wait.recv_timeout(Duration::from_secs(5));
            });
        });
        blocked.await.unwrap();
        // Hold the owner's pack lock through four commits to different pages.
        // A spare can satisfy the write quorum but cannot certify Birch.
        let pages = [41u8, 42, 43, 44].map(|v| vec![v; 4096]);
        for (index, page) in pages.iter().enumerate() {
            patch(&lab, &mut version, page.clone(), (index * 4096) as u64).await;
        }
        eventually(|| state.read().unwrap().disks["scratch"].version == version).await;
        let cut = state.read().unwrap().last_storage;
        assert!(state.read().unwrap().proof(cut).0 < cut);
        let hedges = lab.members["dune"]
            .state
            .read()
            .unwrap()
            .maintenance
            .write_hedges;
        assert!(hedges > 0);
        let copied = state.read().unwrap().maintenance.copied_blocks;
        release.send(()).unwrap();
        task.await.unwrap();
        let doc = status(&lab).await;
        assert_eq!(doc["verified_owners"], 3, "{doc}");
        let s = state.read().unwrap();
        assert_eq!(s.maintenance.copied_blocks, copied);
        assert_eq!(s.proof(cut).0, cut);
        drop(s);
        for page in pages {
            assert_eq!(db.read(&digest(&page)).unwrap(), page);
        }
    });
}

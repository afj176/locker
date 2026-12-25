//! Keep leadership, the writer and the rebuilding receiver on different
//! voters. All I/O uses real TLS, synced packs and the Raft journal.
use super::*;

pub(super) async fn lead(lab: &mut Lab, name: &str) {
    if lab.leader != name {
        let id = lab.operator.directory().members[name].id;
        lab.members[&lab.leader]
            .control
            .send(wire::Event::Transfer(id))
            .await
            .unwrap();
        eventually(|| {
            lab.members
                .values()
                .all(|m| m.state.read().unwrap().leader.as_deref() == Some(name))
        })
        .await;
        lab.leader = name.to_owned();
    }
}

fn cut(lab: &Lab, isolate: &[&str]) {
    for (name, member) in &lab.members {
        let side = isolate.contains(&name.as_str());
        member.state.write().unwrap().partition = lab
            .members
            .keys()
            .filter(|n| isolate.contains(&n.as_str()) != side)
            .cloned()
            .collect();
    }
}

pub(super) fn write_call(w: &state::Task, version: u64, byte: u8) -> disk::Call {
    disk::Call {
        volume: "scratch".into(),
        key: w.key.clone(),
        change: Some(Mutation {
            version,
            time: 0,
            edit: Edit::Write {
                ino: 2,
                offset: 0,
                data: vec![byte; 4096],
            },
        }),
    }
}

async fn takeover(partition: bool) {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let root = first.path();
    let mut lab = Lab::start(deployment(FIVE), root, second.path()).await;
    lead(&mut lab, "atlas").await;
    let old = lab.writer.clone();
    assert_eq!(old.node, "birch");
    let mut version = 2;
    let mut bytes = seed(&lab, &mut version, 6).await;
    let preferred = ["birch", "cedar", "dune"];
    eventually(|| preferred.iter().all(|n| current(&lab, n, version))).await;
    lose_packs(&lab, root, "cedar").await;
    let term = lab.members["atlas"].state.read().unwrap().term;
    let start = Instant::now();
    let failed = ["atlas", "birch"];
    if partition {
        cut(&lab, &failed);
    } else {
        for n in failed {
            drop(lab.members.remove(n).unwrap());
        }
    }
    let survivor = lab.members["dune"].state.clone();
    eventually(|| {
        let s = survivor.read().unwrap();
        s.term > term
            && s.leader
                .as_ref()
                .is_some_and(|n| !failed.contains(&n.as_str()))
            && s.world
                .writer("scratch")
                .is_some_and(|w| w.key != old.key && !failed.contains(&w.node.as_str()))
    })
    .await;
    let assigned_ms = start.elapsed().as_millis();
    let (leader, next) = {
        let s = survivor.read().unwrap();
        (
            s.leader.clone().unwrap(),
            s.world.writer("scratch").unwrap().clone(),
        )
    };
    let state = lab.members[&next.node].state.clone();
    eventually(|| {
        state
            .read()
            .unwrap()
            .world
            .writer("scratch")
            .is_some_and(|w| w.key == next.key)
    })
    .await;
    let t = Transport::load(&root.join(&next.node).join("node.locker-id"), false).unwrap();
    let call = disk::Call {
        volume: "scratch".into(),
        key: next.key.clone(),
        change: None,
    };
    let Answer::Mounted { tree, .. } = disk::submit(&t, &state, &call).await.unwrap() else {
        panic!("mount rejected")
    };
    assert_eq!(tree.version, version + 1);
    version += 1;
    assert!(matches!(
        disk::submit(&t, &state, &write_call(&next, version, 41))
            .await
            .unwrap(),
        Answer::Saved
    ));
    version += 1;
    let first_ms = start.elapsed().as_millis();
    if partition {
        // The two isolated peers are still running. They may neither
        // create a new generation nor confirm a storage mutation.
        let wrong = wire::storage(&lab.voter, "atlas", &write_call(&old, version - 2, 99)).await;
        assert!(!matches!(wrong, Ok(Answer::Saved)));
        for n in failed {
            assert_eq!(
                lab.members[n].state.read().unwrap().disks["scratch"].version,
                version - 2
            );
        }
    }
    for i in 42..=81 {
        assert!(matches!(
            disk::submit(&t, &state, &write_call(&next, version, i))
                .await
                .unwrap(),
            Answer::Saved
        ));
        version += 1;
    }
    bytes[..4096].fill(81);
    eventually(|| {
        ["cedar", "dune", "elm"]
            .iter()
            .all(|n| current(&lab, n, version))
    })
    .await;
    let covered_ms = start.elapsed().as_millis();
    if partition {
        cut(&lab, &[]);
    } else {
        for n in failed {
            let listener = TcpListener::bind(lab.operator.directory().members[n].addr)
                .await
                .unwrap();
            let m = simulated_node(drive(n, root, second.path()), n, "unused", listener);
            lab.members.insert(n.to_string(), m);
        }
    }
    eventually(|| {
        lab.members.values().all(|m| {
            let s = m.state.read().unwrap();
            s.leader.as_ref() == Some(&leader)
                && s.world.writer("scratch").is_some_and(|w| w.key == next.key)
                && s.disks
                    .get("scratch")
                    .is_some_and(|tree| tree.version == version)
        })
    })
    .await;
    // Old credentials are valid node credentials. Assignment and version
    // fencing must reject the request even with the current file version.
    assert!(matches!(
        wire::storage(&lab.voter, &leader, &write_call(&old, version, 99))
            .await
            .unwrap(),
        Answer::Fenced
    ));
    eventually(|| preferred.iter().all(|n| current(&lab, n, version))).await;
    for owner in preferred {
        let s = lab.members[owner].state.read().unwrap();
        let pages = &s.disks["scratch"].files[&2].blocks;
        for (i, page) in bytes.chunks(4096).enumerate() {
            let id = &pages[&(i as u32)].0;
            assert_eq!(*id, digest(page));
            assert_eq!(s.depot.as_ref().unwrap().read(id).unwrap(), page);
        }
    }
    let report = serde_json::json!({"partition":partition,"old_leader":"atlas","old_writer":"birch",
        "leader":leader,"writer":next.node,"receiver":"cedar","assigned_ms":assigned_ms,"first_write_ms":first_ms,
        "majority_verified_ms":covered_ms,"version":version,"digest":digest(&bytes),"old_writer_fenced":true});
    println!("TAKEOVER {report}");
}

#[test]
fn leader_and_writer_crash_mid_rebuild() {
    runtime().unwrap().block_on(takeover(false));
}

#[test]
fn leader_and_writer_partition_mid_rebuild() {
    runtime().unwrap().block_on(takeover(true));
}

#[test]
fn two_silent_owners_are_hedged_before_peer_expiry() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    runtime().unwrap().block_on(async {
        let mut lab = Lab::start(deployment(FIVE), first.path(), second.path()).await;
        lead(&mut lab, "atlas").await;
        cut(&lab, &["cedar", "dune"]);
        let now = Instant::now();
        let call = write_call(&lab.writer, 2, 66);
        let state = &lab.members["birch"].state;
        let result = tokio::time::timeout(
            Duration::from_millis(950),
            disk::submit(&lab.voter, state, &call),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(matches!(result, Answer::Saved));
        let ms = now.elapsed().as_secs_f64() * 1000.;
        let page = vec![66; 4096];
        for n in ["birch", "atlas", "elm"] {
            let s = lab.members[n].state.read().unwrap();
            assert_eq!(
                s.depot.as_ref().unwrap().read(&digest(&page)).unwrap(),
                page
            );
        }
        let hedges = lab.members["atlas"]
            .state
            .read()
            .unwrap()
            .maintenance
            .write_hedges;
        assert!(hedges >= 2);
        let mut followups = Vec::new();
        for i in 0..64u8 {
            let call = write_call(&lab.writer, 3 + u64::from(i), 67 + i);
            let start = Instant::now();
            assert!(matches!(
                disk::submit(&lab.voter, state, &call).await.unwrap(),
                Answer::Saved
            ));
            followups.push(start.elapsed().as_micros() as u64);
        }
        let extra = lab.members["atlas"]
            .state
            .read()
            .unwrap()
            .maintenance
            .write_hedges
            - hedges;
        assert!(extra < 8, "paid for the same partition repeatedly");
        cut(&lab, &[]);
        eventually(|| current(&lab, "dune", 67) && current(&lab, "cedar", 67)).await;
        eventually(|| {
            lab.members["atlas"]
                .state
                .read()
                .unwrap()
                .slow_pushes
                .is_empty()
        })
        .await;
        println!(
            "SILENT {}",
            serde_json::json!({"first_write_ms":ms,"hedges":hedges,"durable":3,
            "followup_hedges":extra,"followup_us":followups})
        );
    })
}

#[test]
fn lost_ack_is_confirmed_once_and_survives_election() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    runtime().unwrap().block_on(async {
        let mut lab = Lab::start(deployment(FIVE), first.path(), second.path()).await;
        lead(&mut lab, "atlas").await;
        let call = write_call(&lab.writer, 2, 15);
        lab.members["atlas"].state.write().unwrap().drop_reply = true;
        let state = &lab.members["birch"].state;
        let now = Instant::now();
        assert!(matches!(
            disk::submit(&lab.voter, state, &call).await.unwrap(),
            Answer::Saved
        ));
        let ms = now.elapsed().as_secs_f64() * 1000.;
        assert_eq!(
            lab.members["atlas"]
                .state
                .read()
                .unwrap()
                .maintenance
                .confirmed_retries,
            1
        );
        lead(&mut lab, "dune").await;
        let replay = wire::exchange(&lab.voter, "dune", &call, true)
            .await
            .unwrap();
        assert!(matches!(replay, Answer::Saved));
        let stale = write_call(&lab.writer, 2, 16);
        assert!(matches!(
            wire::exchange(&lab.voter, "dune", &stale, true)
                .await
                .unwrap(),
            Answer::Fenced
        ));
        assert_eq!(
            lab.members["dune"].state.read().unwrap().disks["scratch"].version,
            3
        );
        println!(
            "LOST_ACK {}",
            serde_json::json!({"write_ms":ms,"version":3,"changed_bytes_fenced":true})
        );
    })
}

#[test]
fn a_surviving_mount_retries_through_a_silent_leader_change() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    runtime().unwrap().block_on(async {
        let mut lab = Lab::start(deployment(FIVE), first.path(), second.path()).await;
        lead(&mut lab, "atlas").await;
        let state = &lab.members["birch"].state;
        let mut v = 2;
        seed(&lab, &mut v, 4).await;
        eventually(|| current(&lab, "cedar", v)).await;
        lose_packs(&lab, first.path(), "cedar").await;
        cut(&lab, &["atlas"]);
        let key = lab.writer.key.clone();
        let start = Instant::now();
        let mut times = Vec::new();
        for byte in 1..=64 {
            let now = Instant::now();
            let call = write_call(&lab.writer, v, byte);
            let result = disk::submit(&lab.voter, state, &call).await.unwrap();
            assert!(matches!(result, Answer::Saved));
            times.push(now.elapsed().as_micros() as u64);
            v += 1;
        }
        let ms = start.elapsed().as_millis();
        let new_leader = state.read().unwrap().leader.clone().unwrap();
        assert_ne!(new_leader, "atlas");
        cut(&lab, &[]);
        eventually(|| {
            lab.members.values().all(|m| {
                let s = m.state.read().unwrap();
                s.leader.as_ref() == Some(&new_leader)
                    && s.world.writer("scratch").is_some_and(|w| w.key == key)
                    && s.disks["scratch"].version == v
            })
        })
        .await;
        eventually(|| current(&lab, "cedar", v)).await;
        let report = serde_json::json!({
            "leader":new_leader, "elapsed_ms":ms, "writes":64, "latency_us":times,
            "writer":"birch","unchanged_epoch":true
        });
        println!("SAME_MOUNT {report}");
    })
}

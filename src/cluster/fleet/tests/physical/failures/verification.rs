//! Opt-in stress run with real TLS, journal checkpoints and packed voter storage.
use super::*;

#[test]
#[ignore = "sustained disk writes and concurrent verification probes"]
fn sustained_verification_under_load() {
    let count = std::env::var("LOCKER_VERIFY_WRITES")
        .map(|n| n.parse::<usize>().expect("number of writes"))
        .unwrap_or(5000);
    assert!((1000..=100_000).contains(&count));
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    runtime().unwrap().block_on(async {
        let mut lab = Lab::start(deployment(FIVE), first.path(), second.path()).await;
        failover::lead(&mut lab, "dune").await;
        let mut version = 2;
        let mut expected = seed(&lab, &mut version, 2).await;
        let owners = ["birch", "cedar", "dune"];
        eventually(|| owners.iter().all(|n| current(&lab, n, version))).await;
        let lab = Arc::new(lab);
        let mut probes = tokio::task::JoinSet::new();
        let started = Instant::now();
        let end = version + count as u64;
        for _ in 0..3 {
            let lab = lab.clone();
            probes.spawn(async move {
                let mut checks = 0;
                let mut scanning = 0;
                let mut cuts = BTreeSet::new();
                let mut max_us = 0;
                loop {
                    let at = Instant::now();
                    let doc = status(&lab).await;
                    max_us = max_us.max(at.elapsed().as_micros());
                    let cut = doc["storage_index"].as_u64().unwrap();
                    cuts.insert(cut);
                    assert_eq!(doc["verified_owners"], 3, "{doc}");
                    assert!(cut <= doc["verification_index"].as_u64().unwrap());
                    for name in owners {
                        let peer = &doc["nodes"][name];
                        assert!(peer["synced_through"].as_u64().unwrap() >= cut);
                        assert_eq!(peer["role"], "owner");
                        assert_eq!(peer["metrics"]["unresolved"], 0);
                    }
                    if owners
                        .iter()
                        .any(|n| doc["nodes"][*n]["metrics"]["scanning"] == true)
                    {
                        scanning += 1;
                    }
                    checks += 1;
                    if doc["volumes"]["scratch"]["version"].as_u64().unwrap() == end {
                        assert!(cuts.len() >= 10, "only {} distinct cuts", cuts.len());
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(8)).await;
                }
                (checks, scanning, max_us)
            });
        }

        let mut times = Vec::new();
        for i in 0..count {
            if i % 250 == 0 {
                assert!(matches!(
                    contact(&lab.operator, &Request::Scrub, &mut None)
                        .await
                        .unwrap(),
                    Reply::Text(_)
                ));
            }
            // Force the hedge path for both remote owners and the leader.
            // The delay is on the pack, never on the consensus thread.
            let stall = if i % 250 == 50 {
                let node = owners[(i / 250) % owners.len()];
                let db = lab.members[node]
                    .state
                    .read()
                    .unwrap()
                    .depot
                    .clone()
                    .unwrap();
                let (ready, blocked) = tokio::sync::oneshot::channel();
                let task = tokio::task::spawn_blocking(move || {
                    db.with_blocked_index(|| {
                        ready.send(()).unwrap();
                        std::thread::sleep(Duration::from_millis(28));
                    });
                });
                blocked.await.unwrap();
                Some(task)
            } else {
                None
            };
            let offset = (i * 113 % 512) * 4096;
            let mut data = vec![(i % 251) as u8; 4096];
            data[..8].copy_from_slice(&version.to_le_bytes());
            expected[offset..offset + 4096].copy_from_slice(&data);
            let at = Instant::now();
            patch(&lab, &mut version, data, offset as u64).await;
            times.push(at.elapsed().as_micros());
            if let Some(task) = stall {
                task.await.unwrap();
            }
        }
        let elapsed = started.elapsed();
        let mut reports = 0;
        let mut scrubbing = 0;
        let mut max_probe_us = 0;
        while let Some(result) = probes.join_next().await {
            let (checks, scanning, max_us) = result.unwrap();
            reports += checks;
            scrubbing += scanning;
            max_probe_us = max_probe_us.max(max_us);
        }
        assert!(scrubbing > 0);
        eventually(|| owners.iter().all(|n| current(&lab, n, version))).await;
        for name in owners {
            let s = lab.members[name].state.read().unwrap();
            assert!(s.maintenance.scrub_runs >= 2);
            let db = s.depot.clone().unwrap();
            let pages = s.disks["scratch"].files[&2].blocks.clone();
            drop(s);
            for (i, bytes) in expected.chunks(4096).enumerate() {
                let id = &pages[&(i as u32)].0;
                assert_eq!(*id, digest(bytes));
                assert_eq!(db.read(id).unwrap(), bytes);
            }
        }
        let hedges = lab.members["dune"]
            .state
            .read()
            .unwrap()
            .maintenance
            .write_hedges;
        assert!(hedges > 0);
        times.sort_unstable();
        let p = |pct: usize| times[(count * pct).div_ceil(100) - 1];
        println!(
            "VERIFICATION {}",
            serde_json::json!({
                "writes":count, "elapsed_ms":elapsed.as_millis(), "reports":reports,
                "during_scrub":scrubbing, "max_probe_us":max_probe_us, "hedges":hedges,
                "p50_us":p(50), "p99_us":p(99), "max_us":p(100), "verified_pages":512*3
            })
        );
    });
}

#[test]
fn late_pages_require_a_contiguous_verified_prefix() {
    let root = tempfile::tempdir().unwrap();
    let db = blocks::Depot::node(root.path()).unwrap();
    let mut s = state::Data {
        depot: Some(db.clone()),
        verified: 10,
        verified_since: 5,
        last_storage: 10,
        ..Default::default()
    };
    let pages = [1, 2, 3].map(|value| (digest(&[value]), 1));
    assert!(!s.track_patch(11, &pages[..2], true));
    assert!(!s.track_patch(12, &pages[2..], false));
    s.last_gap = 12;
    s.last_storage = 12;
    s.world.applied = 12;
    let receive = |n: u8| db.save(&BTreeMap::from([(digest(&[n]), vec![n])])).unwrap();
    receive(3);
    receive(1);
    assert_eq!(s.proof(12).0, 10, "a partial patch is not a receipt");
    receive(2);
    assert_eq!(s.proof(11).0, 11);
    assert_eq!(s.proof(12).0, 12);
    s.finish_inspection(10);
    assert_eq!(s.proof(12).0, 12, "old scrub rolled back a late receipt");
    assert!(s.late_pages.is_empty());
    db.faults.fetch_add(1, std::sync::atomic::Ordering::Release);
    assert_eq!(s.proof(12).0, 0, "a later fault must invalidate coverage");
}

#[test]
fn overflowing_or_fenced_receipts_need_an_inspection() {
    let root = tempfile::tempdir().unwrap();
    let db = blocks::Depot::node(root.path()).unwrap();
    let mut s = state::Data {
        depot: Some(db.clone()),
        verified: 10,
        verified_since: 5,
        last_storage: 10,
        ..Default::default()
    };
    let page = (digest(&[1]), 1);
    assert!(!s.track_patch(11, std::slice::from_ref(&page), true));
    s.world.applied = 11;
    s.last_gap = 11;
    s.last_storage = 11;
    let sweep = raft::eraftpb::Entry {
        index: 12,
        context: depot::CONTEXT.to_vec().into(),
        ..Default::default()
    };
    quorum::apply(&mut s, &sweep, false).unwrap();
    assert!(s.late_pages.is_empty());
    db.save(&BTreeMap::from([(page.0, vec![1])])).unwrap();
    assert_eq!(s.proof(11).0, 10);
    s.finish_inspection(12);
    assert_eq!(s.proof(11).0, 0, "later inspection cannot prove a gap");
    let pages: Vec<_> = (0..300u32).map(|i| (digest(&i.to_le_bytes()), 4)).collect();
    assert!(!s.track_patch(13, &pages, true));
    assert!(s.late_pages.is_empty());
    s.world.applied = 13;
    s.last_storage = 13;
    s.last_gap = 13;
    assert_eq!(s.proof(13).0, 12);
    assert!(!s.track_patch(14, &pages[..1], false));
    assert!(s.late_pages.is_empty());
}

//! Disposable voters only. Benchmark the same writer, replica count and
//! storage path before and during the loss of an owner's entire block store.
use super::*;
const EXAMPLE: &str = include_str!("../../../../../examples/rebuild/locker.toml");
const MIB: usize = 1 << 20;

async fn write(lab: &Lab, version: &mut u64, offset: u64, data: Vec<u8>) -> u64 {
    let op = Some(Mutation {
        version: *version,
        time: 0,
        edit: Edit::Write {
            ino: 2,
            offset,
            data,
        },
    });
    let start = Instant::now();
    let reply = lab.send(op).await;
    let ns = start.elapsed().as_nanos() as u64;
    assert!(
        matches!(reply, Answer::Saved),
        "write failed at {}",
        *version
    );
    *version += 1;
    ns
}

fn sample(lab: &Lab) -> maintenance::Sample {
    lab.members["cedar"]
        .state
        .read()
        .unwrap()
        .maintenance
        .clone()
}

fn settled(lab: &Lab, version: u64) -> bool {
    ["birch", "cedar"].iter().all(|n| {
        let s = lab.members[*n].state.read().unwrap();
        s.disks["scratch"].version == version
            && s.synced() >= s.last_storage
            && !s.maintenance.scanning
            && s.maintenance.last_error.is_none()
    })
}

fn timings(ns: Vec<u64>) -> serde_json::Value {
    let mut sorted = ns.clone();
    sorted.sort_unstable();
    let percentile = |p: usize| sorted[(sorted.len() * p).div_ceil(100) - 1] as f64 / 1e6;
    serde_json::json!({"writes":ns.len(),"p50_ms":percentile(50),"p95_ms":percentile(95),
        "p99_ms":percentile(99),"max_ms":percentile(100),"latency_ns":ns})
}

async fn trial(config: &str, mib: usize, baseline: usize) -> serde_json::Value {
    let d = deployment(config);
    let p = d.cluster.storage_policy;
    assert_eq!(locality::order(&d.cluster), ["birch", "cedar", "atlas"]);
    assert_eq!(p.replicas, Some(2));
    assert!(p.repair_mib_per_sec > 0 && p.repair_mib_per_sec as usize <= mib);
    assert!((1..=32).contains(&mib) && d.cluster.storage["scratch"] as usize >= mib * 1024);
    assert!(p.gc_seconds >= 120 && p.scrub_seconds >= 20);
    let tmp = tempfile::tempdir_in(".").unwrap();
    let other = tempfile::tempdir().unwrap();
    let lab = Lab::start(d, tmp.path(), other.path()).await;
    let rng = SystemRandom::new();
    let mut contents = vec![0u8; mib * MIB];
    rng.fill(&mut contents).unwrap();
    let mut version = 2;
    for (n, bytes) in contents.chunks(MIB).enumerate() {
        write(&lab, &mut version, (n * MIB) as u64, bytes.to_vec()).await;
    }
    eventually(|| settled(&lab, version)).await;
    assert_eq!(
        lab.members["birch"].state.read().unwrap().disks["scratch"].page_bytes,
        4096
    );
    let mut normal = Vec::new();
    let mut active = Vec::new();
    let mut probe = || {
        rng.fill(&mut contents[..4096]).unwrap();
        contents[..4096].to_vec()
    };
    let retries = || lab.retries.load(std::sync::atomic::Ordering::Relaxed);
    let initial = retries();
    for _ in 0..baseline {
        normal.push(write(&lab, &mut version, 0, probe()).await);
    }
    eventually(|| settled(&lab, version)).await;
    let after_normal = retries();
    // Remove only the disposable test voter's packs while writes are idle.
    // Its first full pass forgets the open handles before fetching replacements.
    let before = sample(&lab);
    let path = tmp.path().join("cedar/blocks");
    let mut lost = 0;
    for f in fs::read_dir(&path).unwrap() {
        let f = f.unwrap();
        if f.path().extension().is_some_and(|x| x == "lpk") {
            fs::remove_file(f.path()).unwrap();
            lost += 1;
        }
    }
    assert!(lost > 0);
    let start = Instant::now();
    assert!(matches!(
        contact(&lab.operator, &Request::Scrub, &mut None)
            .await
            .unwrap(),
        Reply::Text(_)
    ));
    eventually(|| sample(&lab).repairing).await;
    let detected = start.elapsed();
    let overlap = Instant::now();
    while sample(&lab).repairing {
        assert!(start.elapsed() < Duration::from_secs(90));
        active.push(write(&lab, &mut version, 0, probe()).await);
    }
    let elapsed = start.elapsed();
    let span = overlap.elapsed();
    let after = sample(&lab);
    assert!(after.last_error.is_none() && after.unresolved == 0);
    assert!(after.scrub_runs > before.scrub_runs);
    let bytes = after.copied_bytes - before.copied_bytes;
    assert_eq!(bytes, mib as u64 * MIB as u64);
    assert!(
        bytes as f64
            <= elapsed.as_secs_f64() * f64::from(p.repair_mib_per_sec) * MIB as f64
                + recovery::BURST as f64
    );
    assert!(!active.is_empty());
    if p.adaptive_scrub {
        assert!(after.adaptive_batches > before.adaptive_batches);
    }
    assert!(after.repair_wait_ms > before.repair_wait_ms);
    let after_repair = retries();
    let mut post = Vec::new();
    for _ in 0..32 {
        post.push(write(&lab, &mut version, 0, probe()).await);
    }
    eventually(|| settled(&lab, version)).await;
    let checksum = digest(&contents);
    let mut verified = BTreeMap::new();
    for n in ["birch", "cedar"] {
        let dir = drive(n, tmp.path(), other.path()).join(n);
        let recovered = quorum::replay_data(&dir.join("state.locker-raft")).unwrap();
        let tree = &recovered.disks["scratch"];
        assert_eq!(tree.version, version);
        let db = blocks::Depot::node(&dir).unwrap();
        let mut bytes = Vec::new();
        for (id, len) in tree.files[&2].blocks.values() {
            bytes.extend_from_slice(&db.read(id).unwrap()[..*len as usize]);
        }
        assert_eq!(bytes.len(), contents.len());
        assert_eq!(digest(&bytes), checksum);
        verified.insert(n, digest(&bytes));
    }
    let hedges = lab.members[&lab.leader]
        .state
        .read()
        .unwrap()
        .maintenance
        .write_hedges;
    serde_json::json!({
        "leader":lab.leader,"writer":lab.writer.node,"receiver":"cedar","policy":p,
        "page_bytes":4096,"lost_packs":lost,"copied_bytes":bytes,
        "request_to_repair_ms":detected.as_secs_f64()*1000.,
        "observed_rebuild_ms":span.as_secs_f64()*1000.,
        "request_to_finish_ms":elapsed.as_secs_f64()*1000.,
        "repair_wait_ms":after.repair_wait_ms-before.repair_wait_ms,
        "adaptive_batches":after.adaptive_batches-before.adaptive_batches,
        "repair_batches":after.repair_batches-before.repair_batches,
        "limited_batches":after.limited_batches-before.limited_batches,
        "priority_changes":after.priority_changes-before.priority_changes,
        "baseline_retries":after_normal-initial,"rebuild_retries":after_repair-after_normal,
        "write_hedges":hedges,"healthy":timings(normal),"rebuilding":timings(active),
        "after":timings(post),"version":version,"verified":verified,
    })
}

#[test]
fn writes_continue_while_rate_limited_owner_recovers() {
    runtime().unwrap().block_on(trial(
        &EXAMPLE.replace("repair_mib_per_sec = 2", "repair_mib_per_sec = 1"),
        1,
        16,
    ));
}

#[test]
#[ignore = "explicit disk I/O benchmark, see docs/storage-recovery.md"]
fn rebuild_write_benchmark() {
    let cfg = fs::read_to_string(std::env::var("LOCKER_BENCH_FILE").unwrap()).unwrap();
    let mib = std::env::var("LOCKER_BENCH_MIB").unwrap().parse().unwrap();
    let n = std::env::var("LOCKER_BENCH_PATCHES")
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=10000).contains(&n));
    let result = runtime().unwrap().block_on(trial(&cfg, mib, n));
    println!("RESULT {result}");
}

#[test]
fn slow_owner_can_be_hedged_without_lowering_copy_count() {
    let tmp = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    runtime().unwrap().block_on(async {
        let lab = Lab::start(deployment(EXAMPLE), tmp.path(), other.path()).await;
        let db = |n: &str| lab.members[n].state.read().unwrap().depot.clone().unwrap();
        let cedar = db("cedar");
        let (ready, started) = tokio::sync::oneshot::channel();
        let (release, waiting) = std::sync::mpsc::channel();
        let task = tokio::task::spawn_blocking(move || {
            cedar.with_blocked_index(|| {
                ready.send(()).unwrap();
                let _ = waiting.recv_timeout(Duration::from_secs(5));
            })
        });
        started.await.unwrap();
        let data = vec![42; 4096];
        let id = digest(&data);
        let mut version = 2;
        tokio::time::timeout(Duration::from_secs(2), write(&lab, &mut version, 0, data))
            .await
            .unwrap();
        for n in ["birch", "atlas"] {
            assert!(db(n).read(&id).is_ok());
        }
        assert!(
            lab.members[&lab.leader]
                .state
                .read()
                .unwrap()
                .maintenance
                .write_hedges
                >= 1
        );
        release.send(()).unwrap();
        task.await.unwrap();
        eventually(|| settled(&lab, version)).await;
        assert!(db("cedar").read(&id).is_ok());
    });
}

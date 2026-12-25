//! Storage path only. Real TLS, voters, disk writes and checksums, simulated worker readiness.
use super::*;
mod failures;
mod rebuild;
use locker_core::storage::{Answer, Edit, Mutation};
use ring::rand::{SecureRandom, SystemRandom};

#[test]
#[ignore = "explicit disk I/O benchmark, see docs/storage-engine.md"]
fn physical_volume_benchmark() {
    let file = std::env::var("LOCKER_BENCH_FILE").unwrap();
    let mib: usize = std::env::var("LOCKER_BENCH_MIB")
        .unwrap_or("1".into())
        .parse()
        .unwrap();
    let config = fs::read_to_string(file).unwrap();
    let d = deployment(&config);
    assert_eq!(d.cluster.peers.len(), 3);
    assert!((1..=2048).contains(&mib) && d.cluster.storage["scratch"] as usize >= mib * 1024);
    let batch = d.cluster.storage_policy.batch_kib as usize * 1024;
    let patches: usize = std::env::var("LOCKER_BENCH_PATCHES")
        .unwrap_or("20".into())
        .parse()
        .unwrap();
    assert!((1..=10000).contains(&patches));
    let tmp = tempfile::tempdir_in(".").unwrap();
    let second = tempfile::tempdir().unwrap();

    let run = async {
        let lab = Lab::start(d, tmp.path(), second.path()).await;
        let members = &lab.members;
        let writer = &lab.writer;
        let leader = &lab.leader;
        let send = |change| lab.send(change);
        let mut version = 2;
        let rng = SystemRandom::new();
        let mut prefix = vec![0; 1024 * 1024];
        let mut times = Vec::new();
        let mut applied = Vec::new();
        let mut fill = vec![];
        let mut expected = ring::digest::Context::new(&ring::digest::SHA256);
        for index in 0..mib {
            let mut bytes = vec![0; 1024 * 1024];
            if std::env::var_os("LOCKER_BENCH_TEXT").is_none() {
                rng.fill(&mut bytes).unwrap();
            } else {
                for (i, p) in bytes.chunks_mut(4096).enumerate() {
                    p.fill(0x41);
                    p[..8].copy_from_slice(&((index * 256 + i) as u64).to_le_bytes());
                }
            }
            if index == 0 {
                prefix.copy_from_slice(&bytes);
            }
            if mib > 1 {
                expected.update(&bytes);
            }
            let now = Instant::now();
            for (n, b) in bytes.chunks(batch).enumerate() {
                let offset = (index * 1024 * 1024 + n * batch) as u64;
                assert!(matches!(
                    send(Some(Mutation {
                        version,
                        time: 0,
                        edit: Edit::Write {
                            ino: 2,
                            offset,
                            data: b.to_vec()
                        }
                    }))
                    .await,
                    Answer::Saved
                ));
                version += 1;
            }
            fill.push(now.elapsed().as_secs_f64() * 1000.);
            if (index + 1) % 128 == 0 {
                println!("Committed {} MiB", index + 1);
            }
        }
        if mib == 1 {
            for _ in 0..patches {
                let mut page = vec![0; 4096];
                rng.fill(&mut page).unwrap();
                prefix[20480..24576].copy_from_slice(&page);
                let now = Instant::now();
                assert!(matches!(
                    send(Some(Mutation {
                        version,
                        time: 0,
                        edit: Edit::Write {
                            ino: 2,
                            offset: 20480,
                            data: page
                        }
                    }))
                    .await,
                    Answer::Saved
                ));
                times.push(now.elapsed().as_secs_f64() * 1000.);
                applied.push(members[leader].state.read().unwrap().world.applied);
                version += 1;
            }
            expected.update(&prefix);
        }
        let expected = expected.finish();
        eventually(|| {
            members.values().all(|m| {
                m.state
                    .read()
                    .unwrap()
                    .disks
                    .get("scratch")
                    .is_some_and(|tree| tree.version == version)
            })
        })
        .await;
        tokio::time::sleep(Duration::from_millis(900)).await;
        let mut verified = vec![];
        let mut stored = BTreeMap::new();
        let mut packs = BTreeMap::new();
        // Reopen both the durable journal and segment index. Never use
        // resident writer data or a benchmark-only in-memory read path.
        for n in members.keys() {
            let dir = drive(n, tmp.path(), second.path()).join(n);
            let recovered = quorum::replay_data(&dir.join("state.locker-raft")).unwrap();
            let tree = &recovered.disks["scratch"];
            assert_eq!(tree.version, version);
            let db = blocks::Depot::node(&dir).unwrap();
            packs.insert(n, fs::read_dir(dir.join("blocks")).unwrap().count());
            let size: u64 =
                fs::read_dir(drive(n, tmp.path(), second.path()).join(n).join("blocks"))
                    .unwrap()
                    .map(|e| e.unwrap().metadata().unwrap().len())
                    .sum();
            stored.insert(n, size);
            if size == 0 {
                continue;
            }
            let mut h = ring::digest::Context::new(&ring::digest::SHA256);
            for (id, len) in tree.files[&2].blocks.values() {
                h.update(&db.read(id).unwrap()[..*len as usize]);
            }
            assert_eq!(h.finish().as_ref(), expected.as_ref());
            verified.push(n);
        }
        assert!(verified.len() >= 2);
        let total = fill.iter().sum::<f64>();
        let mut sorted = times.clone();
        sorted.sort_by(f64::total_cmp);
        let median =
            (!times.is_empty()).then(|| (sorted[(patches - 1) / 2] + sorted[patches / 2]) / 2.);
        let p95 = sorted.get((patches * 95).div_ceil(100) - 1);
        println!(
            "RESULT {}",
            serde_json::json!({"batch_bytes":batch,"pack_files":packs,"leader":leader,"writer":writer.node,"mib":mib,"fill_ms":total,"applied":applied,"patch_ms":times,"median_ms":median,"p95_ms":p95,"verified":verified,"stored_bytes":stored,"digest":format!("{expected:?}")})
        );
        drop(lab);
        tokio::time::sleep(Duration::from_millis(350)).await;
    };
    runtime().unwrap().block_on(run);
}

fn drive<'a>(name: &str, first: &'a Path, second: &'a Path) -> &'a Path {
    if name == "birch" { second } else { first }
}
struct Lab {
    retries: std::sync::atomic::AtomicU64,
    members: BTreeMap<String, Member>,
    writer: state::Task,
    leader: String,
    voter: Arc<Transport>,
    operator: Arc<Transport>,
}
impl Lab {
    async fn start(mut d: Deployment, tmp: &Path, second: &Path) -> Self {
        let mut listeners = BTreeMap::new();
        for (name, addr) in &mut d.cluster.peers {
            let l = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            *addr = l.local_addr().unwrap();
            listeners.insert(name.clone(), l);
        }
        let keys = tmp.join("keys");
        identity::create(&keys, "relay", &d.cluster).unwrap();
        fs::create_dir(second.join("keys")).unwrap();
        fs::copy(
            keys.join("birch.locker-ticket"),
            second.join("keys/birch.locker-ticket"),
        )
        .unwrap();
        let operator = Transport::load(&keys.join("operator.locker-id"), true).unwrap();
        let members: BTreeMap<_, _> = listeners
            .into_iter()
            .map(|(n, l)| {
                let m =
                    simulated_node(drive(&n, tmp, second), &n, &format!("{n}.locker-ticket"), l);
                (n, m)
            })
            .collect();
        eventually(|| {
            members
                .values()
                .all(|m| m.state.read().unwrap().leader.is_some())
        })
        .await;
        resize(&operator, d, "bench").await;
        eventually(|| {
            members
                .values()
                .all(|m| m.state.read().unwrap().world.active.is_some())
        })
        .await;
        let (writer, leader) = {
            let s = members["atlas"].state.read().unwrap();
            (
                s.world.writer("scratch").unwrap().clone(),
                s.leader.clone().unwrap(),
            )
        };
        let t = Transport::load(
            &drive(&writer.node, tmp, second)
                .join(&writer.node)
                .join("node.locker-id"),
            false,
        )
        .unwrap();

        let lab = Self {
            retries: 0.into(),
            members,
            writer,
            leader,
            voter: t,
            operator,
        };
        lab.initialize().await;
        lab
    }
    async fn send(&self, change: Option<Mutation>) -> Answer {
        let call = disk::Call {
            volume: "scratch".into(),
            key: self.writer.key.clone(),
            change,
        };
        for _ in 0..25 {
            match wire::storage(&self.voter, &self.leader, &call)
                .await
                .unwrap()
            {
                Answer::Retry => {
                    self.retries
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                answer => return answer,
            }
        }
        panic!("no write acknowledgement")
    }
    async fn initialize(&self) {
        assert!(matches!(self.send(None).await, Answer::Mounted { .. }));
        assert!(matches!(
            self.send(Some(Mutation {
                version: 1,
                time: 0,
                edit: Edit::Create {
                    parent: 1,
                    name: "blob".into(),
                    dir: false,
                    mode: 0o600
                }
            }))
            .await,
            Answer::Saved
        ));
    }
}
#[test]
fn scheduled_export_survives_collection_on_a_two_copy_volume() {
    let tmp = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let text = include_str!("../../../../examples/storage-lab/locker.toml")
        .replace("gc_seconds = 300", "gc_seconds = 2");
    let file = tmp.path().join("locker.toml");
    fs::write(&file, &text).unwrap();
    let run = async {
        let d = deployment(&text);
        let jobs = || archive::jobs(&file, &deployment(&text).cluster).unwrap();
        let lab = Lab::start(d, tmp.path(), second.path()).await;
        let db = |n: &str| lab.members[n].state.read().unwrap().depot.clone().unwrap();
        let page = |v| vec![v; 65536];
        let write = |version, value| {
            lab.send(Some(Mutation {
                version,
                time: 0,
                edit: Edit::Write {
                    ino: 2,
                    offset: 1 << 30,
                    data: page(value),
                },
            }))
        };
        assert!(matches!(write(2, 42).await, Answer::Saved));
        let old = digest(&page(42));
        archive::watch(lab.operator.clone(), jobs(), true)
            .await
            .unwrap();
        let dir = tmp.path().join(".locker-backups/scratch");
        let last = fs::read_to_string(dir.join(".last-backup")).unwrap();
        assert!(dir.join(format!("{}.json", last.trim())).exists());
        assert!(matches!(write(3, 43).await, Answer::Saved));
        archive::watch(lab.operator.clone(), jobs(), true)
            .await
            .unwrap();
        assert_eq!(last, fs::read_to_string(dir.join(".last-backup")).unwrap());
        let new = digest(&page(43));
        eventually(|| {
            ["atlas", "birch"]
                .iter()
                .all(|n| db(n).read(&old).is_err() && db(n).read(&new).is_ok())
        })
        .await;
        assert!(db("cedar").read(&new).is_err());
        assert_eq!(
            blocks::Depot::open(&dir).unwrap().read(&old).unwrap(),
            page(42)
        );
    };
    runtime().unwrap().block_on(run);
}

#[test]
fn placement_and_storage_agree_across_checkpoint_and_gc() {
    let tmp = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let text = LOCAL
        .replace("gc_seconds = 300", "gc_seconds = 2")
        .replace("checkpoint_entries = 512", "checkpoint_entries = 64")
        .replace("ledger", "scratch");
    runtime().unwrap().block_on(async {
        let lab = Lab::start(deployment(&text), tmp.path(), second.path()).await;
        assert_eq!(lab.writer.node, "birch");
        for version in 2..=76 {
            let answer = lab
                .send(Some(Mutation {
                    version,
                    time: 0,
                    edit: Edit::Write {
                        ino: 2,
                        offset: 0,
                        data: vec![version as u8; 4096],
                    },
                }))
                .await;
            assert!(matches!(answer, Answer::Saved));
        }
        eventually(|| {
            lab.members
                .values()
                .all(|m| m.state.read().unwrap().world.gc > 0)
        })
        .await;
        let latest = vec![76; 4096];
        for n in ["atlas", "birch", "cedar"] {
            let path = drive(n, tmp.path(), second.path()).join(n);
            eventually(|| {
                journal::Journal::open(path.join("state.locker-raft"))
                    .unwrap()
                    .base()
                    >= 64
            })
            .await;
            let db = lab.members[n].state.read().unwrap().depot.clone().unwrap();
            if n == "atlas" {
                assert!(db.read(&digest(&latest)).is_err());
            } else {
                assert_eq!(db.read(&digest(&latest)).unwrap(), latest);
            }
            let s = quorum::replay_data(&path.join("state.locker-raft")).unwrap();
            assert_eq!(s.world.storage_order, ["birch", "cedar", "atlas"]);
            assert_eq!(s.disks["scratch"].version, 77);
        }
    });
}

fn damage_test_record(root: &Path, id: &str) {
    use std::io::{Seek, SeekFrom, Write};
    let pack = fs::read_dir(root.join("blocks"))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "lpk"))
        .unwrap();
    let contents = fs::read(&pack).unwrap();
    let mut header = b"LKP1".to_vec();
    header.extend(id.as_bytes());
    let offset = contents
        .windows(header.len())
        .position(|h| h == header)
        .unwrap()
        + 55;
    let mut f = fs::OpenOptions::new().write(true).open(pack).unwrap();
    f.seek(SeekFrom::Start(offset as u64)).unwrap();
    f.write_all(&[contents[offset] ^ 0x80]).unwrap();
    f.sync_all().unwrap();
}

#[test]
fn scrub_detects_rot_in_snapshot_and_live_blocks_and_heals_without_reads() {
    let tmp = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let text = LOCAL.replace("ledger", "scratch").replace(
        "gc_seconds = 300",
        "gc_seconds = 300\nscrub_seconds = 2\nscrub_batch = 1",
    );
    runtime().unwrap().block_on(async {
        let lab = Lab::start(deployment(&text), tmp.path(), other.path()).await;
        for version in 2..=3 {
            let a = lab
                .send(Some(Mutation {
                    version,
                    time: 0,
                    edit: Edit::Write {
                        ino: 2,
                        offset: 0,
                        data: vec![version as u8; 4096],
                    },
                }))
                .await;
            assert!(matches!(a, Answer::Saved));
            if version == 2 {
                let req = Request::Protect {
                    id: "preserved".into(),
                    op: archive::Action {
                        name: "scratch".into(),
                        keep: 1,
                        restore: None,
                        epoch: lab.operator.directory().epoch,
                        gc: 0,
                    },
                };
                assert!(matches!(
                    contact(&lab.operator, &req, &mut None).await.unwrap(),
                    Reply::Accepted
                ));
                eventually(|| {
                    lab.members
                        .values()
                        .all(|m| m.state.read().unwrap().snapshots.contains_key("scratch"))
                })
                .await;
            }
        }
        let node = &lab.members["birch"].state;
        eventually(|| {
            let s = node.read().unwrap();
            s.synced() >= s.last_storage && s.maintenance.scrub_runs > 0
        })
        .await;
        let dir = other.path().join("birch");
        for v in [2, 3] {
            damage_test_record(&dir, &digest(&vec![v; 4096]));
        }
        // No call to read on either damaged page until the periodic pass ends.
        eventually(|| {
            let s = node.read().unwrap();
            s.maintenance.repairs == 2 && s.synced() >= s.last_storage
        })
        .await;
        let db = blocks::Depot::node(&dir).unwrap();
        for v in [2, 3] {
            let data = vec![v; 4096];
            assert_eq!(db.read(&digest(&data)).unwrap(), data);
        }
        let Reply::Text(body) = contact(&lab.operator, &Request::Storage { json: true }, &mut None)
            .await
            .unwrap()
        else {
            panic!("missing status")
        };
        let doc: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(doc["nodes"].as_object().unwrap().len(), 3);
        assert_eq!(doc["volumes"]["scratch"]["snapshots"], 1);
    });
}

#[test]
fn scrub_never_fabricates_data_when_all_sources_are_bad() {
    let tmp = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    runtime().unwrap().block_on(async {
        let lab = Lab::start(
            deployment(&LOCAL.replace("ledger", "scratch")),
            tmp.path(),
            other.path(),
        )
        .await;
        let page = vec![7; 4096];
        let id = digest(&page);
        let a = lab
            .send(Some(Mutation {
                version: 2,
                time: 0,
                edit: Edit::Write {
                    ino: 2,
                    offset: 0,
                    data: page,
                },
            }))
            .await;
        assert!(matches!(a, Answer::Saved));
        let owners = ["birch", "cedar"];
        eventually(|| {
            owners.iter().all(|n| {
                let s = lab.members[*n].state.read().unwrap();
                s.maintenance.scrub_runs > 0 && s.synced() >= s.last_storage
            })
        })
        .await;
        for n in owners {
            damage_test_record(&drive(n, tmp.path(), other.path()).join(n), &id);
        }
        assert!(matches!(
            contact(&lab.operator, &Request::Scrub, &mut None)
                .await
                .unwrap(),
            Reply::Text(_)
        ));
        eventually(|| {
            owners.iter().all(|n| {
                let s = lab.members[*n].state.read().unwrap();
                s.maintenance.unresolved == 1 && s.synced() == 0
            })
        })
        .await;
        let manager = &lab.members[&lab.leader].state;
        eventually(|| {
            let s = manager.read().unwrap();
            owners
                .iter()
                .all(|n| s.health(n).is_some_and(|h| h.storage.unresolved == 1))
        })
        .await;
        let Reply::Text(body) = contact(&lab.operator, &Request::Storage { json: true }, &mut None)
            .await
            .unwrap()
        else {
            panic!("missing status")
        };
        let doc: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(doc["health"], "degraded");
        assert_eq!(doc["verified_owners"], 0);
        for n in owners {
            let s = lab.members[n].state.read().unwrap();
            assert_eq!(s.maintenance.repairs, 0);
            assert!(s.depot.as_ref().unwrap().read(&id).is_err());
        }
        // Reintroducing a verified copy lets the other voter repair on retry.
        let db = |n: &str| lab.members[n].state.read().unwrap().depot.clone().unwrap();
        db("cedar")
            .save(&BTreeMap::from([(id.clone(), vec![7; 4096])]))
            .unwrap();
        eventually(|| {
            owners.iter().all(|n| {
                let s = lab.members[*n].state.read().unwrap();
                s.maintenance.last_error.is_none() && s.synced() >= s.last_storage
            })
        })
        .await;
        assert_eq!(db("birch").read(&id).unwrap(), vec![7; 4096]);
    });
}

#[test]
fn pressure_redirects_writes_and_only_releases_old_copy_after_catch_up() {
    let tmp = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let text = LOCAL
        .replace("ledger", "scratch")
        .replace(
            "min_free_mib = 256",
            "min_free_mib = 4\nresume_free_mib = 6\npressure_gc_seconds = 2\ncompression = false",
        )
        .replace("priority = 100", "priority = 100\ncapacity_mib = 4");
    runtime().unwrap().block_on(async {
        let lab = Lab::start(deployment(&text), tmp.path(), other.path()).await;
        let write = |version, offset, v| {
            lab.send(Some(Mutation {
                version,
                time: 0,
                edit: Edit::Write {
                    ino: 2,
                    offset,
                    data: vec![v; 4096],
                },
            }))
        };
        assert!(matches!(write(2, 0, 1).await, Answer::Saved));
        let peer = &lab.members["birch"].state;
        let manager = &lab.members[&lab.leader].state;
        eventually(|| {
            manager
                .read()
                .unwrap()
                .health("birch")
                .is_some_and(|h| h.budget.pressure)
        })
        .await;
        let db = |n: &str| lab.members[n].state.read().unwrap().depot.clone().unwrap();
        let first = digest(&vec![1; 4096]);
        eventually(|| db("atlas").read(&first).is_ok()).await;
        eventually(|| peer.read().unwrap().world.gc > 0 && db("birch").read(&first).is_err()).await;
        assert!(db("atlas").read(&first).is_ok());
        assert!(db("cedar").read(&first).is_ok());
        assert!(
            peer.read()
                .unwrap()
                .health("birch")
                .unwrap()
                .budget
                .pressure
        );
        // Re-resolve the assignment after a possible automatic writer move.
        eventually(|| {
            let s = manager.read().unwrap();
            s.world.next.is_none() && s.world.writer("scratch").is_some_and(|w| w.node != "birch")
        })
        .await;
        let w = manager
            .read()
            .unwrap()
            .world
            .writer("scratch")
            .unwrap()
            .clone();
        let client = Transport::load(
            &drive(&w.node, tmp.path(), other.path())
                .join(&w.node)
                .join("node.locker-id"),
            false,
        )
        .unwrap();
        let call = disk::Call {
            volume: "scratch".into(),
            key: w.key,
            change: Some(Mutation {
                version: 3,
                time: 0,
                edit: Edit::Write {
                    ino: 2,
                    offset: 4096,
                    data: vec![2; 4096],
                },
            }),
        };
        assert!(matches!(
            wire::storage(&client, &lab.leader, &call).await.unwrap(),
            Answer::Saved
        ));
        let next = digest(&vec![2; 4096]);
        for n in ["atlas", "cedar"] {
            assert!(db(n).read(&next).is_ok());
        }
        assert!(db("birch").read(&next).is_err());
    })
}

#[test]
fn desktop_recovers_stopped_volume_and_rejects_stale_restore() {
    use archive::desktop::operate;
    let tmp = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    runtime().unwrap().block_on(async {
        let lab = Lab::start(
            deployment(&LOCAL.replace("ledger", "scratch")),
            tmp.path(),
            other.path(),
        )
        .await;
        let call =
            |op, point, guard| operate(&lab.operator, out.path(), "scratch", op, point, guard);
        let write = |version| {
            lab.send(Some(Mutation {
                version,
                time: 0,
                edit: Edit::Write {
                    ino: 2,
                    offset: 0,
                    data: vec![version as u8; 4096],
                },
            }))
        };
        assert!(matches!(write(2).await, Answer::Saved));
        let first = call("list", None, None).await.unwrap();
        call("snapshot", None, first["guard"].as_str())
            .await
            .unwrap();
        let saved = call("list", None, None).await.unwrap();
        let key = format!("s-{}", saved["snapshots"][0]["version"].as_str().unwrap());
        assert!(matches!(write(3).await, Answer::Saved));
        let b = call("backup", Some(&key), None).await.unwrap();
        let backup = format!("b-{}", b["backup"].as_str().unwrap());
        call("verify", Some(&backup), None).await.unwrap();
        let active = call("list", None, None).await.unwrap();
        assert!(
            call("restore", Some(&key), active["guard"].as_str())
                .await
                .is_err()
        );
        assert!(call("stop", None, first["guard"].as_str()).await.is_err());
        call("stop", None, active["guard"].as_str()).await.unwrap();
        let stopped = call("list", None, None).await.unwrap();
        assert_eq!(stopped["active"], false);
        call("restore", Some(&backup), stopped["guard"].as_str())
            .await
            .unwrap();
        assert!(
            call("restore", Some(&key), stopped["guard"].as_str())
                .await
                .is_err()
        );
        let latest = call("list", None, None).await.unwrap();
        assert_eq!(latest["snapshots"].as_array().unwrap().len(), 2);
        eventually(|| {
            lab.members.values().all(|m| {
                let s = m.state.read().unwrap();
                s.disks["scratch"]
                    .hashes()
                    .any(|v| v == &digest(&vec![2; 4096]))
            })
        })
        .await;
        let v = format!("s-{}", latest["snapshots"][0]["version"].as_str().unwrap());
        call("restore", Some(&v), latest["guard"].as_str())
            .await
            .unwrap();
        eventually(|| {
            lab.members.values().all(|m| {
                let s = m.state.read().unwrap();
                s.disks["scratch"]
                    .hashes()
                    .any(|v| v == &digest(&vec![3; 4096]))
            })
        })
        .await;
        call("scrub", None, None).await.unwrap();
    });
}

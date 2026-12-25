//! Real Raft peers and TLS sockets. Only the workload's readiness is simulated.
//! The Linux trials exercise the supervisor and FUSE handshake separately.
use super::failover::{lead, write_call};
use super::*;

const TAG: &str = include_str!("../../../../../../examples/tag-team/locker.toml");

#[test]
fn expired_or_replayed_echo_cannot_extend_peer_liveness() {
    let ttl = Duration::from_millis(360);
    let now = Instant::now();
    let mut peer = wire::Contact::default();
    assert_eq!(peer.challenge(10, now - ttl), 0);
    assert_eq!(peer.receive(11, 10, ttl), None);
    assert_eq!(peer.challenge(12, now), 11);
    assert_eq!(peer.receive(13, 12, ttl), Some(now));
    assert_eq!(peer.receive(14, 12, ttl), None);
    assert_eq!(peer.receive(15, 100, ttl), None);
}

#[test]
fn standby_plan_respects_spare_resources_labels_and_disk_pressure() {
    let cfg = format!(
        "{TAG}\n[cluster.requests.writer]\nlabels=[\"ssd\"]\n[cluster.capacity.birch]\nlabels=[\"ssd\"]\n[cluster.capacity.cedar]\nlabels=[\"ssd\"]\n[cluster.capacity.dune]\nlabels=[\"ssd\"]"
    );
    let d = deployment(&cfg);
    let project = &d.bundle.project;
    let spec = &d.cluster;
    let keep = schedule::place(project, spec, None, &Placement::new()).unwrap();
    let mut caps: BTreeMap<_, _> = spec
        .nodes
        .keys()
        .map(|n| {
            (
                n.clone(),
                Budget {
                    cpu: 2000,
                    ram: 1000,
                    free: 500,
                    disk_mib: Some(4096),
                    ..Default::default()
                },
            )
        })
        .collect();
    let plan = |caps: &BTreeMap<_, _>| {
        schedule::standbys(project, spec, Some(caps), &keep)["scratch"].clone()
    };
    assert_eq!(plan(&caps), ["cedar", "dune"]);
    caps.get_mut("cedar").unwrap().pressure = true;
    assert_eq!(plan(&caps), ["dune"]);
    caps.get_mut("dune").unwrap().free = 8;
    assert!(plan(&caps).is_empty());
    assert!(
        Project::parse_document(
            "relay",
            &TAG.replace("warm_standbys = 2", "warm_standbys = 5")
        )
        .is_err()
    );
}

#[test]
fn one_way_writer_loss_then_successor_loss_reconciles() {
    successive_losses(TAG, "atlas");
}

const DRILL: &str = include_str!("../../../../../../examples/fire-drill/locker.toml");

#[test]
fn adaptive_writer_fencing_survives_successive_losses() {
    successive_losses(DRILL, "atlas");
}

#[test]
fn writer_loss_can_also_disconnect_the_observing_leader() {
    successive_losses(DRILL, "birch");
}

#[test]
fn predictive_standbys_skip_risk_and_keep_capacity_constraints() {
    let d = deployment(DRILL);
    let project = &d.bundle.project;
    let spec = &d.cluster;
    let placement = schedule::place(project, spec, None, &Placement::new()).unwrap();
    let mut caps: BTreeMap<_, _> = spec
        .nodes
        .keys()
        .map(|n| {
            (
                n.clone(),
                Budget {
                    cpu: 2000,
                    ram: 1000,
                    free: 500,
                    disk_mib: Some(4096),
                    ..Default::default()
                },
            )
        })
        .collect();
    let reserve = |caps: &BTreeMap<_, _>| {
        schedule::standbys(project, spec, Some(caps), &placement)["scratch"].clone()
    };
    assert_eq!(reserve(&caps), ["cedar", "dune"]);
    caps.get_mut("cedar").unwrap().standby_risk = 1;
    assert_eq!(reserve(&caps), ["dune", "atlas"]);
    caps.get_mut("atlas").unwrap().pressure = true;
    assert_eq!(reserve(&caps), ["dune", "elm"]);
    caps.get_mut("elm").unwrap().free = 1;
    assert_eq!(reserve(&caps), ["dune", "cedar"]);
    assert_eq!(placement.values().next().unwrap(), "birch");
}

#[test]
fn chaos_limits_and_unknown_cases_are_checked_at_parse_time() {
    for (key, bad) in [
        ("warm_standbys = 2", "warm_standbys = 0"),
        ("load_seconds = 5", "load_seconds = 0"),
        ("load_seconds = 5", "load_seconds = 61"),
        ("max_failover_ms = 1000", "max_failover_ms = 0"),
        ("jitter", "bad_case"),
        ("probe_file = \"pulse\"", "probe_file = \"../other\""),
        ("adaptive_failover = true", "adaptive_failover = 1"),
    ] {
        assert!(
            Project::parse_document("relay", &DRILL.replace(key, bad)).is_err(),
            "{bad}"
        );
    }
}

fn successive_losses(config: &str, initial_leader: &str) {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    runtime().unwrap().block_on(async {
        let mut lab = Lab::start(deployment(config), a.path(), b.path()).await;
        lead(&mut lab, initial_leader).await;
        if initial_leader == "birch" {
            assert_eq!(lab.writer.node, initial_leader);
        }
        let mut version = 2;
        let mut data = seed(&lab, &mut version, 2).await;
        eventually(|| {
            ["birch", "cedar", "dune"]
                .iter()
                .all(|n| current(&lab, n, version))
        })
        .await;
        let mut previous = lab.writer.clone();
        let mut previous_client = lab.voter.clone();
        let mut lost = Vec::new();
        for byte in [45, 46] {
            let voter = &lab.members[&previous.node];
            // Discard only frames addressed to this voter. The stale
            // writer can still send fresh health reports and mutations.
            let blocked = lab
                .members
                .keys()
                .filter(|n| **n != previous.node)
                .cloned()
                .collect();
            voter.state.write().unwrap().partition = blocked;
            lost.push(previous.node.clone());
            // Adaptive placement can put the next writer on the observing
            // leader. After cutting its incoming link only the surviving
            // majority can observe the next handoff and fence stale writes.
            let handoff = || {
                lab.members.iter().find_map(|(name, member)| {
                    if lost.contains(name) {
                        return None;
                    }
                    let s = member.state.read().unwrap();
                    let next = s.world.writer("scratch")?;
                    (s.leader.as_ref() == Some(name)
                        && s.health(&previous.node).is_none()
                        && !lost.contains(&next.node))
                    .then(|| (name.clone(), next.clone()))
                })
            };
            eventually(|| handoff().is_some()).await;
            let (leader, next) = handoff().unwrap();
            assert_ne!(next.key, previous.key);
            let peer = &lab.members[&next.node].state;
            eventually(|| {
                peer.read()
                    .unwrap()
                    .world
                    .writer("scratch")
                    .is_some_and(|w| w.key == next.key)
            })
            .await;
            let client =
                Transport::load(&a.path().join(&next.node).join("node.locker-id"), false).unwrap();
            let mount = disk::Call {
                volume: "scratch".into(),
                key: next.key.clone(),
                change: None,
            };
            let Answer::Mounted { tree, .. } = disk::submit(&client, peer, &mount).await.unwrap()
            else {
                panic!("successor not mounted")
            };
            version += 1;
            assert_eq!(tree.version, version);
            let stale = write_call(&previous, version, 255);
            assert!(matches!(
                wire::storage(&previous_client, &leader, &stale)
                    .await
                    .unwrap(),
                Answer::Fenced
            ));
            let edit = write_call(&next, version, byte);
            assert!(matches!(
                disk::submit(&client, peer, &edit).await.unwrap(),
                Answer::Saved
            ));
            version += 1;
            data[..4096].fill(byte);
            previous = next;
            previous_client = client;
        }
        for n in &lost {
            lab.members[n].state.write().unwrap().partition.clear();
        }
        eventually(|| {
            lab.members.values().all(|m| {
                let s = m.state.read().unwrap();
                s.world
                    .writer("scratch")
                    .is_some_and(|w| w.key == previous.key)
                    && s.disks["scratch"].version == version
                    && s.capacities().len() == 5
            })
        })
        .await;
        eventually(|| {
            ["birch", "cedar", "dune"]
                .iter()
                .all(|n| current(&lab, n, version))
        })
        .await;
        for n in ["birch", "cedar", "dune"] {
            let s = lab.members[n].state.read().unwrap();
            let tree = &s.disks["scratch"];
            for (i, page) in data.chunks(4096).enumerate() {
                let id = &tree.files[&2].blocks[&(i as u32)].0;
                assert_eq!(s.depot.as_ref().unwrap().read(id).unwrap(), page);
            }
        }
    })
}

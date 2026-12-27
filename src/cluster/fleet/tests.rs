use super::*;
mod global;
pub(super) mod pebble;
use schedule::Budget;
use state::{Change, World};

const RELAY: &str = include_str!("../../../examples/relay/locker.toml");

#[test]
fn console_review_is_bound_to_workload_assignment_term_and_operator() {
    let mut s = state::Data::default();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("keys");
    let d = deployment(RELAY);
    identity::create(&dir, "relay", &d.cluster).unwrap();
    let t = Transport::load(&dir.join("atlas.locker-ticket"), false).unwrap();
    let roster = t.directory();
    let plan = schedule::place(&d.bundle.project, &d.cluster, None, &Placement::new()).unwrap();
    let mut changes = rows(&d.bundle.project, &plan, |_, _| "keep");
    let token = |s: &state::Data, d: &Deployment, rows: &[Row], pin: &str| {
        console::token(s, &roster, pin, d, rows).unwrap()
    };
    let original = token(&s, &d, &changes, "first");
    s.world.applied += 1;
    assert_eq!(original, token(&s, &d, &changes, "first"));
    assert_ne!(original, token(&s, &d, &changes, "second"));
    assert_ne!(
        original,
        token(
            &s,
            &deployment(&RELAY.replace("blue", "green")),
            &changes,
            "first"
        )
    );
    s.term += 1;
    assert_ne!(original, token(&s, &d, &changes, "first"));
    s.term -= 1;
    changes[0].node.push('x');
    assert_ne!(original, token(&s, &d, &changes, "first"));
    s.world.apply(begin(RELAY, "initial")).unwrap();
    assert!(console::cancel_token(&s, &roster, "first").is_none());
    while s.world.next.is_some() {
        s.world.apply(Change::Promote).unwrap();
    }
    let scale = |service: &str, replicas| {
        console::Proposal::Scale {
            service: service.into(),
            replicas,
        }
        .resolve(&s)
    };
    assert!(scale("missing", 3).is_err());
    assert!(scale("web", 0).is_err());
    assert!(scale("web", 2).is_err());
    let scaled = scale("web", 3).unwrap();
    assert_eq!(scaled.bundle.project.workload().services["web"].replicas, 3);
    assert_eq!(
        scaled.bundle.project.workload().services["api"],
        d.bundle.project.workload().services["api"]
    );
    s.world
        .apply(begin(&RELAY.replace("blue", "green"), "rolling"))
        .unwrap();
    let snap = console::snapshot(&s, &roster, &t, None);
    assert_eq!(snap["phase"], "rolling");
    assert_eq!(snap["nodes"].as_array().unwrap().len(), 3);
    assert_eq!(snap["tasks"][0]["step"], "checking");
    assert!(snap["cancel"].is_string());
    for secret in [
        "blue",
        "green",
        "RELEASE",
        "/tmp/index.html",
        "command",
        "private_key",
    ] {
        assert!(!snap.to_string().contains(secret));
    }
    s.world.index += 1;
    assert_ne!(
        snap["cancel"],
        console::cancel_token(&s, &roster, t.operator_pin()).unwrap()
    );
    s.world.draining = true;
    assert!(console::cancel_token(&s, &roster, t.operator_pin()).is_none());
}

#[test]
fn console_accepts_url_safe_review_tokens_starting_with_dash() {
    use clap::Parser;
    for arg in ["--pin", "--expect", "--cancel"] {
        assert!(
            crate::Cli::try_parse_from(["locker", "fleet", "console", arg, "-3-example"]).is_ok()
        );
    }
}

pub(super) fn deployment(text: &str) -> Deployment {
    let (project, cluster) = Project::parse_document("relay", text).unwrap();
    Deployment {
        cluster: cluster.unwrap(),
        bundle: Bundle {
            project,
            bind_root: None,
            files: BTreeMap::new(),
        },
    }
}

#[test]
fn reservations_fit_live_headroom_and_protect_survivors() {
    let d = deployment(RELAY);
    let plan = |stats: Option<&BTreeMap<String, Budget>>, current: &Placement| {
        schedule::place(&d.bundle.project, &d.cluster, stats, current)
    };
    let initial = plan(None, &Placement::new()).unwrap();
    assert_eq!(
        initial.values().collect::<Vec<_>>(),
        ["atlas", "birch", "cedar"]
    );
    let mut live: BTreeMap<_, _> = d
        .cluster
        .peers
        .keys()
        .map(|n| {
            (
                n.clone(),
                Budget {
                    cpu: 2000,
                    ram: 1024,
                    free: 256,
                    ..Default::default()
                },
            )
        })
        .collect();
    live.get_mut("atlas").unwrap().free = 70;
    let moved = plan(Some(&live), &Placement::new()).unwrap();
    assert_eq!(
        moved.values().collect::<Vec<_>>(),
        ["cedar", "birch", "cedar"]
    );
    assert_eq!(plan(Some(&live), &initial).unwrap(), initial);
    live.remove("atlas");
    assert_eq!(plan(Some(&live), &initial).unwrap(), moved);
    live.get_mut("cedar").unwrap().cpu = 500;
    assert!(plan(Some(&live), &initial).is_err());
}

#[test]
fn constrained_first_search_finds_a_fit_greedy_spreading_misses() {
    let text = r#"
[cluster.nodes]
a=2
b=2
c=1
[cluster.peers]
a="127.0.0.1:7001"
b="127.0.0.1:7002"
c="127.0.0.1:7003"
[cluster.capacity.a]
cpu_millis=1000
[cluster.capacity.b]
cpu_millis=600
[cluster.capacity.c]
cpu_millis=50
[cluster.requests.alpha]
cpu_millis=600
memory_mb=70
[cluster.requests.beta]
cpu_millis=500
memory_mb=50
[cluster.requests.gamma]
cpu_millis=500
memory_mb=50
[alpha]
image="busybox"
[beta]
image="busybox"
[gamma]
image="busybox"
"#;
    let d = deployment(text);
    let plan = schedule::place(&d.bundle.project, &d.cluster, None, &Placement::new()).unwrap();
    assert_eq!(plan.values().collect::<Vec<_>>(), ["b", "a", "a"]);
}

#[test]
fn native_config_rejects_ambiguous_or_incomplete_rosters() {
    for text in [
        RELAY.replace("192.0.2.11:7441", "192.0.2.12:7442"),
        RELAY.replace("192.0.2.11:7441", "0.0.0.0:7441"),
        RELAY.replace("192.0.2.11:7441", "192.0.2.11:8099"),
        RELAY.replace("cluster.requests.api", "cluster.requests.unknown"),
        RELAY.replace("cpu_millis = 600", "cpu_millis = 0"),
        RELAY.replace("cedar = 3", "other = 3"),
    ] {
        assert!(Project::parse_document("relay", &text).is_err());
    }
}

fn begin(text: &str, id: &str) -> Change {
    let d = deployment(text);
    let placements =
        schedule::place(&d.bundle.project, &d.cluster, None, &Placement::new()).unwrap();
    Change::Begin(id.into(), Box::new(d), placements.into_iter().collect())
}

#[test]
fn replay_honors_dependency_order_and_rollback_after_promotion() {
    let mut state = World::default();
    state.apply(begin(RELAY, "blue")).unwrap();
    assert_eq!(state.wanted("atlas").len(), 1);
    assert!(state.wanted("birch").is_empty());
    assert!(state.routes(8098).is_empty());
    for _ in 0..3 {
        state.apply(Change::Promote).unwrap();
    }
    let original = state.routes(8098)[0].key.clone();
    let unchanged = state.routes(8099)[0].key.clone();
    state
        .apply(begin(&RELAY.replace("blue", "green"), "green"))
        .unwrap();
    assert_eq!(state.wanted("atlas").len(), 2);
    assert_eq!(state.routes(8098)[0].key, original);
    state.apply(Change::Promote).unwrap();
    assert_ne!(state.routes(8098)[0].key, original);
    assert_eq!(state.routes(8099)[0].key, unchanged);
    state.apply(Change::Rollback("health".into())).unwrap();
    assert_eq!(state.routes(8098)[0].key, original);
    assert_eq!(state.wanted("atlas").len(), 1);
    state.apply(Change::Down("stop".into())).unwrap();
    assert!(state.ports().is_empty());
}

#[test]
fn provisioned_identities_are_scoped_and_enrollment_is_exclusive() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("keys");
    let d = deployment(RELAY);
    identity::create(&dir, "relay", &d.cluster).unwrap();
    assert!(identity::create(&dir, "relay", &d.cluster).is_err());
    let operator = dir.join("operator.locker-id");
    let atlas = dir.join("atlas.locker-ticket");
    assert!(Transport::load(&operator, false).is_err());
    assert!(Transport::load(&atlas, true).is_err());
    let state = tmp.path().join("state");
    identity::join(&atlas, &state).unwrap();
    assert!(identity::join(&dir.join("birch.locker-ticket"), &state).is_err());
    let mut forged: serde_json::Value = serde_json::from_slice(&fs::read(&atlas).unwrap()).unwrap();
    forged["name"] = "birch".into();
    fs::write(&atlas, serde_json::to_vec(&forged).unwrap()).unwrap();
    assert!(Transport::load(&atlas, false).is_err());
}

struct Member {
    control: tokio::sync::mpsc::Sender<wire::Event>,
    task: tokio::task::JoinHandle<Result<()>>,
    network: tokio::task::JoinHandle<Result<()>>,
    worker: tokio::task::JoinHandle<()>,
    state: state::Shared,
}
impl Drop for Member {
    fn drop(&mut self) {
        self.task.abort();
        self.network.abort();
        self.worker.abort();
    }
}

async fn eventually(test: impl Fn() -> bool) {
    let start = Instant::now();
    while !test() {
        assert!(
            start.elapsed() < Duration::from_secs(14),
            "quorum did not converge"
        );
        tokio::time::sleep(Duration::from_millis(75)).await;
    }
}

// Real TLS sockets, the production Raft event loop and disk journal. Down
// markers exercise replicated writes without requiring Linux containers.
#[test]
fn elect_replace_commit_and_replay_three_voters() {
    runtime().unwrap().block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("keys");
        let mut d = deployment(RELAY);
        let mut listeners = BTreeMap::new();
        for (n, addr) in &mut d.cluster.peers {
            let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            *addr = socket.local_addr().unwrap();
            listeners.insert(n.clone(), socket);
        }
        identity::create(&dir, "relay", &d.cluster).unwrap();
        let operator = Transport::load(&dir.join("operator.locker-id"), true).unwrap();
        let mut members = BTreeMap::new();
        for (name, listener) in listeners {
            let folder = tmp.path().join(&name);
            identity::join(&dir.join(format!("{name}.locker-ticket")), &folder).unwrap();
            let t = Transport::load(&folder.join("node.locker-id"), false).unwrap();
            let shared = state::Shared::default();
            let (tx, rx) = tokio::sync::mpsc::channel(128);
            let out = wire::links(&t, &shared);
            let network =
                tokio::spawn(wire::serve(listener, t.clone(), shared.clone(), tx.clone()));
            let worker = tokio::spawn(worker::run(t.clone(), shared.clone()));
            let state = shared.clone();
            let task = tokio::spawn(async move { quorum::run(t, &folder, shared, rx, out).await });
            members.insert(
                name,
                Member {
                    control: tx,
                    task,
                    network,
                    worker,
                    state,
                },
            );
        }
        for marker in ["one", "two"] {
            let leader = || {
                members.iter().find_map(|(n, m)| {
                    let s = m.state.read().unwrap();
                    (s.leader.as_ref() == Some(n) && s.capacities().len() >= 2 && s.world.index > 0)
                        .then(|| n.clone())
                })
            };
            eventually(|| leader().is_some()).await;
            let elected = leader().unwrap();
            let response = wire::admin(&operator, &elected, &Request::Down(marker.into()))
                .await
                .unwrap();
            assert!(matches!(response, Reply::Accepted));
            eventually(|| {
                members
                    .values()
                    .all(|m| m.state.read().unwrap().world.id == marker)
            })
            .await;
            if marker == "one" {
                drop(members.remove(&elected));
            }
        }
        for name in members.keys() {
            let state = quorum::replay(&tmp.path().join(name).join("state.locker-raft")).unwrap();
            assert_eq!(state.id, "two");
        }
    });
}

// The same peer transport, Raft log and manager as node serve. A synthetic
// worker reports successful starts so this also runs on non-Linux CI.
fn simulated_node(dir: &Path, name: &str, ticket: &str, listener: TcpListener) -> Member {
    let folder = dir.join(name);
    if !folder.exists() {
        identity::join(&dir.join("keys").join(ticket), &folder).unwrap();
    }
    let t = Transport::load(&folder.join("node.locker-id"), false).unwrap();
    let shared = state::Shared::default();
    let (tx, rx) = tokio::sync::mpsc::channel(128);
    let out = wire::links(&t, &shared);
    let network = tokio::spawn(wire::serve(listener, t.clone(), shared.clone(), tx.clone()));
    let state = shared.clone();
    let stats = state.clone();
    let local = name.to_string();
    let worker = tokio::spawn(async move {
        loop {
            {
                let mut s = stats.write().unwrap();
                let h = state::Health {
                    budget: Budget {
                        cpu: 2000,
                        ram: 768,
                        free: 500,
                        disk_mib: Some(4096),
                        ..Default::default()
                    },
                    applied: s.world.index,
                    ready: s.world.wanted(&local).into_keys().collect(),
                    ..Default::default()
                };
                s.record_health(&local, h);
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    });
    let task = tokio::spawn(async move { quorum::run(t, &folder, shared, rx, out).await });
    Member {
        control: tx,
        task,
        network,
        worker,
        state,
    }
}

const CUBBIES: &str = include_str!("../../../examples/cubbies/locker.toml");

#[test]
fn rebalance_only_moves_useful_slots_and_respects_headroom() {
    let d = deployment(CUBBIES);
    let mut live = BTreeMap::new();
    let cap = Budget {
        cpu: 2000,
        ram: 768,
        free: 500,
        ..Default::default()
    };
    for n in ["atlas", "birch", "cedar"] {
        live.insert(n.into(), cap);
    }
    let plan = |stats: &BTreeMap<String, Budget>, keep: &Placement| {
        schedule::balanced(&d.bundle.project, &d.cluster, Some(stats), keep).unwrap()
    };
    let start = plan(&live, &Placement::new());
    live.insert("amber".into(), Budget { free: 1, ..cap });
    assert_eq!(plan(&live, &start), start);
    live.insert("amber".into(), cap);
    live.insert("dune".into(), cap);
    let spread = plan(&live, &start);
    assert_eq!(spread.values().collect::<BTreeSet<_>>().len(), 5);
    assert_eq!(
        spread
            .iter()
            .filter(|(k, v)| start.get(*k) != Some(*v))
            .count(),
        2
    );
    assert_eq!(plan(&live, &spread), spread);
}

async fn resize(operator: &Transport, d: Deployment, id: &str) {
    contact(operator, &Request::Status, &mut None)
        .await
        .unwrap();
    let additions = operator.invite(&d.cluster).unwrap();
    let req = Request::Apply {
        id: id.to_string(),
        epoch: operator.directory().epoch,
        additions,
        deployment: Box::new(d),
        preview: None,
    };
    assert!(matches!(
        contact(operator, &req, &mut None).await.unwrap(),
        Reply::Accepted
    ));
}

#[test]
fn grow_promote_transfer_drain_and_restore_membership() {
    runtime().unwrap().block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let keys = tmp.path().join("keys");
        let mut d = deployment(CUBBIES);
        let mut restart = BTreeMap::new();
        let mut listeners = BTreeMap::new();
        for (n, addr) in &mut d.cluster.peers {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            *addr = listener.local_addr().unwrap();
            let socket = listener.into_std().unwrap();
            restart.insert(n.clone(), socket.try_clone().unwrap());
            listeners.insert(n.clone(), TcpListener::from_std(socket).unwrap());
        }
        let mut base = deployment(CUBBIES).cluster;
        base.peers.clone_from(&d.cluster.peers);
        for n in ["amber", "dune"] {
            base.nodes.remove(n);
            base.peers.remove(n);
        }
        identity::create(&keys, "relay", &base).unwrap();
        let file = keys.join("operator.locker-id");
        let operator = Transport::load(&file, true).unwrap();
        let mut members = BTreeMap::new();
        for n in base.nodes.keys() {
            members.insert(
                n.clone(),
                simulated_node(
                    tmp.path(),
                    n,
                    &format!("{n}.locker-ticket"),
                    listeners.remove(n).unwrap(),
                ),
            );
        }
        eventually(|| {
            members
                .values()
                .all(|m| m.state.read().unwrap().leader.is_some())
        })
        .await;
        let spec = d.cluster.peers.clone();
        resize(&operator, d, "grow").await;
        eventually(|| {
            members
                .values()
                .all(|m| m.state.read().unwrap().world.index >= 4)
        })
        .await;
        contact(&operator, &Request::Status, &mut None)
            .await
            .unwrap();
        assert_eq!(operator.directory().members.len(), 5);
        assert_eq!(operator.directory().voters().count(), 3);
        assert_eq!(operator.number("atlas"), 1);
        for (n, id) in [("dune", 5), ("amber", 4)] {
            members.insert(
                n.into(),
                simulated_node(
                    tmp.path(),
                    n,
                    &format!("{n}.{id}.locker-ticket"),
                    listeners.remove(n).unwrap(),
                ),
            );
        }
        let complete = |members: &BTreeMap<String, Member>, id: &str| {
            members.values().all(|m| {
                let s = m.state.read().unwrap();
                s.world.id == id
                    && s.world.goal.is_none()
                    && !s.world.draining
                    && s.world.next.is_none()
                    && s.world.active.is_some()
            })
        };
        eventually(|| complete(&members, "grow")).await;
        contact(&operator, &Request::Status, &mut None)
            .await
            .unwrap();
        assert_eq!(operator.directory().voters().count(), 5);
        let s = &members["atlas"].state;
        let leader = s.read().unwrap().leader.clone().unwrap();
        let mut target = deployment(CUBBIES);
        target.cluster.peers = spec;
        target.cluster.peers.remove(&leader);
        target.cluster.nodes.remove(&leader);
        resize(&operator, target, "shrink").await;
        let retired = members.remove(&leader).unwrap();
        eventually(|| complete(&members, "shrink")).await;
        contact(&operator, &Request::Status, &mut None)
            .await
            .unwrap();
        assert_eq!(operator.number(&leader), 0);
        assert_eq!(operator.directory().voters().count(), 4);
        assert_eq!(
            Transport::load(&file, true).unwrap().directory(),
            operator.directory()
        );
        for (n, m) in &members {
            let replayed = quorum::replay(&tmp.path().join(n).join("state.locker-raft")).unwrap();
            assert!(!replayed.draining && replayed.goal.is_none());
            assert!(
                !replayed
                    .active
                    .unwrap()
                    .tasks
                    .iter()
                    .any(|t| t.node == leader)
            );
            assert_ne!(m.state.read().unwrap().leader, Some(leader.clone()));
        }
        drop(retired);
        // Restart all surviving managers from their original credentials
        // and durable logs. Keep the listening sockets reserved across the
        // restart to avoid racing another test for an ephemeral port.
        drop(members);
        tokio::time::sleep(Duration::from_millis(250)).await;
        let restored = operator.directory();
        let mut restarted = BTreeMap::new();
        for n in restored.voters() {
            let socket = TcpListener::from_std(restart.remove(n).unwrap()).unwrap();
            restarted.insert(n.clone(), simulated_node(tmp.path(), n, "unused", socket));
        }
        eventually(|| {
            complete(&restarted, "shrink")
                && restarted
                    .values()
                    .all(|m| m.state.read().unwrap().leader.is_some())
        })
        .await;
        let operator = Transport::load(&file, true).unwrap();
        assert!(matches!(
            contact(&operator, &Request::Down("restored".into()), &mut None)
                .await
                .unwrap(),
            Reply::Accepted
        ));
        eventually(|| {
            restarted
                .values()
                .all(|m| m.state.read().unwrap().world.id == "restored")
        })
        .await;
        assert_eq!(operator.directory(), restored);
    });
}

#[test]
fn ingress_fenced_after_replacement_before_revocation() {
    let mut world = World::default();
    world.apply(begin(CUBBIES, "first")).unwrap();
    while world.next.is_some() {
        world.apply(Change::Promote).unwrap();
    }
    let mut d = deployment(CUBBIES);
    d.cluster.nodes.remove("atlas");
    d.cluster.peers.remove("atlas");
    let placement = schedule::balanced(
        &d.bundle.project,
        &d.cluster,
        None,
        &world.active.as_ref().unwrap().placement(),
    )
    .unwrap();
    world
        .apply(Change::Resize("drain".into(), Box::new(d), BTreeMap::new()))
        .unwrap();
    world
        .apply(Change::Rebalance(placement.into_iter().collect()))
        .unwrap();
    assert!(!world.leaving("atlas"));
    while world.next.is_some() {
        world.apply(Change::Promote).unwrap();
    }
    assert!(world.leaving("atlas"));
    assert!(!world.leaving("dune"));
    assert!(world.wanted("atlas").is_empty());
}

#[test]
fn new_voters_need_a_majority_and_retired_ids_are_never_reissued() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("keys");
    let d = deployment(CUBBIES);
    identity::create(&dir, "relay", &d.cluster).unwrap();
    let operator = Transport::load(&dir.join("operator.locker-id"), true).unwrap();
    let mut roster = (*operator.directory()).clone();
    let mut stats = state::Data::default();
    for n in ["atlas", "birch"] {
        stats
            .stats
            .insert(n.into(), (Instant::now(), state::Health::default()));
    }
    assert!(!roster.majority(&stats));
    stats
        .stats
        .insert("cedar".into(), (Instant::now(), state::Health::default()));
    assert!(roster.majority(&stats));
    let stale = roster.members.remove("amber").unwrap();
    roster.epoch += 1;
    operator.install(roster.clone()).unwrap();
    let invite = operator.invite(&d.cluster).unwrap();
    assert_eq!(invite["amber"].id, 6);
    assert_ne!(invite["amber"].pin, stale.pin);
    assert_eq!(operator.invite(&d.cluster).unwrap(), invite);
    roster.check_additions(&d.cluster, &invite).unwrap();
    assert!(
        roster
            .check_additions(&d.cluster, &BTreeMap::from([("amber".into(), stale)]))
            .is_err()
    );
    let mut moved = d.cluster;
    moved.peers.get_mut("birch").unwrap().set_port(7832);
    assert!(operator.invite(&moved).is_err());
}

#[test]
fn native_roster_bounds_apply_to_enrollment_and_planning() {
    let config = |count: usize| {
        let mut text = String::from("[cluster.nodes]\n");
        for i in 1..=count {
            text.push_str(&format!("n{i} = 2\n"));
        }
        text.push_str("[cluster.peers]\n");
        for i in 1..=count {
            text.push_str(&format!("n{i} = \"192.0.2.{i}:7441\"\n"));
        }
        text.push_str("[web]\nimage=\"busybox\"\nreplicas=3\n");
        text
    };
    assert!(Project::parse_document("relay", &config(2)).is_err());
    assert!(Project::parse_document("relay", &config(33)).is_err());
    let d = deployment(&config(32));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("keys");
    identity::create(&dir, "relay", &d.cluster).unwrap();
    let t = Transport::load(&dir.join("n32.locker-ticket"), false).unwrap();
    let (voters, learners) = t.directory().config();
    assert_eq!(voters.len(), 32);
    assert!(learners.is_empty());
    let plan = schedule::balanced(&d.bundle.project, &d.cluster, None, &Placement::new()).unwrap();
    assert_eq!(plan.values().collect::<BTreeSet<_>>().len(), 3);
}

const KEEPSAKE: &str = include_str!("../../../examples/keepsake/locker.toml");

#[test]
fn storage_needs_an_explicit_bounded_single_writer() {
    for text in [
        KEEPSAKE.replace("ledger:/data", "./ledger:/data"),
        KEEPSAKE.replace("ledger:/data", "lost:/data"),
        KEEPSAKE.replace("ledger:/data", "ledger:/data:ro"),
        KEEPSAKE.replace("ledger = 1024", "ledger = 2097153"),
        KEEPSAKE.replace("[counter]", "[counter]\nreplicas=2"),
        format!("{KEEPSAKE}\n[second]\nimage='busybox'\nvolumes=['ledger:/store']"),
    ] {
        assert!(Project::parse_document("relay", &text).is_err());
    }
}

#[test]
fn volume_writes_survive_compaction_new_learner_and_restart() {
    use locker_core::storage::{Answer, Edit, Mutation};
    runtime().unwrap().block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let keys = tmp.path().join("keys");
        let mut d = deployment(KEEPSAKE);
        let mut listeners = BTreeMap::new();
        let mut restart = BTreeMap::new();
        for n in ["atlas", "birch", "cedar", "dune"] {
            let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap()
                .into_std()
                .unwrap();
            if let Some(a) = d.cluster.peers.get_mut(n) {
                *a = socket.local_addr().unwrap();
            }
            restart.insert(n.to_owned(), socket.try_clone().unwrap());
            listeners.insert(n.to_owned(), TcpListener::from_std(socket).unwrap());
        }
        identity::create(&keys, "relay", &d.cluster).unwrap();
        let operator = Transport::load(&keys.join("operator.locker-id"), true).unwrap();
        let mut members = BTreeMap::new();
        for n in d.cluster.peers.keys() {
            members.insert(
                n.clone(),
                simulated_node(
                    tmp.path(),
                    n,
                    &format!("{n}.locker-ticket"),
                    listeners.remove(n).unwrap(),
                ),
            );
        }
        eventually(|| {
            members
                .values()
                .all(|m| m.state.read().unwrap().leader.is_some())
        })
        .await;
        let mut expanded = deployment(KEEPSAKE);
        expanded.cluster.peers.clone_from(&d.cluster.peers);
        expanded
            .cluster
            .peers
            .insert("dune".into(), listeners["dune"].local_addr().unwrap());
        expanded.cluster.nodes.insert("dune".into(), 3);
        resize(&operator, d, "stateful").await;
        eventually(|| {
            members
                .values()
                .all(|m| m.state.read().unwrap().world.active.is_some())
        })
        .await;
        let task = members["atlas"]
            .state
            .read()
            .unwrap()
            .world
            .writer("ledger")
            .unwrap()
            .clone();
        let t =
            Transport::load(&tmp.path().join(&task.node).join("node.locker-id"), false).unwrap();
        let leader = members["atlas"]
            .state
            .read()
            .unwrap()
            .leader
            .clone()
            .unwrap();
        let request = |change| disk::Call {
            volume: "ledger".into(),
            key: task.key.clone(),
            change,
        };
        let mount = wire::storage(&t, &leader, &request(None)).await.unwrap();
        assert!(matches!(mount,Answer::Mounted{tree,..} if tree.version==1));
        const LAST: u64 = 512_u64 + 4;
        const FULL: u64 = LAST - 1;
        for version in 1..=LAST {
            let edit = if version == 1 {
                Edit::Create {
                    parent: 1,
                    name: "count".into(),
                    dir: false,
                    mode: 0o644,
                }
            } else {
                Edit::Write {
                    ino: 2,
                    offset: if version == LAST { 4095 } else { 0 },
                    data: match version {
                        FULL => vec![35; 8192],
                        LAST => vec![36, 37],
                        _ => vec![version as u8],
                    },
                }
            };
            let call = request(Some(Mutation {
                version,
                time: 100,
                edit,
            }));
            assert!(matches!(
                wire::storage(&t, &leader, &call).await.unwrap(),
                Answer::Saved
            ));
            if version == 1 {
                assert!(matches!(
                    wire::storage(&t, &leader, &call).await.unwrap(),
                    Answer::Fenced
                ));
            }
        }
        eventually(|| {
            members.values().all(|m| {
                m.state
                    .read()
                    .unwrap()
                    .disks
                    .get("ledger")
                    .is_some_and(|d| d.version == LAST + 1)
            })
        })
        .await;
        let journal =
            |n: &str| journal::Journal::open(tmp.path().join(n).join("state.locker-raft")).unwrap();
        eventually(|| journal(&leader).base() >= 512).await;
        let before = journal(&leader);
        assert!(before.base() >= 512_u64 && before.entries.len() < 32);
        // A blank learner has no entries in common with this compacted log.
        resize(&operator, expanded, "add").await;
        eventually(|| {
            members
                .values()
                .all(|m| m.state.read().unwrap().world.id == "add")
        })
        .await;
        members.insert(
            "dune".into(),
            simulated_node(
                tmp.path(),
                "dune",
                "dune.4.locker-ticket",
                listeners.remove("dune").unwrap(),
            ),
        );
        eventually(|| {
            members.values().all(|m| {
                let s = m.state.read().unwrap();
                s.world.id == "add"
                    && s.world.goal.is_none()
                    && s.world.next.is_none()
                    && !s.world.draining
            })
        })
        .await;
        assert!(journal("dune").base() >= before.base());
        contact(&operator, &Request::Status, &mut None)
            .await
            .unwrap();
        assert_eq!(operator.directory().voters().count(), 4);
        let reply = contact(&operator, &Request::Down("stop".into()), &mut None)
            .await
            .unwrap();
        assert!(matches!(reply, Reply::Accepted));
        eventually(|| {
            members
                .values()
                .all(|m| m.state.read().unwrap().world.id == "stop")
        })
        .await;
        assert!(matches!(
            wire::storage(&t, &leader, &request(None)).await.unwrap(),
            Answer::Fenced
        ));
        drop(members);
        tokio::time::sleep(Duration::from_millis(250)).await;
        let mut nodes = BTreeMap::new();
        for (n, fd) in restart {
            nodes.insert(
                n.clone(),
                simulated_node(tmp.path(), &n, "unused", TcpListener::from_std(fd).unwrap()),
            );
        }
        eventually(|| {
            nodes
                .values()
                .all(|m| m.state.read().unwrap().leader.is_some())
        })
        .await;
        for m in nodes.values() {
            let s = m.state.read().unwrap();
            assert_eq!(s.world.id, "stop");
            let file = &s.disks["ledger"].files[&2];
            assert!(file.data.is_empty());
            let db = s.depot.as_ref().unwrap();
            let mut expected = vec![35; 8192];
            expected[4095..4097].copy_from_slice(&[36, 37]);
            let actual: Vec<_> = file
                .blocks
                .values()
                .flat_map(|(id, _)| db.read(id).unwrap())
                .collect();
            assert_eq!(actual, expected);
        }
    });
}

#[test]
fn stale_assignment_cannot_write_after_a_move_or_rollback() {
    use locker_core::storage::{Edit, Mutation};
    let mut s = state::Data::default();
    s.world.apply(begin(KEEPSAKE, "blue")).unwrap();
    s.world.apply(Change::Promote).unwrap();
    let old = s.world.writer("ledger").unwrap().clone();
    let record = |task: &state::Task, change| disk::Record {
        receipt: None,
        retry: false,
        node: task.node.clone(),
        call: disk::Call {
            key: task.key.clone(),
            volume: "ledger".into(),
            change,
        },
    };
    record(&old, None).commit(&mut s, false).unwrap();
    let add = || {
        Some(Mutation {
            version: 1,
            time: 1,
            edit: Edit::Create {
                parent: 1,
                name: "v".into(),
                dir: false,
                mode: 0o644,
            },
        })
    };
    assert!(record(&old, add()).quota(&s).is_some());
    s.world.applied = 4;
    let mut d = deployment(KEEPSAKE);
    d.cluster.storage.insert("ledger".into(), 64);
    assert!(disk::validate(&s, &d.cluster).is_err());
    s.world
        .apply(Change::Begin(
            "next".into(),
            Box::new(d),
            vec![(old.slot.clone(), "cedar".into())],
        ))
        .unwrap();
    assert!(s.world.wanted(&old.node).is_empty());
    assert!(record(&old, add()).quota(&s).is_none());
    let replacement = s.world.writer("ledger").unwrap().clone();
    assert!(record(&replacement, None).quota(&s).is_some());
    s.world.applied = 5;
    s.world.apply(Change::Rollback("test".into())).unwrap();
    assert!(record(&old, add()).quota(&s).is_none());
    assert!(record(&replacement, None).quota(&s).is_none());
    assert!(
        record(s.world.writer("ledger").unwrap(), None)
            .quota(&s)
            .is_some()
    );
}

#[test]
fn checkpoint_corruption_never_bootstraps_an_empty_volume() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("keys");
    let d = deployment(KEEPSAKE);
    identity::create(&dir, "relay", &d.cluster).unwrap();
    let t = Transport::load(&dir.join("operator.locker-id"), true).unwrap();
    let path = tmp.path().join("state.locker-raft");
    let mut j = journal::Journal::open(path.clone()).unwrap();
    let mut s = state::Data::default();
    s.world.applied = 42;
    s.disks.insert("ledger".to_owned(), Default::default());
    j.hard.commit = 42;
    j.hard.term = 2;
    j.replace(journal::encode(&s, &t.directory(), 2).unwrap())
        .unwrap();
    assert_eq!(journal::Journal::open(path.clone()).unwrap().base(), 42);
    let snapshot = fs::read_dir(tmp.path())
        .unwrap()
        .flatten()
        .find(|f| f.file_name().to_string_lossy().starts_with("snapshot-"))
        .unwrap()
        .path();
    fs::write(snapshot, b"truncated").unwrap();
    assert!(journal::Journal::open(path).is_err());
}

const BLOCK_BENCH: &str = include_str!("../../../examples/block-bench/locker.toml");
#[test]
fn block_policy_and_large_volume_limit_are_checked() {
    let d = deployment(BLOCK_BENCH);
    assert_eq!(d.cluster.storage["scratch"], 131072);
    for invalid in [
        BLOCK_BENCH.replace("131072", "2097153"),
        BLOCK_BENCH.replace("keep = 3", "keep = 0"),
        BLOCK_BENCH.replace(".locker-backups", "../escape"),
        BLOCK_BENCH.replace("protection.scratch", "protection.other"),
    ] {
        assert!(Project::parse_document("relay", &invalid).is_err());
    }
}

#[test]
fn committed_manifests_never_embed_file_payloads() {
    use locker_core::storage::{Edit, Mutation, PAGE, Tree};
    let tmp = tempfile::tempdir().unwrap();
    let db = blocks::Depot::open(tmp.path()).unwrap();
    let mut tree = Tree::default();
    tree.apply(
        Mutation {
            version: 0,
            time: 1,
            edit: Edit::Create {
                parent: 1,
                name: "file".into(),
                dir: false,
                mode: 0o644,
            },
        },
        PAGE * 2,
    )
    .unwrap();
    let payload = vec![42; PAGE * 2];
    tree.apply(
        Mutation {
            version: 1,
            time: 2,
            edit: Edit::Write {
                ino: 2,
                offset: 0,
                data: payload,
            },
        },
        PAGE * 2,
    )
    .unwrap();
    let mut disks = BTreeMap::from([("old".into(), tree)]);
    db.legacy(&mut disks).unwrap();
    let tree = disks.get_mut("old").unwrap();
    assert!(tree.files[&2].data.is_empty());
    assert_eq!(tree.hashes().count(), 2);
    assert_eq!(fs::read_dir(tmp.path().join("blocks")).unwrap().count(), 1);
    assert!(serde_json::to_vec(&tree).unwrap().len() < 1024);
    tree.apply(
        Mutation {
            version: 2,
            time: 3,
            edit: Edit::Set {
                ino: 2,
                size: Some(40),
                mode: None,
            },
        },
        PAGE * 2,
    )
    .unwrap();
    tree.apply(
        Mutation {
            version: 3,
            time: 4,
            edit: Edit::Set {
                ino: 2,
                size: Some(8192),
                mode: None,
            },
        },
        PAGE * 2,
    )
    .unwrap();
    assert_eq!(tree.files[&2].blocks.len(), 1);
    assert_eq!(tree.files[&2].blocks[&0].1, 40);
    tree.validate(8192).unwrap();
    let id = tree.hashes().next().unwrap().clone();
    fs::write(tmp.path().join("blocks").join(&id), b"corrupt").unwrap();
    assert!(db.read(&id).is_err());
    assert!(db.read("../not-a-page").is_err());
}

#[test]
fn snapshots_pin_original_pages_and_fence_live_restore() {
    use locker_core::storage::{Edit, Mutation, Tree};
    let tmp = tempfile::tempdir().unwrap();
    let mut s = state::Data {
        depot: Some(blocks::Depot::open(tmp.path()).unwrap()),
        ..Default::default()
    };
    let id = digest(&[43]);
    s.depot
        .as_ref()
        .unwrap()
        .save(&BTreeMap::from([(id.clone(), vec![43])]))
        .unwrap();
    let mut tree = Tree::default();
    tree.apply(
        Mutation {
            version: 0,
            time: 0,
            edit: Edit::Create {
                parent: 1,
                name: "x".into(),
                dir: false,
                mode: 0o600,
            },
        },
        100,
    )
    .unwrap();
    tree.apply(
        Mutation {
            version: 1,
            time: 0,
            edit: Edit::Patch {
                ino: 2,
                end: 1,
                first: 0,
                pages: vec![(id, 1)],
            },
        },
        100,
    )
    .unwrap();
    s.disks.insert("ledger".into(), tree.clone());
    let action = |restore| archive::Action {
        name: "ledger".into(),
        keep: 2,
        epoch: 0,
        gc: 0,
        restore,
    };
    archive::commit(&mut s, action(None), "A".into());
    s.disks
        .get_mut("ledger")
        .unwrap()
        .apply(
            Mutation {
                version: 2,
                time: 0,
                edit: Edit::Remove { ino: 2 },
            },
            100,
        )
        .unwrap();
    assert_eq!(s.snapshots["ledger"][0].size(), 1);
    let restore = action(Some(Box::new(tree)));
    s.world.apply(begin(KEEPSAKE, "up")).unwrap();
    s.world.apply(Change::Promote).unwrap();
    assert!(archive::validate(&s, &restore, 0).is_err());
    s.world.apply(Change::Down("down".into())).unwrap();
    archive::validate(&s, &restore, 0).unwrap();
    archive::commit(&mut s, restore, "B".into());
    assert_eq!(s.disks["ledger"].version, 4);
    assert_eq!(s.disks["ledger"].size(), 1);
    archive::commit(&mut s, action(None), "C".into());
    assert_eq!(
        s.snapshots["ledger"]
            .iter()
            .map(|t| t.version)
            .collect::<Vec<_>>(),
        [3, 4]
    );
}
mod packed;
mod phone;
mod physical;
mod traffic_policy;
#[test]
fn block_encoding_and_gc_protect_live_and_concurrent_pages() {
    use locker_core::storage::LARGE_PAGE;
    use std::sync::atomic::Ordering;
    let tmp = tempfile::tempdir().unwrap();
    let db = blocks::Depot::open(tmp.path()).unwrap();
    let batch: blocks::Batch = [1, 2, 3]
        .into_iter()
        .map(|v| {
            let data = vec![v; LARGE_PAGE];
            (digest(&data), data)
        })
        .collect();
    let ids: Vec<_> = batch.keys().cloned().collect();
    let plain = blocks::pack(&batch, false).unwrap();
    let encoded = blocks::pack(&batch, true).unwrap();
    assert!(encoded.len() < plain.len() / 10);
    assert_eq!(blocks::unpack(&encoded).unwrap(), batch);
    assert_eq!(blocks::unpack(&plain).unwrap(), batch);
    assert!(blocks::unpack(&encoded[..encoded.len() - 1]).is_err());
    db.store(&batch, Some(0)).unwrap();
    assert!(db.encoded.load(Ordering::Relaxed) < 10000);
    db.start(2);
    // A page referenced in a snapshot, another being reused and one orphan.
    let active = blocks::select(&db, &ids[1..2]).unwrap();
    db.store(&active, Some(2)).unwrap();
    assert!(db.store(&batch, Some(0)).is_err());
    assert!(db.store(&batch, Some(3)).is_err());
    db.sweep(2, BTreeSet::from([ids[0].clone()])).unwrap();
    assert_eq!(db.read(&ids[0]).unwrap(), batch[&ids[0]]);
    assert_eq!(db.read(&ids[1]).unwrap(), batch[&ids[1]]);
    assert!(!db.known(&ids[2]));
    assert!(db.read(&ids[2]).is_err());
    assert_eq!(db.removed.load(Ordering::Relaxed), 1);
    db.start(3);
    db.start(4);
    db.sweep(3, BTreeSet::new()).unwrap();
    assert!(db.read(&ids[0]).is_ok());
    let data = b"LK65Zraw".to_vec();
    let id = digest(&data);
    db.save(&BTreeMap::from([(id.clone(), data.clone())]))
        .unwrap();
    assert_eq!(db.read(&id).unwrap(), data);
    let path = tmp.path().join("blocks").join(&ids[0]);
    let mut damaged = fs::read(&path).unwrap();
    damaged[7] ^= 0x80;
    fs::write(path, damaged).unwrap();
    assert!(db.read(&ids[0]).is_err());
}
#[test]
fn storage_policy_is_bounded_and_large_extents_stay_sparse() {
    use locker_core::storage::{Edit, LARGE_PAGE, Mutation, Tree};
    let config = include_str!("../../../examples/storage-lab/locker.toml");
    let d = deployment(config);
    assert_eq!(d.cluster.storage_policy.replicas, Some(2));
    assert_eq!(d.cluster.protection["scratch"].every_seconds, Some(1800));
    for bad in ["replicas = 1", "replicas = 4", "replicas = 0"] {
        assert!(Project::parse_document("relay", &config.replace("replicas = 2", bad)).is_err());
    }
    for (key, bad) in [
        ("every_seconds = 1800", "every_seconds = 0"),
        ("gc_seconds = 300", "gc_seconds = 1"),
        ("batch_kib = 1024", "batch_kib = 0"),
        ("batch_kib = 1024", "batch_kib = 384"),
        ("batch_kib = 1024", "batch_kib = 2048"),
        ("2097152", "2097153"),
    ] {
        assert!(Project::parse_document("relay", &config.replace(key, bad)).is_err());
    }
    let limit = 2_usize << 30;
    let mut t = Tree {
        page_bytes: LARGE_PAGE,
        ..Tree::default()
    };
    let mut apply = |version, edit| {
        t.apply(
            Mutation {
                version,
                time: 1,
                edit,
            },
            limit,
        )
    };
    apply(
        0,
        Edit::Create {
            parent: 1,
            name: "final".into(),
            dir: false,
            mode: 0o600,
        },
    )
    .unwrap();
    apply(
        1,
        Edit::Patch {
            ino: 2,
            first: 32767,
            end: limit as u64,
            pages: vec![(digest(&vec![1; LARGE_PAGE]), LARGE_PAGE as u32)],
        },
    )
    .unwrap();
    assert!(
        apply(
            2,
            Edit::Set {
                ino: 2,
                size: Some(limit as u64 + 1),
                mode: None
            }
        )
        .is_err()
    );
    assert_eq!(t.size(), limit);
    assert_eq!(t.hashes().count(), 1);
    t.validate(limit).unwrap();
    let mut bad = t.clone();
    bad.page_bytes = 0;
    assert!(bad.validate(limit).is_err());
}

const LOCAL: &str = include_str!("../../../examples/locality/locker.toml");

#[test]
fn storage_placement_prefers_ready_local_owners_and_checks_space() {
    let d = deployment(LOCAL);
    let mut live: BTreeMap<_, _> = d
        .cluster
        .nodes
        .keys()
        .map(|n| {
            (
                n.clone(),
                Budget {
                    cpu: 1000,
                    ram: 512,
                    free: 256,
                    disk_mib: Some(1024),
                    ..Default::default()
                },
            )
        })
        .collect();
    let owners = |m: &BTreeMap<String, Budget>| locality::candidates(&d.cluster, Some(m));
    let place = |m: &BTreeMap<String, Budget>, keep: &Placement| {
        schedule::balanced(&d.bundle.project, &d.cluster, Some(m), keep)
    };
    assert_eq!(owners(&live), ["birch", "cedar"]);
    let first = place(&live, &Placement::new()).unwrap();
    assert_eq!(first.values().next().unwrap(), "birch");
    live.get_mut("cedar").unwrap().resident = true;
    assert_eq!(
        place(&live, &Placement::new())
            .unwrap()
            .values()
            .next()
            .unwrap(),
        "cedar"
    );
    assert_eq!(place(&live, &first).unwrap(), first);
    let mut recovered = first.clone();
    *recovered.values_mut().next().unwrap() = "atlas".into();
    assert_eq!(
        schedule::maintain(&d.bundle.project, &d.cluster, &live, &recovered).unwrap(),
        recovered
    );
    live.get_mut("birch").unwrap().disk_mib = Some(10);
    assert_eq!(owners(&live), ["cedar", "atlas"]);
    assert_eq!(
        place(&live, &first).unwrap().values().next().unwrap(),
        "cedar"
    );
    live.get_mut("atlas").unwrap().disk_mib = None;
    assert!(place(&live, &first).is_err());
}

#[test]
fn storage_preferences_preserve_labels_and_can_be_disabled() {
    let plan = |text: &str| {
        let d = deployment(text);
        schedule::place(&d.bundle.project, &d.cluster, None, &Placement::new())
            .unwrap()
            .into_values()
            .next()
            .unwrap()
    };
    assert_eq!(plan(LOCAL), "birch");
    assert_eq!(
        plan(&LOCAL.replace("prefer_local = true", "prefer_local = false")),
        "atlas"
    );
    assert_eq!(
        plan(&format!(
            "{LOCAL}\n[cluster.capacity.atlas]\nlabels=[\"special\"]\n[cluster.requests.writer]\nlabels=[\"special\"]"
        )),
        "atlas"
    );
    for bad in [
        LOCAL.replace("storage_nodes.atlas", "storage_nodes.unknown"),
        LOCAL.replace("checkpoint_entries = 512", "checkpoint_entries = 63"),
        LOCAL.replace("checkpoint_entries = 512", "checkpoint_entries = 2049"),
        LOCAL.replace("replicas = 2", ""),
        LOCAL.replace("east", "../bad"),
    ] {
        assert!(Project::parse_document("relay", &bad).is_err());
    }
}

#[test]
fn storage_maintenance_rejects_invalid_thresholds_and_resists_oscillation() {
    let config = include_str!("../../../examples/infirmary/locker.toml");
    let d = deployment(config);
    for (key, bad) in [
        ("scrub_seconds = 60", "scrub_seconds = 0"),
        ("scrub_batch = 32", "repair_mib_per_sec = 4097"),
        ("scrub_batch = 32", "write_hedge_ms = 1001"),
        ("scrub_batch = 32", "adaptive_scrub = 42"),
        ("scrub_batch = 32", "write_target_us = 99"),
        ("scrub_batch = 32", "failover_ms = 299"),
        ("scrub_batch = 32", "warm_standbys = 3"),
        ("scrub_batch = 32", "warm_standbys = -1"),
        ("scrub_batch = 32", "failover_ms = 3001"),
        ("scrub_batch = 32", "write_retry_ms = 5999"),
        ("scrub_batch = 32", "write_retry_ms = 10001"),
        ("scrub_batch = 32", "recovery_min_mib_per_sec = 33"),
        (
            "scrub_batch = 32",
            "adaptive_recovery = false\nrecovery_min_mib_per_sec = 1",
        ),
        ("scrub_batch = 32", "scrub_batch = 129"),
        ("pressure_gc_seconds = 10", "pressure_gc_seconds = 1"),
        ("resume_free_mib = 384", "resume_free_mib = 256"),
        ("min_free_mib = 256", "min_free_mib = 0"),
        ("capacity_mib = 1024", "capacity_mib = 0"),
    ] {
        assert!(
            Project::parse_document("relay", &config.replace(key, bad)).is_err(),
            "{key}"
        );
    }
    let mut s = state::Data::default();
    s.world.policy = d.cluster.storage_policy;
    s.record_health("birch", state::Health::default());
    assert_eq!(s.maintenance.pressure_events, 0);
    assert!(!locality::allowed(&s, "birch"));
    for (free, used, pressure) in [
        (Some(256), 100, false),
        (Some(255), 100, true),
        (Some(384), 0, true),
        (Some(484), 0, false),
        (None, 0, true),
    ] {
        s.maintenance.stored_bytes = used << 20;
        let budget = Budget {
            disk_mib: free,
            ..Default::default()
        };
        s.record_health(
            "birch",
            state::Health {
                budget,
                ..Default::default()
            },
        );
        assert_eq!(s.health("birch").unwrap().budget.pressure, pressure);
    }
    assert_eq!(s.maintenance.pressure_events, 2);
}

#[test]
fn evacuation_needs_fresh_proof_from_every_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("keys");
    let d = deployment(LOCAL);
    identity::create(&dir, "relay", &d.cluster).unwrap();
    let t = Transport::load(&dir.join("operator.locker-id"), true).unwrap();
    let r = t.directory();
    let mut s = state::Data {
        last_storage: 10,
        ..Default::default()
    };
    s.world.policy = d.cluster.storage_policy;
    s.world.scrub_request = 11;
    for n in ["birch", "cedar"] {
        let h = state::Health {
            synced: 11,
            budget: Budget {
                disk_mib: Some(512),
                ..Default::default()
            },
            storage: maintenance::Sample {
                scrubbed_through: 10,
                ..Default::default()
            },
            ..Default::default()
        };
        s.stats.insert(n.into(), (Instant::now(), h));
    }
    let prune = |s: &state::Data| maintenance::prune(s, &r, "atlas", &["atlas".into()]);
    assert!(prune(&s).is_empty());
    for n in ["birch", "cedar"] {
        s.stats.get_mut(n).unwrap().1.storage.scrubbed_through = 11;
    }
    assert_eq!(prune(&s), ["atlas"]);
    s.stats.get_mut("cedar").unwrap().1.synced = 0;
    assert!(prune(&s).is_empty());
    assert!(maintenance::prune(&s, &r, "atlas", &["atlas".into(), "cedar".into()]).is_empty());
}

#[test]
fn missing_pack_revokes_trust_and_repair_survives_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let db = blocks::Depot::node(tmp.path()).unwrap();
    let page = vec![42; 4096];
    let id = digest(&page);
    let bytes = BTreeMap::from([(id.clone(), page.clone())]);
    db.save(&bytes).unwrap();
    assert!(db.known(&id));
    fs::remove_file(tmp.path().join("blocks/pack-0000000000000001.lpk")).unwrap();
    db.check_files().unwrap();
    assert!(db.damaged(&id) && !db.known(&id));
    db.save(&bytes).unwrap();
    assert_eq!(db.read(&id).unwrap(), page);
    drop(db);
    assert_eq!(
        blocks::Depot::node(tmp.path()).unwrap().read(&id).unwrap(),
        page
    );
}

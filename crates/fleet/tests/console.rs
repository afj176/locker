//! The read-only console against a stand-in cluster with real identities,
//! pins and TLS. The `locker` crate's own tests run the same client code
//! against real nodes.
use locker_fleet::{
    Transport,
    console::{Reports, info, read},
    digest,
    testing::Cluster,
};
use serde_json::{Value, json};

const NAMES: [&str; 3] = ["atlas", "birch", "cedar"];

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(test)
}

fn view(leader: &str, term: u64) -> Value {
    json!({"version":1,"project":"relay","leader":leader,"term":term,
        "nodes":[{"name":"atlas","online":true}],"services":[],"tasks":[]})
}

/// Every node follows `leader`, which answers with the dashboard.
fn led_by(cluster: &Cluster, leader: &'static str) {
    let roster = cluster.roster();
    cluster.answer(move |node, _| {
        Some(if node == leader {
            Cluster::dashboard(&roster, view(leader, 4))
        } else {
            Cluster::redirect(leader)
        })
    });
}

#[test]
fn finds_the_leader_and_remembers_it() {
    run(async {
        let cluster = Cluster::start("relay", &NAMES).await.unwrap();
        led_by(&cluster, "cedar");
        let operator = Transport::from_bytes(&cluster.operator(), None, None).unwrap();
        let mut leader = None;
        let data = read(&operator, Reports::default(), &mut leader)
            .await
            .unwrap();
        assert_eq!(data["leader"], "cedar");
        assert_eq!(data["nodes"][0]["name"], "atlas");
        assert_eq!(leader.as_deref(), Some("cedar"));
        // One sweep over the voters in name order, then straight to the leader.
        assert_eq!(cluster.asked(), ["atlas", "birch", "cedar"]);
        read(&operator, Reports::default(), &mut leader)
            .await
            .unwrap();
        assert_eq!(cluster.asked(), ["atlas", "birch", "cedar", "cedar"]);
        // The requests are spelled as the nodes expect them.
        assert!(
            cluster
                .seen
                .lock()
                .unwrap()
                .iter()
                .all(|(_, r)| *r == json!("Dashboard"))
        );
    });
}

#[test]
fn reads_past_a_node_that_is_down() {
    run(async {
        let mut cluster = Cluster::start("relay", &NAMES).await.unwrap();
        led_by(&cluster, "birch");
        cluster.stop("atlas");
        let operator = Transport::from_bytes(&cluster.operator(), None, None).unwrap();
        let data = read(&operator, Reports::default(), &mut None)
            .await
            .unwrap();
        assert_eq!(data["leader"], "birch");
        assert_eq!(cluster.asked(), ["birch"]);
    });
}

#[test]
fn adds_reports_and_notices_a_leader_change() {
    run(async {
        let cluster = Cluster::start("relay", &NAMES).await.unwrap();
        let roster = cluster.roster();
        let stale = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let moved = stale.clone();
        cluster.answer(move |_, request| {
        Some(if request.get("Storage").is_some() {
            let term = if moved.load(std::sync::atomic::Ordering::SeqCst) {
                5
            } else {
                4
            };
            json!({"Text":json!({"leader":"atlas","term":term,"volumes":{"notes":{"writer":"atlas"}}}).to_string()})
        } else {
            Cluster::dashboard(&roster, view("atlas", 4))
        })
    });
        let operator = Transport::from_bytes(&cluster.operator(), None, None).unwrap();
        let storage = Reports {
            storage: true,
            traffic: false,
        };
        let data = read(&operator, storage, &mut None).await.unwrap();
        assert_eq!(data["storage"]["volumes"]["notes"]["writer"], "atlas");
        let traffic = Reports {
            storage: false,
            traffic: true,
        };
        read(&operator, traffic, &mut None).await.unwrap();
        let requests: Vec<Value> = cluster
            .seen
            .lock()
            .unwrap()
            .iter()
            .map(|(_, r)| r.clone())
            .collect();
        assert_eq!(
            requests,
            [
                json!("Dashboard"),
                json!({"Storage":{"json":true}}),
                json!("TrafficDashboard")
            ]
        );
        // A storage report from a later term describes a different leader's view.
        stale.store(true, std::sync::atomic::Ordering::SeqCst);
        let error = read(&operator, storage, &mut None).await.unwrap_err();
        assert!(format!("{error:#}").contains("Leader changed during storage check"));
    });
}

#[test]
fn refuses_a_node_with_another_identity() {
    run(async {
        let cluster = Cluster::start("relay", &NAMES).await.unwrap();
        led_by(&cluster, "atlas");
        // The same cluster, but atlas and birch answer at each other's address.
        let mut swapped: Value = serde_json::from_slice(&cluster.operator()).unwrap();
        let (atlas, birch) = (
            swapped["peers"]["atlas"].clone(),
            swapped["peers"]["birch"].clone(),
        );
        swapped["peers"]["atlas"] = birch;
        swapped["peers"]["birch"] = atlas;
        let operator =
            Transport::from_bytes(&serde_json::to_vec(&swapped).unwrap(), None, None).unwrap();
        let error = operator.connect("atlas").await.err().unwrap();
        assert!(format!("{error:#}").contains("wrong peer identity"));
        assert!(operator.connect("cedar").await.is_ok());

        // Another cluster's operator is a stranger, even at the right addresses.
        let other = Cluster::start("relay", &NAMES).await.unwrap();
        let mut stranger: Value = serde_json::from_slice(&other.operator()).unwrap();
        stranger["peers"] = serde_json::to_value(&cluster.peers).unwrap();
        let stranger =
            Transport::from_bytes(&serde_json::to_vec(&stranger).unwrap(), None, None).unwrap();
        assert!(stranger.connect("atlas").await.is_err());
        // Nobody was asked anything on a connection that failed its check.
        assert!(cluster.asked().is_empty());
    });
}

#[test]
fn follows_new_membership_and_remembers_it() {
    run(async {
        let cluster = Cluster::start("relay", &NAMES).await.unwrap();
        let mut next = cluster.roster();
        next.epoch = 3;
        next.members.get_mut("cedar").unwrap().voter = false;
        let reply = next.clone();
        cluster.answer(move |_, _| Some(Cluster::dashboard(&reply, view("atlas", 4))));
        let folder = tempfile::tempdir().unwrap();
        let bytes = cluster.operator();
        let operator = Transport::from_bytes(&bytes, Some(folder.path()), None).unwrap();
        assert_eq!(operator.directory().epoch, 0);
        read(&operator, Reports::default(), &mut None)
            .await
            .unwrap();
        assert_eq!(*operator.directory(), next);
        // The next start begins from what the cluster last said.
        let again = Transport::from_bytes(&bytes, Some(folder.path()), None).unwrap();
        assert_eq!(*again.directory(), next);
        assert_eq!(again.directory().voters().count(), 2);
        // Without a folder nothing is written and the identity's own list is used.
        let fresh = Transport::from_bytes(&bytes, None, None).unwrap();
        assert_eq!(fresh.directory().epoch, 0);
        // An older membership never replaces a newer one.
        let mut old = next.clone();
        old.epoch = 2;
        old.members.remove("birch");
        again.install(old).unwrap();
        assert_eq!(*again.directory(), next);
    });
}

#[test]
fn reports_refusals_and_unknown_replies_plainly() {
    run(async {
        let cluster = Cluster::start("relay", &NAMES).await.unwrap();
        let operator = Transport::from_bytes(&cluster.operator(), None, None).unwrap();
        let roster = cluster.roster();

        cluster.answer(|_, _| Some(json!({"Error":"Project stopped"})));
        let error = read(&operator, Reports::default(), &mut None)
            .await
            .unwrap_err();
        assert_eq!(format!("{error:#}"), "Project stopped");
        // A refusal is final: the other voters are not asked the same question.
        assert_eq!(cluster.asked(), ["atlas"]);

        // A reply this version does not know is not mistaken for a view.
        cluster.answer(|_, _| Some(json!({"Rebalanced":{"moved":2}})));
        let error = read(&operator, Reports::default(), &mut None)
            .await
            .unwrap_err();
        assert_eq!(format!("{error:#}"), "Unexpected dashboard reply");

        let other = roster.clone();
        cluster.answer(move |_, _| {
            let mut data = view("atlas", 4);
            data["project"] = "someone-else".into();
            Some(Cluster::dashboard(&other, data))
        });
        let error = read(&operator, Reports::default(), &mut None)
            .await
            .unwrap_err();
        assert_eq!(format!("{error:#}"), "Wrong fleet or console version");
    });
}

#[test]
fn opens_only_a_whole_operator_identity() {
    run(async {
        let cluster = Cluster::start("relay", &NAMES).await.unwrap();
        let bytes = cluster.operator();
        let operator = Transport::from_bytes(&bytes, None, None).unwrap();
        let about = info(&operator);
        assert_eq!(about["project"], "relay");
        assert_eq!(about["pin"], operator.operator_pin());
        assert_eq!(about["pin"].as_str().unwrap().len(), 43);
        assert_eq!(about["peers"].as_object().unwrap().len(), 3);
        assert_eq!(about["serials"]["cedar"], 3);
        let whole: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            about["pin"],
            digest(&serde_json::from_value::<Vec<u8>>(whole["cert"].clone()).unwrap())
        );

        assert!(Transport::from_bytes(b"not an identity", None, None).is_err());
        // A node's ticket is not an operator identity.
        let ticket = std::fs::read(cluster.keys.path().join("keys/atlas.locker-ticket")).unwrap();
        let error = Transport::from_bytes(&ticket, None, None).err().unwrap();
        assert_eq!(format!("{error:#}"), "incorrect enrollment role");
        // Nor is one whose certificate, names or extra fields were edited.
        for edit in [
            |v: &mut Value| v["cert"][40] = json!(v["cert"][40].as_u64().unwrap() ^ 1),
            |v: &mut Value| v["pins"]["birch"] = v["pins"]["atlas"].clone(),
            |v: &mut Value| v["peers"]["operator"] = v["peers"]["atlas"].clone(),
            |v: &mut Value| v["note"] = "extra".into(),
        ] {
            let mut changed = whole.clone();
            edit(&mut changed);
            assert!(
                Transport::from_bytes(&serde_json::to_vec(&changed).unwrap(), None, None).is_err()
            );
        }
    });
}

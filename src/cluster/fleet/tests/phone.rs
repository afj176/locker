//! The read-only console the phone apps use, against the real node code.
//! `locker-fleet` has its own tests with a stand-in cluster. These make sure
//! the two sides still mean the same thing.
use super::*;
use locker_fleet::console::{self as shared, Reports};
use serde_json::{Value, json};

fn spelled<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap()
}

#[test]
fn shared_console_spells_requests_and_replies_like_the_nodes() {
    assert_eq!(
        spelled(&shared::Request::Dashboard),
        spelled(&Request::Dashboard)
    );
    assert_eq!(
        spelled(&shared::Request::TrafficDashboard),
        spelled(&Request::TrafficDashboard)
    );
    assert_eq!(
        spelled(&shared::Request::Storage { json: true }),
        spelled(&Request::Storage { json: true })
    );

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("keys");
    identity::create(&dir, "relay", &deployment(RELAY).cluster).unwrap();
    let roster = (*Transport::load(&dir.join("operator.locker-id"), true)
        .unwrap()
        .directory())
    .clone();
    let read = |reply: &Reply| -> shared::Reply {
        serde_json::from_slice(&serde_json::to_vec(reply).unwrap()).unwrap()
    };
    let sent = Reply::Dashboard {
        roster: roster.clone(),
        data: json!({"version":1}),
    };
    assert!(matches!(
        read(&sent),
        shared::Reply::Dashboard { roster: r, data } if r == roster && data["version"] == 1
    ));
    assert!(matches!(
        read(&Reply::Redirect(Some("birch".into()))),
        shared::Reply::Redirect(Some(n)) if n == "birch"
    ));
    assert!(matches!(
        read(&Reply::Redirect(None)),
        shared::Reply::Redirect(None)
    ));
    assert!(matches!(
        read(&Reply::Error("no live majority".into())),
        shared::Reply::Error(e) if e == "no live majority"
    ));
    assert!(matches!(
        read(&Reply::Text("{}".into())),
        shared::Reply::Text(t) if t == "{}"
    ));
    // Replies a reader never asks for are recognised as such, not as failures
    // to parse.
    for other in [Reply::Accepted, Reply::Granted(true)] {
        assert!(matches!(read(&other), shared::Reply::Other));
    }
}

// Three real voters with a deployed project, read the way a phone reads them:
// the operator identity as bytes, a private folder and the shared console.
#[test]
fn shared_console_reads_real_nodes() {
    runtime().unwrap().block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let keys = tmp.path().join("keys");
        let mut d = deployment(RELAY);
        let mut listeners = BTreeMap::new();
        for (n, addr) in &mut d.cluster.peers {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            *addr = listener.local_addr().unwrap();
            listeners.insert(n.clone(), listener);
        }
        identity::create(&keys, "relay", &d.cluster).unwrap();
        let file = keys.join("operator.locker-id");
        let mut members = BTreeMap::new();
        for (n, listener) in listeners {
            let ticket = format!("{n}.locker-ticket");
            members.insert(n.clone(), simulated_node(tmp.path(), &n, &ticket, listener));
        }
        eventually(|| {
            members
                .values()
                .all(|m| m.state.read().unwrap().leader.is_some())
        })
        .await;
        let desktop = Transport::load(&file, true).unwrap();
        resize(&desktop, d, "phone").await;
        eventually(|| {
            members.values().all(|m| {
                let s = m.state.read().unwrap();
                s.world.active.is_some() && s.world.next.is_none()
            })
        })
        .await;

        let folder = tmp.path().join("phone");
        fs::create_dir(&folder).unwrap();
        let phone =
            locker_fleet::Transport::from_bytes(&fs::read(&file).unwrap(), Some(&folder), None)
                .unwrap();
        let mut leader = None;
        let view = shared::read(&phone, Reports::default(), &mut leader)
            .await
            .unwrap();
        assert_eq!(view["project"], "relay");
        assert_eq!(view["phase"], "active");
        assert_eq!(view["deployment"], "phone");
        assert_eq!(view["voters"], 3);
        assert_eq!(view["leader"], leader.clone().unwrap());
        let nodes = view["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 3);
        assert!(nodes.iter().all(|n| n["online"] == true));
        let services = view["services"].as_array().unwrap();
        assert!(!services.is_empty());
        assert!(services.iter().all(|s| s["ready"] == s["replicas"]));
        assert!(!view["tasks"].as_array().unwrap().is_empty());

        // It is the view the command line reads with the full request set.
        let Reply::Dashboard { data, .. } = contact(&desktop, &Request::Dashboard, &mut None)
            .await
            .unwrap()
        else {
            panic!("expected a dashboard")
        };
        for stable in ["project", "leader", "epoch", "deployment", "phase"] {
            assert_eq!(view[stable], data[stable], "{stable}");
        }
        for stable in ["services", "tasks"] {
            assert_eq!(view[stable], data[stable], "{stable}");
        }

        let storage = Reports {
            storage: true,
            traffic: false,
        };
        let view = shared::read(&phone, storage, &mut leader).await.unwrap();
        assert!(view["storage"].is_object(), "{}", view["storage"]);
        let traffic = Reports {
            storage: false,
            traffic: true,
        };
        let view = shared::read(&phone, traffic, &mut leader).await.unwrap();
        assert!(view["traffic"].is_object(), "{}", view["traffic"]);

        // A phone holds the same operator identity, so the nodes know it by
        // the same pin, and it keeps its own copy of the membership.
        assert_eq!(phone.operator_pin(), desktop.operator_pin());
        assert_eq!(*phone.directory(), *desktop.directory());
    });
}

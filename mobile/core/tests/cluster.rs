//! The cluster view against an in-process stand-in cluster: three nodes with
//! real identities, pins and TLS, built by the same code that enrolls a real
//! cluster. `locker`'s own tests read real nodes with the same client.
use locker_fleet::testing::Cluster as Nodes;
use locker_remote_core::cluster::{Cluster, Report};
use serde_json::{Value, json};

const NAMES: [&str; 3] = ["atlas", "birch", "cedar"];

/// A leader's view shaped like a real one, with the parts only an operator
/// who acts needs: a rollback token and a key per task.
fn view() -> Value {
    json!({"version":1,"project":"relay","leader":"birch","term":7,"epoch":0,
        "revision":12,"commit":40,"deployment":"spring","phase":"rolling","pending":true,
        "promoted":1,"cancel":"Zm9yLXRoZS1vcGVyYXRvci1vbmx5","error":null,"problem":null,
        "nodes":[
            {"name":"atlas","serial":1,"address":"10.0.0.11:7441","online":true,"role":"voter","leader":false,"pressure":false,"integrity_alert":false},
            {"name":"birch","serial":2,"address":"10.0.0.12:7442","online":true,"role":"voter","leader":true,"pressure":false,"integrity_alert":false},
            {"name":"cedar","serial":3,"address":"10.0.0.13:7443","online":false,"role":"voter","leader":false,"pressure":false,"integrity_alert":false}],
        "voters":3,"live_voters":2,
        "services":[{"name":"web","image":"relay/web","replicas":2,"ready":1,"global":false,"ports":[8080],"stateful":false,"probed":true,"autoscale":null}],
        "tasks":[
            {"service":"web","number":1,"node":"atlas","key":"task-secret-one","ready":true,"step":"promoted"},
            {"service":"web","number":2,"node":"birch","key":"task-secret-two","ready":false,"step":"checking"}],
        "volumes":1})
}

/// Every node follows birch, which answers each kind of read.
fn serve(nodes: &Nodes) {
    let roster = nodes.roster();
    nodes.answer(move |node, request| {
        if node != "birch" {
            return Some(Nodes::redirect("birch"));
        }
        if request.get("Storage").is_some() {
            let report =
                json!({"leader":"birch","term":7,"volumes":{"notes":{"writer":"atlas","kib":64}}});
            return Some(json!({"Text":report.to_string()}));
        }
        let mut data = view();
        if request == "TrafficDashboard" {
            data["traffic"] =
                json!({"services":{"web":{"load":3}},"fingerprint":"routing-change-token"});
        }
        Some(Nodes::dashboard(&roster, data))
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn shows_a_cluster_the_way_desktop_does() {
    let nodes = Nodes::start("relay", &NAMES).await.unwrap();
    serve(&nodes);
    let folder = tempfile::tempdir().unwrap();
    let mut cluster = Cluster::open(&nodes.operator(), None, folder.path()).unwrap();

    let seen = cluster.view(Report::Overview).await.unwrap();
    assert_eq!(seen["project"], "relay");
    assert_eq!(seen["leader"], "birch");
    assert_eq!(seen["phase"], "rolling");
    let nodes_seen = seen["nodes"].as_array().unwrap();
    assert_eq!(nodes_seen.len(), 3);
    assert_eq!(nodes_seen[2]["online"], false);
    assert_eq!(
        (&seen["voters"], &seen["live_voters"]),
        (&json!(3), &json!(2))
    );
    assert_eq!(seen["services"][0]["name"], "web");
    assert_eq!(
        (
            &seen["services"][0]["ready"],
            &seen["services"][0]["replicas"]
        ),
        (&json!(1), &json!(2))
    );
    assert_eq!(seen["tasks"][1]["step"], "checking");
    // What an operator needs in order to act does not reach the app.
    assert_eq!(seen["cancel"], true);
    assert!(
        seen["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["key"].is_null())
    );
    let text = seen.to_string();
    assert!(!text.contains("task-secret") && !text.contains("Zm9yLXRoZS1vcGVyYXRvci1vbmx5"));

    let stored = cluster.view(Report::Storage).await.unwrap();
    assert_eq!(stored["storage"]["volumes"]["notes"]["writer"], "atlas");
    let routed = cluster.view(Report::Traffic).await.unwrap();
    assert_eq!(routed["traffic"]["services"]["web"]["load"], 3);
    assert!(routed["traffic"]["fingerprint"].is_null());
    assert!(!routed.to_string().contains("routing-change-token"));

    // The first read finds the leader. Later reads go straight to it.
    assert_eq!(nodes.asked(), ["atlas", "birch", "birch", "birch", "birch"]);
    // Nothing but reads was sent.
    let requests: Vec<Value> = nodes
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
            json!("Dashboard"),
            json!("Dashboard"),
            json!({"Storage":{"json":true}}),
            json!("TrafficDashboard")
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn opens_only_the_identity_that_was_saved() {
    let nodes = Nodes::start("relay", &NAMES).await.unwrap();
    let folder = tempfile::tempdir().unwrap();
    let identity = nodes.operator();
    let about = Cluster::open(&identity, None, folder.path())
        .unwrap()
        .about();
    assert_eq!(about["project"], "relay");
    assert_eq!(about["kind"], "fleet");
    let pin = about["pin"].as_str().unwrap().to_owned();
    assert_eq!(pin.len(), 43);
    assert_eq!(about["fingerprint"], pin[..10]);
    assert_eq!(about["peers"].as_object().unwrap().len(), 3);
    // The private key and certificates are not part of what the app is told.
    assert!(!about.to_string().contains("\"key\""));

    assert!(Cluster::open(&identity, Some(&pin), folder.path()).is_ok());
    // Another cluster's operator file under the same saved entry is refused.
    let other = Nodes::start("relay", &NAMES).await.unwrap();
    let error = Cluster::open(&other.operator(), Some(&pin), folder.path())
        .err()
        .unwrap();
    assert!(format!("{error:#}").contains("not the operator identity saved"));
    assert!(Cluster::open(b"{}", None, folder.path()).is_err());
    // A node's ticket cannot stand in for the operator.
    let ticket = std::fs::read(nodes.keys.path().join("keys/atlas.locker-ticket")).unwrap();
    assert!(Cluster::open(&ticket, None, folder.path()).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn remembers_nodes_that_joined_since_the_file_was_made() {
    let nodes = Nodes::start("relay", &NAMES).await.unwrap();
    let mut next = nodes.roster();
    next.epoch = 2;
    next.members.get_mut("cedar").unwrap().voter = false;
    nodes.answer(move |_, _| Some(Nodes::dashboard(&next, view())));
    let folder = tempfile::tempdir().unwrap();
    let identity = nodes.operator();
    let mut cluster = Cluster::open(&identity, None, folder.path()).unwrap();
    assert_eq!(cluster.about()["serials"].as_object().unwrap().len(), 3);
    cluster.view(Report::Overview).await.unwrap();
    // One small file of public membership, and nothing of the identity.
    let files: Vec<_> = std::fs::read_dir(folder.path())
        .unwrap()
        .map(|f| f.unwrap())
        .collect();
    assert_eq!(files.len(), 1);
    let name = files[0].file_name().into_string().unwrap();
    assert!(name.starts_with("operator-") && name.ends_with(".locker-peers"));
    let saved: Value = serde_json::from_slice(&std::fs::read(files[0].path()).unwrap()).unwrap();
    assert_eq!(saved["epoch"], 2);
    let whole: Value = serde_json::from_slice(&identity).unwrap();
    let secret = serde_json::to_string(&whole["key"]).unwrap();
    assert!(!serde_json::to_string(&saved).unwrap().contains(&secret));
}

#[tokio::test(flavor = "multi_thread")]
async fn says_what_went_wrong() {
    let mut nodes = Nodes::start("relay", &NAMES).await.unwrap();
    let folder = tempfile::tempdir().unwrap();
    let mut cluster = Cluster::open(&nodes.operator(), None, folder.path()).unwrap();
    let roster = nodes.roster();

    // A reply without the parts of a view is not shown as an empty cluster.
    let bare = roster.clone();
    nodes.answer(move |_, _| {
        Some(Nodes::dashboard(
            &bare,
            json!({"version":1,"project":"relay"}),
        ))
    });
    let error = cluster.view(Report::Overview).await.unwrap_err();
    assert_eq!(format!("{error:#}"), "Invalid cluster view");

    nodes.answer(|_, _| Some(json!({"Error":"Project stopped"})));
    let error = cluster.view(Report::Overview).await.unwrap_err();
    assert_eq!(format!("{error:#}"), "Project stopped");

    // With every node unreachable the read ends within its eight seconds.
    for name in NAMES {
        nodes.stop(name);
    }
    let started = std::time::Instant::now();
    let error = cluster.view(Report::Overview).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("No response from a majority"),
        "{error:#}"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

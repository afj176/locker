use super::*;
use crate::changes::{Action, Fault, Layer, Resolution, Snapshot, plan};
use serde_json::json;

const TOML: &str = r#"
[db]
image="alpine:3.22"
egress=true
healthcheck={test=["CMD","true"],interval="2s"}
volumes=["messages:/data:ro"]

[web]
build="./site"
egress=true
wait_healthy=["db"]
ports=["8080:80"]
env={TOKEN="dont-print"}
command=["sh","-c","secret-command"]
memory_mb=64
cpus=0.5
pids=16
restart="on-failure"
"#;

const YAML: &str = r#"
services:
  db:
    image: alpine:3.22
    healthcheck: {test: [CMD, "true"], interval: 2000ms}
    volumes: [messages:/data:ro]
  web:
    build: site
    depends_on:
      db: {condition: service_healthy}
    command: [sh, -c, secret-command]
    environment: [TOKEN=dont-print]
    ports: ["127.0.0.1:8080:80/tcp"]
    deploy:
      mode: replicated
      replicas: 1
      resources:
        limits: {memory: 64M, cpus: "0.50", pids: 16}
      restart_policy: {condition: on-failure}
volumes: {messages: {}}
"#;

#[test]
fn adapters_agree_and_only_typed_workload_crosses_the_wire() {
    let native = Project::parse("demo", TOML).unwrap();
    let stack = Project::from_compose(YAML, None, "demo").unwrap();
    let compose = Project::from_compose(&format!("{}    mem_limit: 64m\n    cpus: 0.5\n    pids_limit: 16\n    restart: on-failure\nvolumes: {{messages: {{}}}}",YAML.split("    deploy:").next().unwrap()),None,"demo").unwrap();
    for imported in [stack, compose] {
        assert_eq!(native.workload(), imported.workload());
        assert_eq!(
            serde_json::to_value(native.plan()).unwrap(),
            serde_json::to_value(imported.plan()).unwrap()
        );
    }
    let plan = serde_json::to_string(&native.plan()).unwrap();
    assert!(!plan.contains("dont-print") && !plan.contains("secret-command"));
    let wire = serde_json::to_value(Bundle {
        project: native,
        files: BTreeMap::new(),
        bind_root: None,
    })
    .unwrap();
    assert_eq!(wire["workload"]["version"], 1);
    assert!(wire.get("compose").is_none() && wire.get("source").is_none());
    assert_eq!(
        wire["workload"]["services"]["web"]["ports"][0]["host"],
        8080
    );
    let bundle: Bundle = serde_json::from_value(wire.clone()).unwrap();
    bundle.validate().unwrap();
    assert_eq!(bundle.project.waves(), &[vec!["db"], vec!["web"]]);
    for (path, value) in [
        ("/workload/version", json!(999)),
        ("/workload/services/db/volumes/0/target", json!("")),
        ("/workload/services/db/volumes/0/name", json!("../bad")),
        ("/workload/services/db/healthcheck/command", json!([])),
        ("/workload/services/web/ports/0/host", json!(0)),
        ("/workload/services/web/after", json!(["web"])),
        ("/workload/services/web/replicas", json!(0)),
    ] {
        let mut corrupt = wire.clone();
        *corrupt.pointer_mut(path).unwrap() = value;
        assert!(serde_json::from_value::<Bundle>(corrupt).is_err(), "{path}");
    }
    let mut bundle = bundle;
    bundle.files.insert("../extra".into(), "bad".into());
    assert!(bundle.validate().is_err());
}

#[test]
fn replica_plans_preserve_logical_intent_and_allow_local_execution() {
    let a = Project::parse("demo", &TOML.replace("[db]", "[db]\nreplicas=2")).unwrap();
    let b = Project::from_compose(
        &YAML.replace(
            "  db:\n    image",
            "  db:\n    deploy: {replicas: 2}\n    image",
        ),
        None,
        "demo",
    )
    .unwrap();
    assert_eq!(a.workload(), b.workload());
    assert_eq!(a.workload().services["db"].replicas, 2);
    assert_eq!(
        a.services()["web"].wait_healthy,
        BTreeSet::from(["db-1".into(), "db-2".into()])
    );
    assert!(a.plan().blockers.is_empty());
    a.validate_execution().unwrap();
    for extra in ["    cpus: 2\n", "    restart: always\n"] {
        assert!(
            Project::from_compose(
                &YAML.replace("    deploy:", &format!("{extra}    deploy:")),
                None,
                "demo"
            )
            .is_err()
        );
    }
    for invalid in [
        "mode: global",
        "resources: {reservations: {cpus: 2}}",
        "restart_policy: {condition: any, delay: 1s}",
    ] {
        assert!(
            Project::from_compose(
                &format!("services: {{a: {{image: alpine, deploy: {{{invalid}}}}}}}"),
                None,
                "demo"
            )
            .is_err()
        );
    }
}

#[test]
fn changes_follow_content_faults_and_storage_without_disclosing_values() {
    let old = Project::parse("demo", TOML).unwrap();
    let files = BTreeMap::new();
    let snapshot = |web: Resolution| Snapshot {
        project: &old,
        files: &files,
        images: BTreeMap::from([
            ("db".into(), Resolution::Known("1".into())),
            ("web".into(), web),
        ]),
    };
    let known = || Resolution::Known("2".to_owned());
    for (resolution, action, layer) in [
        (known(), Action::Keep, Layer::Retain),
        (
            Resolution::Known("3".into()),
            Action::Replace,
            Layer::Replace,
        ),
        (Resolution::Build, Action::Unknown, Layer::Conditional),
        (Resolution::Pull, Action::Unknown, Layer::Conditional),
    ] {
        let report = plan(
            Some(snapshot(known())),
            snapshot(resolution),
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(report.changes[0].action, Action::Keep);
        assert_eq!(report.changes[1].action, action);
        assert_eq!(report.changes[1].layer, layer);
        assert_eq!(report.volumes.retain, ["messages"]);
    }
    let faults = BTreeMap::from([("db".into(), Fault::Exited)]);
    let report = plan(Some(snapshot(known())), snapshot(known()), &faults).unwrap();
    assert_eq!(report.changes[0].action, Action::Replace);
    assert_eq!(report.changes[1].action, Action::Keep);
    let changed = Project::parse(
        "demo",
        &TOML
            .replace("dont-print", "new-secret")
            .replace("secret-command", "new-command"),
    )
    .unwrap();
    let report = plan(
        Some(snapshot(known())),
        Snapshot {
            project: &changed,
            ..snapshot(Resolution::Build)
        },
        &BTreeMap::new(),
    )
    .unwrap();
    let change = &report.changes[1];
    assert_eq!(change.action, Action::Replace);
    assert!(change.unresolved.is_some());
    let text = serde_json::to_string(&report).unwrap();
    assert!(text.contains("TOKEN"));
    for secret in ["dont-print", "new-secret", "secret-command", "new-command"] {
        assert!(!text.contains(secret));
    }
}

#[test]
fn validate_network_aliases_from_each_viewers_perspective() {
    let separate = "[left]\nimage='alpine'\nnetworks={a=['store']}\n[right]\nimage='alpine'\nnetworks={b=['store']}";
    assert!(Project::parse("demo", separate).is_ok());
    assert!(
        Project::parse(
            "demo",
            &format!("{separate}\n[viewer]\nimage='alpine'\nnetworks={{a=[],b=[]}}")
        )
        .is_err()
    );
}

#[test]
fn replicas_share_one_publication_and_scale_as_a_logical_service() {
    let parse = |n: u16| {
        Project::parse(
            "demo",
            &format!("[api]\nimage='alpine'\nreplicas={n}\nports=['8085:80']"),
        )
        .unwrap()
    };
    let old = parse(2);
    let new = parse(3);
    assert!(old.bridged());
    assert_eq!(old.services()["api-2"].restart, Restart::Always);
    assert_eq!(old.services()["api-1"].ports, old.services()["api-2"].ports);
    let input = serde_json::to_vec(&new).unwrap();
    let decoded: Project = serde_json::from_slice(&input).unwrap();
    assert_eq!(decoded.services().len(), 3);
    assert_eq!(decoded.workload().services.len(), 1);
    let files = BTreeMap::new();
    let images = BTreeMap::from([("api".into(), Resolution::Known("id".into()))]);
    let result = plan(
        Some(Snapshot {
            project: &old,
            files: &files,
            images: images.clone(),
        }),
        Snapshot {
            project: &new,
            files: &files,
            images,
        },
        &BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(result.changes.len(), 1);
    assert_eq!(result.changes[0].action, Action::Scale);
    assert_eq!(result.changes[0].layer, Layer::Retain);
}

#[test]
fn replicas_reject_shared_writers_name_collisions_and_duplicate_ports() {
    let base = "[api]\nimage='alpine'\nreplicas=2\nports=['8085:80']\n";
    let invalid = Project::parse("demo", &format!("{base}volumes=['db:/db']")).unwrap();
    assert!(invalid.validate_execution().is_err());
    for extra in [
        "[api-1]\nimage='alpine'",
        "[web]\nimage='alpine'\nports=['8085:81']",
        "networks={local=['api-1']}",
    ] {
        assert!(Project::parse("demo", &format!("{base}{extra}")).is_err());
    }
    let one = Project::parse("demo", "[api]\nimage='alpine'\nrolling=true\nrestart='no'").unwrap();
    assert_eq!(one.services()["api-1"].restart, Restart::No);
}

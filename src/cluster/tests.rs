use super::*;

const EXAMPLE: &str = include_str!("../../examples/fleet/locker.toml");

fn fleet(text: &str) -> Deployment {
    let (project, cluster) = Project::parse_document("fleet", text).unwrap();
    Deployment {
        bundle: Bundle {
            project,
            files: BTreeMap::new(),
            bind_root: None,
        },
        cluster: cluster.unwrap(),
    }
}

#[test]
fn spread_each_service_and_keep_survivors_on_node_loss() {
    let d = fleet(EXAMPLE);
    let plan = |keep: &Placement, offline: &BTreeSet<String>| {
        place(&d.bundle.project, &d.cluster, keep, offline)
    };
    let mut live = plan(&Placement::new(), &BTreeSet::new());
    assert_eq!(
        live.values().collect::<Vec<_>>(),
        ["crew1", "crew2", "crew3"]
    );
    live.retain(|_, node| node != "crew2");
    let repaired = plan(&live, &BTreeSet::from(["crew2".into()]));
    assert_eq!(
        repaired.values().collect::<Vec<_>>(),
        ["crew1", "crew1", "crew3"]
    );
    // A returning worker must not cause needless rescheduling.
    assert_eq!(plan(&repaired, &BTreeSet::new()), repaired);
    let constrained = plan(
        &Placement::new(),
        &BTreeSet::from(["crew1".into(), "crew2".into()]),
    );
    assert_eq!(constrained.len(), 2);
}

#[test]
fn new_slots_dont_displace_live_instances_or_exceed_capacity() {
    let mut d = fleet(&format!("{EXAMPLE}\n[api]\nimage='busybox'\nreplicas=3"));
    let keep: Placement = slots(&d.bundle.project)
        .filter(|s| s.service == "web")
        .map(|slot| {
            let node = format!("crew{}", 4 - slot.number);
            (slot, node)
        })
        .collect();
    let scheduled = place(&d.bundle.project, &d.cluster, &keep, &BTreeSet::new());
    assert_eq!(scheduled.len(), 6);
    assert!(keep.iter().all(|(s, n)| scheduled[s] == *n));
    for node in d.cluster.nodes.keys() {
        assert_eq!(scheduled.values().filter(|n| *n == node).count(), 2);
    }
    d.cluster.nodes.insert("crew1".into(), 1);
    d.cluster.nodes.insert("crew3".into(), 3);
    let moved = place(&d.bundle.project, &d.cluster, &scheduled, &BTreeSet::new());
    assert_eq!(moved.len(), 6);
    assert_eq!(moved.values().filter(|n| *n == "crew1").count(), 1);
}

#[test]
fn scale_preserves_existing_replicas_but_files_and_environment_roll() {
    let base = EXAMPLE.replace("[web]", "[web]\nfiles=['hello.txt']");
    let mut old = fleet(&base);
    let mut new = fleet(&base.replace("replicas = 3", "replicas = 4"));
    let slot = slots(&old.bundle.project).next().unwrap();
    old.bundle.files.insert("hello.txt".into(), "v1".into());
    new.bundle.files.clone_from(&old.bundle.files);
    assert!(new.unchanged(&old, &slot));
    new.bundle.files.insert("hello.txt".into(), "v2".into());
    assert!(!new.unchanged(&old, &slot));
    let old = fleet(EXAMPLE);
    assert!(!fleet(&EXAMPLE.replace("blue", "green")).unchanged(&old, &slot));
}

#[test]
fn reject_unsafe_aliases_unplaceable_work_and_local_storage() {
    for bad in [
        EXAMPLE.replace("crew1", r#""-oProxyCommand=bad""#),
        EXAMPLE.replace("crew1", "-v"),
        EXAMPLE.replace("crew1 = 2", "crew1 = 0"),
        EXAMPLE.replace("replicas = 3", "replicas = 7"),
        EXAMPLE.replace("[web]", "[web]\nvolumes = ['db:/data:ro']"),
        EXAMPLE.replace("RELEASE =", "LOCKER_NODE ="),
        EXAMPLE.replace("[web]", "[web]\nnetworks = { private = [] }"),
        EXAMPLE.replace("[cluster.nodes]", "[cluster]\ntypo = true\n[cluster.nodes]"),
        EXAMPLE.replace("image = \"busybox:1.37\"", "build = '.'"),
    ] {
        assert!(Project::parse_document("fleet", &bad).is_err(), "{bad}");
    }
    let (_, spec) = Project::parse_document("local", "[cluster]\nimage='busybox'").unwrap();
    assert!(spec.is_none());
}

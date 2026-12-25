use super::*;

const RUSH: &str = include_str!("../../../../examples/rush-hour/locker.toml");

#[test]
fn policies_require_a_healthy_stateless_publication_and_valid_bounds() {
    for (field, bad) in [
        ("min = 2", "min = 0"),
        ("max = 4", "max = 1"),
        ("max = 4", "max = 65"),
        ("replicas = 2", "replicas = 5"),
        ("target_connections = 2", "target_connections = 0"),
        ("balance = \"adaptive\"", "balance = \"random\""),
        ("scale_down_seconds = 3", "scale_down_seconds = 0"),
        ("scale_up_seconds = 1", "scale_up_seconds = 0"),
        ("path = \"/ready\"", "path = \"/a b\""),
        ("cluster.autoscale.web", "cluster.autoscale.unknown"),
        ("ports = [\"8097:8000\"]", "ports = []"),
    ] {
        assert!(
            Project::parse_document("rush", &RUSH.replace(field, bad)).is_err(),
            "{bad}"
        );
    }
    let no_probe = RUSH.split("[web.healthcheck]").next().unwrap();
    assert!(Project::parse_document("rush", no_probe).is_err());
}

#[test]
fn a_scale_commit_retains_live_routes_and_release_rolls_back_at_peak() {
    let mut d = deployment(RUSH);
    d.cluster.availability = None;
    let mut world = World::default();
    let place = |d: &Deployment| {
        schedule::place(&d.bundle.project, &d.cluster, None, &Placement::new())
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>()
    };
    let dest = place(&d);
    world
        .apply(Change::Begin("release".into(), Box::new(d), dest))
        .unwrap();
    for _ in 0..2 {
        world.apply(Change::Promote).unwrap();
    }
    let old = world.routes(8097);
    assert_eq!(old.len(), 2);
    let new = scaling::scaled(&world.active.as_ref().unwrap().deployment, "web", 4).unwrap();
    let dest = place(&new);
    world.apply(Change::Scale("web".into(), 4, dest)).unwrap();
    assert_eq!(world.routes(8097).len(), 2);
    for _ in 0..4 {
        world.apply(Change::Promote).unwrap();
    }
    let high = world.routes(8097);
    assert_eq!(high.len(), 4);
    assert_eq!(old[0].key, high[0].key);
    let mut update = deployment(&RUSH.replace("RELEASE = \"blue\"", "RELEASE = \"green\""));
    scaling::carry(&mut update, &world.active.as_ref().unwrap().deployment).unwrap();
    assert_eq!(update.bundle.project.services().len(), 4);
    let dest = place(&update);
    world
        .apply(Change::Begin("upgrade".into(), Box::new(update), dest))
        .unwrap();
    world.apply(Change::Promote).unwrap();
    let mixed = world.routes(8097);
    assert_ne!(mixed[0].key, high[0].key);
    assert_eq!(mixed[1].key, high[1].key);
    world.apply(Change::Rollback("test".into())).unwrap();
    let restored: World = serde_json::from_slice(&serde_json::to_vec(&world).unwrap()).unwrap();
    assert_eq!(restored.routes(8097).len(), 4);
    assert_eq!(restored.routes(8097)[0].key, high[0].key);
}

#[test]
fn traffic_reports_combine_live_ingress_once_and_exclude_expired_peers() {
    let d = deployment(RUSH);
    let placement =
        schedule::place(&d.bundle.project, &d.cluster, None, &Placement::new()).unwrap();
    let mut state = state::Data::default();
    state
        .world
        .apply(Change::Begin(
            "r".into(),
            Box::new(d),
            placement.into_iter().collect(),
        ))
        .unwrap();
    for _ in 0..2 {
        state.world.apply(Change::Promote).unwrap();
    }
    let task = state.world.routes(8097).remove(0);
    for n in ["atlas", "birch", "cedar"] {
        let mut h = state::Health::default();
        let mut sample = traffic::Sample::default();
        sample.active = 1;
        sample.demand_milli = 1000;
        h.traffic.insert(task.key.clone(), sample);
        state.record_health(n, h);
    }
    state.stats.get_mut("birch").unwrap().0 -= Duration::from_secs(5);
    assert_eq!(traffic::aggregate(&state, &task).active, 2);
    let doc: serde_json::Value =
        serde_json::from_str(&scaling::report(&state, true).unwrap()).unwrap();
    assert_eq!(doc["services"]["web"]["demand_milli"], 2000);
}

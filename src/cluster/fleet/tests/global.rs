use super::*;

const LOOKOUT: &str = include_str!("../../../../examples/lookout/locker.toml");

fn promote(world: &mut World) {
    while world.next.is_some() {
        world.apply(Change::Promote).unwrap();
    }
}

#[test]
fn global_mode_requires_a_native_fleet_and_cannot_scale_or_write_shared_data() {
    let parse = |s: &str| Project::parse_document("relay", s);
    for bad in [
        "[agent]\nmode='global'\nimage='a'".to_owned(),
        "[cluster.nodes]\na=1\n[agent]\nmode='global'\nimage='a'".to_owned(),
        LOOKOUT.replace("global", "gloabl"),
        LOOKOUT.replace("[lookout]", "[lookout]\nreplicas=1"),
        LOOKOUT.replace("[lookout]", "[lookout]\nvolumes=['data:/data']"),
        format!("{LOOKOUT}\n[cluster.autoscale.lookout]\nmin=1\nmax=3\ntarget_connections=4"),
    ] {
        assert!(parse(&bad).is_err(), "{bad}");
    }
    let mut s = state::Data::default();
    s.world.apply(begin(LOOKOUT, "first")).unwrap();
    promote(&mut s.world);
    let err = console::Proposal::Scale {
        service: "lookout".into(),
        replicas: 2,
    }
    .resolve(&s)
    .err()
    .unwrap();
    assert!(err.to_string().contains("global"), "{err}");
    let mut invalid = Change::Begin("invalid".into(), Box::new(deployment(LOOKOUT)), vec![]);
    if let Change::Begin(_, _, slots) = &mut invalid {
        for number in 1..=2 {
            slots.push((
                Slot {
                    service: "lookout".into(),
                    number,
                },
                "atlas".into(),
            ));
        }
    }
    assert!(s.world.apply(invalid).is_err());
}

#[test]
fn reservations_respect_labels_resources_and_other_services() {
    let mut d = deployment(&format!("{LOOKOUT}\n[worker]\nimage='alpine:3.22'"));
    let plan =
        |d: &Deployment| schedule::place(&d.bundle.project, &d.cluster, None, &Placement::new());
    let dest = plan(&d).unwrap();
    assert_eq!(dest.len(), 4);
    d.cluster.capacity.get_mut("birch").unwrap().labels.clear();
    d.cluster.capacity.get_mut("cedar").unwrap().memory_mb = Some(16);
    let dest = plan(&d).unwrap();
    assert_eq!(dest.len(), 2);
    assert_eq!(
        dest.iter().find(|(k, _)| k.service == "lookout").unwrap().1,
        "atlas"
    );
    let mut crowded = deployment(&format!(
        "{LOOKOUT}\n[other]\nimage='alpine:3.22'\nmode='global'"
    ));
    crowded.cluster.nodes.insert("atlas".into(), 1);
    assert!(plan(&crowded).is_err());
    let mut empty = World::default();
    empty
        .apply(begin(
            &LOOKOUT.replace(
                "labels = [\"edge\"]\ncpu_millis",
                "labels = [\"absent\"]\ncpu_millis",
            ),
            "empty",
        ))
        .unwrap();
    assert!(empty.next.is_none() && empty.active.unwrap().tasks.is_empty());
}

#[test]
fn repair_never_moves_a_global_task_to_another_live_node() {
    let mut s = state::Data::default();
    let text = format!("{LOOKOUT}\n[web]\nimage='alpine:3.22'\nreplicas=2");
    s.world.apply(begin(&text, "start")).unwrap();
    promote(&mut s.world);
    let r = s.world.active.as_ref().unwrap();
    let initial = r.placement();
    let d = &r.deployment;
    let mut live: BTreeMap<_, _> = d
        .cluster
        .nodes
        .keys()
        .map(|name| {
            (
                name.clone(),
                Budget {
                    cpu: 1000,
                    ram: 512,
                    free: 512,
                    ..Default::default()
                },
            )
        })
        .collect();
    let budget = live.remove("birch").unwrap();
    let repaired = schedule::recover(r, &live, &s).unwrap();
    assert_eq!(repaired.len(), 4);
    for (slot, node) in &repaired {
        assert_ne!(node, "birch");
        if slot.service == "lookout" {
            assert_eq!(&initial[slot], node);
        }
    }
    s.world
        .apply(Change::Repair(repaired.into_iter().collect()))
        .unwrap();
    let r = s.world.active.as_ref().unwrap();
    let d = &r.deployment;
    let keep = r.placement();
    live.insert("birch".into(), budget);
    let healed = schedule::maintain(&d.bundle.project, &d.cluster, &live, &keep).unwrap();
    assert_eq!(healed.len(), 5);
    for (slot, node) in &healed {
        if slot.service == "lookout" {
            assert_eq!(&initial[slot], node);
        }
    }
    let mut config = d.cluster.clone();
    config.nodes.insert("amber".into(), 2);
    config
        .capacity
        .insert("amber".into(), config.capacity["atlas"].clone());
    let joined = schedule::balanced(&d.bundle.project, &config, None, &healed).unwrap();
    assert_eq!(joined.len(), 6);
    assert!(
        healed
            .iter()
            .filter(|(k, _)| k.service == "lookout")
            .all(|(k, v)| joined.get(k) == Some(v))
    );
}

#[test]
fn global_roll_and_rollback_never_request_two_copies_on_one_host() {
    let mut w = World::default();
    w.apply(begin(LOOKOUT, "blue")).unwrap();
    promote(&mut w);
    let key = |world: &World, node: &str| {
        let tasks = world.wanted(node);
        assert_eq!(tasks.len(), 1);
        tasks.into_keys().next().unwrap()
    };
    let hosts = ["atlas", "birch", "cedar"];
    let blue = hosts.map(|h| key(&w, h));
    w.apply(begin(&LOOKOUT.replace("blue", "green"), "green"))
        .unwrap();
    for i in 0..3 {
        for (j, h) in hosts.iter().enumerate() {
            assert_eq!(key(&w, h) != blue[j], j <= i);
        }
        if i < 2 {
            w.apply(Change::Promote).unwrap();
        }
    }
    let mut restored: World = serde_json::from_slice(&serde_json::to_vec(&w).unwrap()).unwrap();
    restored
        .apply(Change::Rollback("probe failed".into()))
        .unwrap();
    assert_eq!(hosts.map(|h| key(&restored, h)), blue);
    promote(&mut w);
    assert!(hosts.iter().enumerate().all(|(i, h)| key(&w, h) != blue[i]));
}

#[test]
fn plans_report_the_actual_count_even_with_no_matching_hosts() {
    for count in [0usize, 3] {
        let mut d = deployment(LOOKOUT);
        if count == 0 {
            d.cluster
                .requests
                .get_mut("lookout")
                .unwrap()
                .labels
                .insert("absent".into());
        }
        let p = &d.bundle.project;
        let slots = schedule::place(p, &d.cluster, None, &Placement::new()).unwrap();
        let json = disk::preview("{}".into(), true, p, &d.cluster, None, &slots).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).unwrap()["global"]["lookout"],
            count
        );
    }
}

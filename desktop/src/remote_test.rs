//! Opt-in tests against isolated SSH targets with a pinned test config.
use super::*;
use std::time::{Duration, Instant};

#[test]
#[ignore = "requires a fresh desk77 SSH host, isolated lab and private copies of signed 0.2.8 and 0.2.9 feeds"]
fn standalone_lifecycle() -> Result<()> {
    let lab = PathBuf::from(env::var_os("LOCKER_TEST_LAB").context("Use a disposable lab")?);
    let dir = lab.join("desk-profile");
    fs::create_dir_all(&dir)?;
    let feed = lab.join("standalone-feed");
    ensure!(
        env::var_os("LOCKER_NODE_FEED").context("Set lab feed")? == feed,
        "Expected the isolated standalone feed"
    );
    let current = feed.join("latest/download/locker-desktop-release.json");
    let select = |v: &str| {
        fs::copy(
            feed.join(format!("download/v{v}/locker-desktop-release.json")),
            &current,
        )
    };
    let mut c = Connections::load(&dir)?;
    call(&mut c, json!({"id":20,"op":"addhost","value":"desk77"}))?;
    let wait = |c: &mut Connections| -> Result<Value> {
        let start = Instant::now();
        loop {
            ensure!(
                start.elapsed() < Duration::from_secs(120),
                "Operation timed out"
            );
            let value = call(c, json!({"id":40,"op":"runtimeprogress"}))?;
            if value["busy"] != true {
                return Ok(value);
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    };
    let review = |c: &mut Connections| {
        let revision = c.list_id;
        call(
            c,
            json!({"id":21,"op":"runtimeplan","index":0,"revision":revision}),
        )
    };
    for (mode, release, expected) in [
        ("update", "0.2.8", "0.2.8"),
        ("daily", "0.2.9", "0.2.9"),
        ("rollback", "0.2.9", "0.2.8"),
    ] {
        select(release)?;
        let plan = review(&mut c)?;
        ensure!(plan["release"] == release, "Unexpected feed: {plan}");
        let req = json!({"id":25,"op":"runtimeapply","index":0,"revision":21,"value":mode});
        call(&mut c, req.clone())?;
        if mode == "daily" {
            c = Connections::load(&dir)?;
            // Simulate a temporary outage before any mutation.
            fs::remove_file(&current)?;
            c.maintain(cli());
            let failed = wait(&mut c)?;
            assert_eq!(failed["failed"], true);
            let retry = review(&mut c)?;
            assert!(retry["daily"] == true && retry["next"].as_u64().is_some_and(|t| t > 0));
            select(release)?;
            review(&mut c)?;
            call(&mut c, req)?;
            c.maintain(cli());
        }
        let result = wait(&mut c)?;
        ensure!(result["failed"] == false, "{result}");
        let after = review(&mut c)?;
        assert_eq!(after["targets"][0]["installed"], expected);
        assert_eq!(after["daily"], mode == "daily");
        println!("{mode} · {result}");
    }
    Ok(())
}

#[test]
#[ignore = "requires the disposable systemd vm77 fixture after bootable_host"]
fn bootable_voter() -> Result<()> {
    let lab = PathBuf::from(env::var_os("LOCKER_TEST_LAB").context("Set LOCKER_TEST_LAB")?);
    let dir = lab.join("boot-profile");
    fs::create_dir_all(&dir)?;
    let mut c = Connections::load(&dir)?;
    if c.profiles.is_empty() {
        let setup = c.setup(cli(), lab.join("crew76/locker.toml"), 1)?;
        ensure!(
            setup["project"] == "crew76",
            "Use the disposable lab fixture"
        );
        call(&mut c, json!({"id":2,"op":"createfleet","revision":1}))?;
    }
    let rev = c.list_id;
    call(
        &mut c,
        json!({"id":3,"op":"nodelist","revision":rev,"index":0}),
    )?;
    call(
        &mut c,
        json!({"id":4,"op":"provision","index":0,"revision":3,"instance":"atlas","value":"vm77"}),
    )?;
    let Profile::Fleet { pin, managed, .. } = &c.profiles[0] else {
        bail!("Expected test fleet")
    };
    let key = format!("atlas-{}", managed["atlas"].1);
    let report = ssh::engine("vm77", &["inspect", pin, &key], vec![])?;
    ensure!(report.contains("0.2.9"), "Use the 0.2.9 lab fixture");
    ssh::engine("vm77", &["boot", pin, &key, "0.2.9"], vec![])?;
    let after = ssh::engine("vm77", &["inspect", pin, &key], vec![])?;
    ensure!(after.contains(" on "), "Could not confirm startup");
    Ok(())
}

#[test]
#[ignore = "requires disposable vm77 SSH alias, a bootable Linux guest with Alpine cached and a signed feed"]
fn bootable_host() -> Result<()> {
    let lab = PathBuf::from(env::var_os("LOCKER_TEST_LAB").context("Set LOCKER_TEST_LAB")?);
    let dir = lab.join("host-profile");
    fs::create_dir_all(&dir)?;
    let mut c = Connections::load(&dir)?;
    call(&mut c, json!({"id":20,"op":"addhost","value":"vm77"}))?;
    for mode in ["update", "boot"] {
        let status = call(
            &mut c,
            json!({"id":31,"op":"runtimeplan","index":0,"revision":20}),
        )?;
        println!("Status {status}");
        if mode == "update" && status["update"] != true
            || mode == "boot" && status["targets"][0]["boot"] == "on"
        {
            continue;
        }
        let mut reply = call(
            &mut c,
            json!({"id":32,"op":"runtimeapply","index":0,"revision":31,"value":mode}),
        )?;
        let end = Instant::now() + Duration::from_secs(260);
        while reply["busy"] == true {
            ensure!(Instant::now() < end, "Maintenance timed out");
            std::thread::sleep(Duration::from_millis(500));
            reply = call(&mut c, json!({"id":33,"op":"runtimeprogress"}))?;
        }
        ensure!(reply["failed"] == false, "{reply}");
        println!("{reply}");
    }
    let plan = c.host_preview(cli(), 0, lab.join("wake77/locker.toml"), 44)?;
    ensure!(plan["blockers"] == json!([]), "Check the deployment");
    call(
        &mut c,
        json!({"id":45,"op":"submithost","index":0,"revision":44}),
    )?;
    let host = ssh::inventory("vm77")?;
    assert!(
        host["instances"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["project"] == "wake77" && i["state"] == "running")
    );
    Ok(())
}

// Run in a private profile against the disposable SSH/network fixtures.
#[test]
#[ignore = "requires a fresh 7.7 Linux SSH lab and the signed 0.2.9 node feed"]
fn install_runtime_and_enroll() -> Result<()> {
    let dir = PathBuf::from(env::var_os("LOCKER_TEST_LAB").context("Set test directory")?);
    let file = dir.join("crew77/locker.toml");
    let mut c = Connections::load(&dir)?;
    if c.profiles.is_empty() {
        let s = c.setup(cli(), file.clone(), 1)?;
        ensure!(s["project"] == "crew77", "Use the crew77 fixture");
        call(&mut c, json!({"id":2,"op":"createfleet","revision":1}))?;
    }
    ensure!(
        c.profiles.len() == 1 && c.profiles[0].summary()["name"] == "crew77",
        "Expected the disposable profile"
    );
    let rev = c.list_id;
    call(
        &mut c,
        json!({"id":10,"op":"nodelist","revision":rev,"index":0}),
    )?;
    for n in ["atlas", "birch", "cedar"] {
        call(
            &mut c,
            json!({"id":11,"op":"provision","revision":10,"index":0,"instance":n,"value":n,"install":true}),
        )?;
        println!("Installed and started {n}");
    }
    std::thread::sleep(Duration::from_secs(3));
    let mut command = cli();
    c.profiles[0].bind(&mut command)?;
    let plan = c.preview(command, 0, 15, vec!["--file".into(), file.into_os_string()])?;
    apply(&mut c, plan)?;
    snapshot(&mut c, 3, "active")?;
    let v = call(
        &mut c,
        json!({"id":41,"op":"runtimeplan","index":0,"revision":rev}),
    )?;
    println!("{v}");
    assert!(
        v["block"].is_null()
            && v["targets"]
                .as_array()
                .unwrap()
                .iter()
                .all(|t| t["installed"] == "0.2.9")
    );
    Ok(())
}

#[test]
#[ignore = "requires an enrolled crew77 and a private test feed"]
fn upgrade_lab() -> Result<()> {
    let dir = PathBuf::from(env::var_os("LOCKER_TEST_LAB").context("Set test directory")?);
    let mut c = Connections::load(&dir)?;
    ensure!(
        c.profiles.len() == 1 && c.profiles[0].summary()["name"] == "crew77",
        "Use the disposable crew77 lab"
    );
    let mode = env::var("LOCKER_TEST_MODE")?;
    let failure = env::var_os("LOCKER_TEST_CONFLICT").is_some();
    let review = call(
        &mut c,
        json!({"id":1,"op":"runtimeplan","revision":0,"index":0}),
    )?;
    println!("Before: {review}");
    ensure!(review["block"].is_null(), "Not ready");
    let req = json!({"id":2,"op":"runtimeapply","index":0,"revision":1,"value":mode});
    call(&mut c, req.clone())?;
    if mode == "daily" {
        c = Connections::load(&dir)?;
        c.maintain(cli());
    }
    let end = Instant::now() + Duration::from_secs(300);
    let mut last = Value::Null;
    loop {
        let state = call(&mut c, json!({"id":3,"op":"runtimeprogress"}))?;
        if state != last {
            println!("{state}");
            last = state.clone();
        }
        if state["busy"] != true {
            if failure {
                ensure!(
                    state["failed"] == true
                        && state["message"]
                            .as_str()
                            .is_some_and(|m| m.contains("Restored the previous release")),
                    "{state}"
                );
            } else {
                ensure!(state["failed"] == false, "{state}");
            }
            break;
        }
        ensure!(Instant::now() < end, "Upgrade did not finish");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(call(&mut c, req).is_err());
    let after = call(
        &mut c,
        json!({"id":4,"op":"runtimeplan","revision":0,"index":0}),
    )?;
    println!("After: {after}");
    for (old, new) in review["targets"].as_array().unwrap().iter().map(|t| {
        (
            t,
            after["targets"]
                .as_array()
                .unwrap()
                .iter()
                .find(|n| n["name"] == t["name"])
                .unwrap(),
        )
    }) {
        assert_eq!(
            &new["installed"],
            if failure {
                &old["installed"]
            } else if mode == "rollback" {
                &old["previous"]
            } else {
                &review["release"]
            }
        );
    }
    snapshot(&mut c, 3, "active")?;
    Ok(())
}
fn cli() -> Command {
    let mut c = Command::new(env::var_os("LOCKER_TEST_CLI").expect("Set LOCKER_TEST_CLI"));
    c.args(["fleet", "console"]).env("LOCKER_NO_UPDATE", "1");
    c
}
fn call(c: &mut Connections, args: Value) -> Result<Value> {
    c.dispatch(serde_json::from_value(args)?, cli())
}
fn check_shell(c: &Connections, read: Value) -> Result<()> {
    assert!(read["log"].as_str().unwrap().contains("hello-remote-76"));
    assert!(read["shell"] == true && read["launch"].is_null());
    let request: Request = serde_json::from_value(
        json!({"id":300,"op":"remoteterm","index":0,"revision":read["revision_id"]}),
    )?;
    let (cmd, key) = c.shell(&request, cli())?;
    let term = Terminal::start(cmd, 300, key)?;
    term.send(json!({"rows":32,"cols":106}))?;
    let mut bytes = Vec::new();
    let end = Instant::now() + Duration::from_secs(15);
    let mut typing = false;
    loop {
        let data = term.read();
        bytes.extend(serde_json::from_value::<Vec<u8>>(data["bytes"].clone())?);
        let text = String::from_utf8_lossy(&bytes);
        if !typing && text.contains("\x1b[6n") {
            term.send(json!("\x1b[1;5R"))?;
            term.send(json!("test -t 0 && stty size; echo $((7000+600)); exit\r"))?;
            typing = true;
        }
        if text.contains("7600") && text.contains("32 106") {
            break;
        }
        ensure!(
            data["done"] != true && Instant::now() < end,
            "Remote PTY failed: {text}"
        );
        std::thread::sleep(Duration::from_millis(35));
    }
    Ok(())
}
#[test]
#[ignore = "requires LOCKER_TEST_LAB with deskhost76/compose.yaml and disposable SSH alias v76"]
fn deploy_ssh() -> Result<()> {
    let root = PathBuf::from(env::var_os("LOCKER_TEST_LAB").context("Set a test lab")?);
    let file = root.join("deskhost76/compose.yaml");
    let mut c = Connections {
        profiles: vec![Profile::Host {
            alias: "v76".into(),
        }],
        ..Default::default()
    };
    let plan = c.host_preview(cli(), 0, file.clone(), 1)?;
    assert_eq!(plan["project"], "deskhost76");
    assert!(plan["review"].is_null() && plan["blockers"] == json!([]));
    let apply = json!({"id":2,"op":"submithost","revision":1,"index":0});
    call(&mut c, apply.clone())?;
    assert!(call(&mut c, apply).is_err());
    call(
        &mut c,
        json!({"id":3,"op":"remoteview","index":0,"revision":0}),
    )?;
    let msg = call(
        &mut c,
        json!({"id":4,"op":"remotelogs","index":0,"revision":3,"project":"deskhost76","instance":"worker"}),
    )?;
    check_shell(&c, msg)?;
    let unchanged = c.host_preview(cli(), 0, file, 5)?;
    assert_eq!(unchanged["changes"][0]["action"], "keep");
    // Simulate a changed source after review without modifying the fixture.
    let changed = root.join("deskhost76/locker.toml");
    c.upload.as_mut().unwrap().file = changed.clone();
    let err = call(
        &mut c,
        json!({"id":6,"op":"submithost","revision":5,"index":0}),
    )
    .unwrap_err();
    ensure!(err.to_string().contains("inputs changed"), "{err}");
    let plan = c.host_preview(cli(), 0, changed, 7)?;
    assert_eq!(plan["changes"][0]["action"], "replace");
    call(
        &mut c,
        json!({"id":8,"op":"submithost","revision":7,"index":0}),
    )?;
    call(
        &mut c,
        json!({"id":9,"op":"remoteview","index":0,"revision":0}),
    )?;
    let updated = call(
        &mut c,
        json!({"id":10,"op":"remotelogs","index":0,"revision":9,"project":"deskhost76","instance":"worker"}),
    )?;
    ensure!(
        updated["log"]
            .as_str()
            .unwrap()
            .contains("hello-remote-76-updated"),
        "Missing replacement log"
    );
    Ok(())
}
fn snapshot(c: &mut Connections, count: usize, phase: &str) -> Result<Value> {
    let end = Instant::now() + Duration::from_secs(35);
    loop {
        let list = c.list_id;
        let data = call(
            c,
            json!({"id":30,"op":"remoteview","revision":list,"index":0}),
        )?;
        if data["nodes"].as_array().unwrap().len() == count
            && data["phase"] == phase
            && (phase != "active"
                || data["tasks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|t| t["ready"] == true))
        {
            println!(
                "{} nodes, {} · {} tasks",
                count,
                phase,
                data["tasks"].as_array().unwrap().len()
            );
            return Ok(data);
        }
        ensure!(
            Instant::now() < end,
            "Expected {count} nodes in {phase}. Last phase {} {:?} {:?}",
            data["phase"],
            data["error"],
            data["problem"]
        );
        std::thread::sleep(Duration::from_millis(400));
    }
}
fn enroll(c: &mut Connections, names: &[&str]) -> Result<()> {
    let rev = c.list_id;
    let info = call(c, json!({"id":10,"op":"nodelist","revision":rev,"index":0}))?;
    for &n in names {
        ensure!(info["peers"][n].is_string(), "Missing {n}");
        call(
            c,
            json!({"id":11,"op":"provision","revision":10,"index":0,"instance":n,"value":n}),
        )?;
        println!("Provisioned {n}");
    }
    Ok(())
}
fn apply(c: &mut Connections, review: Value) -> Result<()> {
    if review["changed"] == true {
        let args = json!({"id":20,"op":"submitfleet","revision":review["revision_id"],"index":0});
        call(c, args.clone())?;
        assert!(call(c, args).is_err());
    }
    Ok(())
}
#[test]
#[ignore = "requires disposable 4-node LOCKER_TEST_LAB and pinned test-only aliases atlas, birch, cedar, dune"]
fn native_lifecycle() -> Result<()> {
    let dir = PathBuf::from(env::var_os("LOCKER_TEST_LAB").context("Set test directory")?);
    let file = dir.join("crew76/locker.toml");
    let mut c = Connections::load(&dir)?;
    if c.profiles.is_empty() {
        let setup = c.setup(cli(), file.clone(), 1)?;
        assert_eq!(setup["project"], "crew76");
        assert!(setup["review"].is_null());
        call(&mut c, json!({"id":2,"op":"createfleet","revision":1}))?;
        assert!(call(&mut c, json!({"id":3,"op":"createfleet","revision":1})).is_err());
    }
    ensure!(
        c.profiles.len() == 1 && c.profiles[0].summary()["name"] == "crew76",
        "Expected a disposable test profile"
    );
    enroll(&mut c, &["atlas", "birch", "cedar"])?;
    std::thread::sleep(Duration::from_secs(2));
    let mut command = cli();
    c.profiles[0].bind(&mut command)?;
    let plan = c.preview(command, 0, 15, vec!["--file".into(), file.into_os_string()])?;
    apply(&mut c, plan)?;
    let d = snapshot(&mut c, 3, "active")?;
    let task = &d["tasks"][0];
    ensure!(task["key"].is_null(), "Private key leaked");
    let logs = call(
        &mut c,
        json!({"id":40,"op":"remotelogs","index":0,"revision":30,"instance":task["service"],"replicas":task["number"],"value":task["node"]}),
    )?;
    check_shell(&c, logs)?;
    let plan = call(
        &mut c,
        json!({"id":45,"op":"reviewnode","revision":30,"index":0,"instance":"dune","value":"127.0.0.1:28674","replicas":3}),
    )?;
    assert_eq!(plan["membership"]["dune"], "invite");
    apply(&mut c, plan)?;
    snapshot(&mut c, 4, "joining")?;
    enroll(&mut c, &["dune"])?;
    let d = snapshot(&mut c, 4, "active")?;
    assert_eq!(d["live_voters"], 4);
    let plan = call(
        &mut c,
        json!({"id":46,"op":"reviewnode","revision":30,"index":0,"instance":"dune"}),
    )?;
    assert_eq!(plan["membership"]["dune"], "drain and remove");
    apply(&mut c, plan)?;
    let d = snapshot(&mut c, 3, "active")?;
    assert_eq!(d["live_voters"], 3);
    assert!(d["cleanup"].is_null(), "{}", d["cleanup"]);
    let Profile::Fleet { managed, .. } = &c.profiles[0] else {
        unreachable!()
    };
    assert_eq!(managed.len(), 3);
    assert!(!managed.contains_key("dune"));
    assert!(
        d["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["node"] != "dune")
    );
    Ok(())
}

#[test]
#[ignore = "requires an isolated store78 cluster and desk78 SSH alias. Stops store78 and replaces both lab volumes"]
fn remote_recovery_lifecycle() -> Result<()> {
    let lab = PathBuf::from(env::var_os("LOCKER_TEST_LAB").context("Set LOCKER_TEST_LAB")?);
    ensure!(
        env::var_os("LOCKER_SSH_CONFIG").context("Missing test config")? == lab.join("config"),
        "Use an isolated SSH config"
    );
    let dir = tempfile::tempdir_in(&lab)?;
    let mut c = Connections::load(dir.path())?;
    c.enroll(lab.join("keys/operator.locker-id"), cli(), 1)?;
    ensure!(
        matches!(&c.profiles[0],Profile::Fleet{project,..} if project=="store78"),
        "Wrong lab"
    );
    call(&mut c, json!({"id":2,"op":"addhost","value":"desk78"}))?;
    let wait = |c: &mut Connections| -> Result<()> {
        let start = Instant::now();
        loop {
            ensure!(
                start.elapsed() < Duration::from_secs(55),
                "Storage took too long"
            );
            let v = call(c, json!({"id":34,"op":"storageprogress"}))?;
            if v["busy"] != true {
                ensure!(v["failed"] == false, "{v}");
                println!("{}", v["message"]);
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    };
    for (i, project) in [(1, "store78"), (0, "desk78test")] {
        let open = |c: &mut Connections| -> Result<Value> {
            let rev = c.list_id;
            call(
                c,
                json!({"id":10,"op":"remoteview","revision":rev,"value":"storage","index":i}),
            )?;
            let v = call(
                c,
                json!({"id":11,"op":"storageopen","revision":10,"index":i,"instance":"ledger","project":project}),
            )?;
            ensure!(
                v["guard"].is_null() && v["name"] == "ledger" && v["project"] == project,
                "Unexpected review"
            );
            Ok(v)
        };
        let apply = |c: &mut Connections,
                     op: &str,
                     point: Option<&str>,
                     confirm: Option<&str>,
                     seconds: Option<u64>|
         -> Result<()> {
            let r = call(
                c,
                json!({"id":12,"op":"storageapply","index":i,"revision":11,"value":op,"point":point,"confirm":confirm,"seconds":seconds}),
            )?;
            if r["busy"] == true {
                wait(c)?
            }
            Ok(())
        };
        println!("Checking {project}");
        let first = open(&mut c)?;
        if i == 1 {
            assert_eq!(first["suggested"], 600);
            assert_eq!(first["current"]["bytes"], 8);
        }
        apply(&mut c, "snapshot", None, None, None)?;
        let v = open(&mut c)?;
        let p = &v["snapshots"][0];
        let key = format!(
            "s-{}",
            p["id"]
                .as_str()
                .or_else(|| p["version"].as_str())
                .context("Snapshot missing")?
        );
        apply(&mut c, "verify", Some(&key), None, None)?;
        open(&mut c)?;
        apply(&mut c, "schedule", None, None, Some(3600))?;
        c = Connections::load(dir.path())?;
        c.maintain(cli());
        wait(&mut c)?;
        let v = open(&mut c)?;
        assert_eq!(v["total"], 1);
        assert_eq!(v["schedule"]["seconds"], 3600);
        assert!(v["schedule"]["success"].as_u64().is_some_and(|t| t > 0));
        let backup = format!(
            "b-{}",
            v["backups"][0]["id"].as_str().context("Backup missing")?
        );
        apply(&mut c, "schedule", None, None, Some(0))?;
        let v = open(&mut c)?;
        assert_eq!(v["schedule"]["seconds"], 0);
        apply(&mut c, "verify", Some(&backup), None, None)?;
        if i == 1 {
            open(&mut c)?;
            apply(&mut c, "scrub", None, None, None)?;
        }
        if open(&mut c)?["active"] == true {
            assert!(
                apply(
                    &mut c,
                    "restore",
                    Some(&backup),
                    Some(&format!("{project}/ledger")),
                    None
                )
                .is_err()
            );
            open(&mut c)?;
            apply(&mut c, "stop", None, Some(project), None)?;
            open(&mut c)?;
        }
        apply(
            &mut c,
            "restore",
            Some(&backup),
            Some(&format!("{project}/ledger")),
            None,
        )?;
        let v = open(&mut c)?;
        assert_eq!(v["active"], false);
        if i == 1 {
            assert_eq!(v["current"]["bytes"], 8);
        }
        apply(&mut c, "backup", Some(&key), None, None)?;
    }
    Ok(())
}

#[test]
#[ignore = "requires a disposable deployed crew79 cluster and Python 3. Changes lab routing and starts a loopback gateway"]
fn live_traffic_controls() -> Result<()> {
    let lab = PathBuf::from(env::var_os("LOCKER_TEST_LAB").context("Select crew79 lab")?);
    let dir = tempfile::tempdir_in(&lab)?;
    let mut c = Connections::load(dir.path())?;
    c.enroll(lab.join("keys/operator.locker-id"), cli(), 1)?;
    let view = |c: &mut Connections| -> Result<Value> {
        let until = Instant::now() + Duration::from_secs(25);
        loop {
            let v = call(
                c,
                json!({"id":2,"op":"remoteview","value":"traffic","index":0,"revision":1}),
            )?;
            ensure!(
                v["project"] == "crew79"
                    && v["traffic"]["ingress"]["http"] == "127.0.0.1:28480"
                    && v["traffic"]["ingress"]["https"] == "127.0.0.1:28443"
                    && v["traffic"]["ingress"]["tls"] == "local",
                "Use the loopback crew79 sample"
            );
            assert!(v["traffic"]["fingerprint"].is_null());
            if v["pending"] == false {
                return Ok(v);
            }
            ensure!(Instant::now() < until, "Rollout did not finish");
            std::thread::sleep(Duration::from_millis(150));
        }
    };
    let probe = |count: &str| -> Result<()> {
        std::thread::sleep(Duration::from_millis(850));
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/lab/crew79/probe.py");
        ensure!(
            Command::new("python")
                .arg(script)
                .arg(&lab)
                .arg(count)
                .status()?
                .success(),
            "Gateway probe failed"
        );
        Ok(())
    };
    let v = view(&mut c)?;
    let route = v["traffic"]["ingress"]["routes"][0].clone();
    ensure!(
        route["canary_percent"] == 0 && route["rate_per_second"].is_null(),
        "Reset the fixture before testing"
    );
    let start = json!({"id":3,"op":"startgateway","index":0,"revision":2,"confirm":"crew79","instance":"north"});
    let mut wrong = start.clone();
    wrong["confirm"] = "wrong".into();
    assert!(call(&mut c, wrong).is_err());
    // A busy local port must be reported without stopping its owner. A new
    // confirmation after the port is freed should recover in the same app.
    let occupied = std::net::TcpListener::bind("127.0.0.1:28480")?;
    call(&mut c, start.clone())?;
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let v = view(&mut c)?;
        let g = &v["local_gateway"];
        if g["live"] == false {
            ensure!(
                g["error"].as_str().is_some_and(|s| s.contains("28480")),
                "Expected listener failure: {g}"
            );
            break;
        }
        ensure!(Instant::now() < until, "Expected a port conflict");
        std::thread::sleep(Duration::from_millis(150));
    }
    assert_eq!(occupied.local_addr()?.port(), 28480);
    drop(occupied);
    println!("Owned listener conflict detected. Retrying after release.");
    call(&mut c, start.clone())?;
    assert!(call(&mut c, start).is_err());
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let v = view(&mut c)?;
        let state = &v["local_gateway"];
        ensure!(
            state["live"] == true && Instant::now() < deadline,
            "Gateway not ready: {state}"
        );
        if state["ready"] == true
            && lab
                .join("keys/operator.ingress/north/local-ca.pem")
                .is_file()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    probe("0")?;
    let review = |c: &mut Connections, change: Value| {
        call(
            c,
            json!({"id":4,"op":"reviewtraffic","index":0,"revision":2,"change":change}),
        )
    };
    let commit = |c: &mut Connections, change: Value| -> Result<Value> {
        let plan = review(c, change)?;
        assert!(plan["changed"] == true && plan["review"].is_null());
        assert_ne!(plan["traffic_before"], plan["traffic_after"]);
        let submit = json!({"id":5,"op":"submitfleet","index":0,"revision":4});
        call(c, submit.clone())?;
        assert!(call(c, submit).is_err());
        view(c)
    };
    let generation = view(&mut c)?["traffic"]["certificate_generation"]
        .as_u64()
        .unwrap();
    probe("original")?;
    commit(&mut c, json!({"kind":"rotate"}))?;
    let until = Instant::now() + Duration::from_secs(25);
    while view(&mut c)?["traffic"]["certificate_generation"]
        .as_u64()
        .unwrap()
        <= generation
    {
        ensure!(Instant::now() < until, "Certificate rotation stalled");
        std::thread::sleep(Duration::from_millis(300));
    }
    probe("rotated")?;
    let set = |r: Value| json!({"kind":"set","index":0,"route":r});
    let mut r = route.clone();
    r["host"] = "other.localhost".into();
    assert!(review(&mut c, set(r)).is_err());
    let mut r = route.clone();
    r["canary_percent"] = 25.into();
    let result = commit(&mut c, set(r))?;
    assert_eq!(
        result["traffic"]["ingress"]["routes"][0]["canary_percent"],
        25
    );
    probe("5")?;
    let result = commit(&mut c, json!({"kind":"balance","mode":"adaptive"}))?;
    assert_eq!(result["traffic"]["balance"], "adaptive");
    let mut r = route.clone();
    r["rate_per_second"] = 1.into();
    r["burst"] = 1.into();
    commit(&mut c, set(r))?;
    probe("limit")?;
    commit(&mut c, set(route))?;
    commit(&mut c, json!({"kind":"balance","mode":"round_robin"}))?;
    probe("0")?;
    // Stopping through All remotes must need neither the active view nor
    // network access. Ignore an old connection list revision.
    let list = c.list(45);
    assert_eq!(list["profiles"][0]["listening"], true);
    assert!(
        call(
            &mut c,
            json!({"id":6,"op":"stopgateway","index":0,"revision":1,"confirm":"crew79"})
        )
        .is_err()
    );
    assert!(c.current.is_none());
    call(
        &mut c,
        json!({"id":7,"op":"stopgateway","index":0,"revision":45,"confirm":"crew79"}),
    )?;
    assert!(std::net::TcpListener::bind("127.0.0.1:28480").is_ok());
    Ok(())
}

//! Opt-in tests against isolated SSH targets with a pinned test config.
use super::*;
use std::time::{Duration, Instant};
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

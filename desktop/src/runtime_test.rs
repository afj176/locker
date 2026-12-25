//! Opt-in test against the same CLI and guest as Desktop. No published ports.
use super::*;
use std::{
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

struct Sandbox {
    bridge: Bridge,
    dir: PathBuf,
    name: String,
    owns_project: bool,
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if self.owns_project {
            let _ = self.bridge.cli(&["down", "-p", &self.name]);
        }
        let _ = fs::remove_file(self.dir.join("locker.toml"));
        for file in ["docker-compose.yml", "compose.yaml", ".env", "unused"] {
            let _ = fs::remove_file(self.dir.join(file));
        }
        let _ = fs::remove_dir(&self.dir);
    }
}

impl Sandbox {
    fn action(&mut self, mut payload: Value) -> Result<Value> {
        payload["id"] = json!(5);
        let mut reply: Value = serde_json::from_str(&self.bridge.handle(&payload.to_string()))?;
        if let Some(error) = reply["error"].as_str() {
            bail!("{}", error);
        }
        Ok(reply["result"].take())
    }

    fn traffic(&mut self, target: &str) -> Result<()> {
        let start = Instant::now();
        loop {
            let data = self.request("inspect")?;
            let log = data["instances"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["name"] == "client")
                .unwrap()["log"]
                .as_str()
                .unwrap_or("");
            if log.ends_with(target) {
                return Ok(());
            }
            ensure!(
                start.elapsed() < Duration::from_secs(10),
                "Expected {target:?}, got {log:?}"
            );
            thread::sleep(Duration::from_millis(180));
        }
    }

    fn request(&mut self, op: &str) -> Result<Value> {
        let payload = json!({"id":2,"op":op,"instance":"worker","logs":true});
        let msg: Value = serde_json::from_str(&self.bridge.handle(&payload.to_string()))?;
        if let Some(err) = msg["error"].as_str() {
            bail!("{}", err)
        }
        Ok(msg["result"].clone())
    }

    fn output(&mut self, session: &Value, expected: &str) -> Result<()> {
        let start = Instant::now();
        let mut bytes = Vec::new();
        loop {
            let response = self.action(json!({"op":"termread","revision":session}))?;
            bytes.extend(serde_json::from_value::<Vec<u8>>(
                response["bytes"].clone(),
            )?);
            let text = String::from_utf8_lossy(&bytes);
            if text.contains(expected) {
                return Ok(());
            }
            ensure!(
                response["done"] != true && start.elapsed() < Duration::from_secs(8),
                "Missing {expected} in {text:?}"
            );
            thread::sleep(Duration::from_millis(40));
        }
    }
    fn wait(&mut self, state: &str) -> Result<Value> {
        let start = Instant::now();
        loop {
            let data = self.request("inspect")?;
            let row = &data["instances"][0];
            if row["state"] == state
                && (state != "running" || row["log"].as_str().unwrap_or("").contains("hello"))
            {
                return Ok(row.clone());
            }
            ensure!(
                start.elapsed() < Duration::from_secs(12),
                "Expected {state}, got {row}"
            );
            thread::sleep(Duration::from_millis(200));
        }
    }
}

#[test]
#[ignore = "requires the current Locker CLI, guest and alpine:3.22"]
fn desktop_round_trip() -> Result<()> {
    let mut test = sandbox("desk")?;
    let file = test.dir.join("locker.toml");
    let source = r#"[worker]
image = "alpine:3.22"
command = ["sh", "-c", "echo hello; exec sleep 600"]
restart = "always"
memory_mb = 64
"#;
    fs::write(&file, source)?;
    test.bridge.remember(vec![file.clone()])?;
    let review = test.request("review")?;
    ensure!(
        review["plan"]["project"] == test.name,
        "Unexpected project name"
    );
    ensure!(
        test.request("inspect")?["active"] == false,
        "Unexpected existing project"
    );
    assert_eq!(review["preview"]["changes"][0]["action"], "create");
    fs::write(&file, source.replace("64", "72"))?;
    assert!(
        test.request("apply")
            .unwrap_err()
            .to_string()
            .contains("changed since review")
    );
    assert_eq!(test.request("inspect")?["active"], false);
    test.request("review")?;
    test.owns_project = true;
    test.request("apply")?;
    let first = test.wait("running")?;
    assert_eq!(first["memory_mb"], 72);
    assert!(first["cpu_us"].is_number() && first["memory_bytes"].is_number());
    assert_eq!(
        test.request("refresh")?["preview"]["changes"][0]["action"],
        "keep"
    );
    test.request("stop")?;
    let stopped = test.wait("stopped")?;
    assert!(stopped["pid"].is_null());
    thread::sleep(Duration::from_millis(450));
    assert_eq!(test.request("inspect")?["instances"][0]["state"], "stopped");
    test.request("start")?;
    let second = test.wait("running")?;
    assert_ne!(second["pid"], first["pid"]);
    test.request("restart")?;
    assert_ne!(test.wait("running")?["pid"], second["pid"]);
    test.request("down")?;
    assert_eq!(test.request("inspect")?["active"], false);
    test.owns_project = false;
    Ok(())
}

#[test]
#[ignore = "requires the current Locker CLI, guest and alpine:3.22"]
fn terminal_and_files_follow_one_launch() -> Result<()> {
    let mut test = sandbox("tools")?;
    let file = test.dir.join("locker.toml");
    fs::write(
        &file,
        r#"[worker]
image = "alpine:3.22"
command = ["sh", "-c", "echo hello; exec sleep 600"]
memory_mb = 64
"#,
    )?;
    test.bridge.remember(vec![file])?;
    test.request("review")?;
    ensure!(
        test.request("inspect")?["active"] == false,
        "Existing project"
    );
    test.owns_project = true;
    test.request("apply")?;
    let first = test.wait("running")?;
    let key = &first["tools"];
    ensure!(key.is_string(), "Missing tool socket {first}");
    let files = |path: &str| json!({"op":"files","launch":key,"instance":"worker","value":path});
    let listing = test.action(files("/"))?;
    assert!(
        listing["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "tmp")
    );
    let start = json!({"op":"terminal","instance":"worker","launch":key});
    let id = test.action(start.clone())?;
    let send = |data: &str| json!({"op":"termwrite","revision":id,"value":data});
    test.action(json!({"op":"termwrite","revision":id,"rows":31,"cols":97}))?;
    test.output(&id, "\x1b[6n")?;
    test.action(send("\x1b[1;5R"))?;
    test.action(send(
        "cd /tmp; test -t 0 && stty size; echo $PPID > guest; ln -s /proc link\r",
    ))?;
    test.output(&id, "31 97")?;
    test.action(send("echo \"uid-$(id -u) at $PWD\"; sleep 60\r"))?;
    test.output(&id, "uid-1000 at /tmp")?;
    test.action(send("\u{3}"))?;
    test.action(send("echo $((200 + 871))\r"))?;
    test.output(&id, "1071")?;
    assert!(test.action(files("/tmp/guest"))?["text"].is_string());
    for path in ["/tmp/link/self/status", "/proc/1/environ", "/../etc/passwd"] {
        assert!(test.action(files(path)).is_err());
    }
    test.action(json!({"op":"termclose","revision":id}))?;
    assert!(test.action(send("exit\r")).is_err());
    test.action(start.clone())?;
    test.request("restart")?;
    assert_ne!(test.wait("running")?["tools"], *key);
    assert!(test.action(start).is_err());
    assert!(test.action(files("/")).is_err());
    assert!(test.action(send("exit\r")).is_err());
    Ok(())
}

fn sandbox(prefix: &str) -> Result<Sandbox> {
    let cli = PathBuf::from(env::var_os("LOCKER_TEST_CLI").context("Set LOCKER_TEST_CLI")?)
        .canonicalize()?;
    let name = format!(
        "{prefix}{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros()
    );
    let dir = env::temp_dir().join(&name);
    fs::create_dir(&dir)?;
    let bridge = Bridge {
        remote: Default::default(),
        cli,
        history: dir.join("unused"),
        paths: vec![],
        catalog: Value::Null,
        selected: None,
        review: None,
        live: Value::Null,
        terminal: None,
    };
    Ok(Sandbox {
        bridge,
        dir,
        name,
        owns_project: false,
    })
}

#[test]
#[ignore = "requires the current Locker CLI, guest and alpine:3.22"]
fn workspace_with_compose_and_native_projects() -> Result<()> {
    let mut test = sandbox("compose")?;
    let mut native = sandbox("native")?;
    let file = test.dir.join("docker-compose.yml");
    let env = test.dir.join(".env");
    let toml = native.dir.join("locker.toml");
    fs::write(
        &toml,
        "[worker]\nimage='alpine:3.22'\ncommand=['sleep','300']\n",
    )?;
    fs::write(
        &file,
        r#"services:
  server:
    image: alpine:3.22
    environment:
      PRIVATE_VALUE: ${LOCKER_WORKSPACE_TEST}
    command: ["sh", "-c", "echo ready > /data/msg; while true; do nc -l -p 8081 < /data/msg; done"]
    volumes: ["notes:/data"]
    networks: [mail]
  client:
    image: alpine:3.22
    command: ["sh", "-c", "while true; do nc -w 1 server 8081 2>/dev/null | grep -x ready || echo blocked; sleep 0.25; done"]
    networks: [mail]
volumes:
  notes: {}
networks:
  mail: {internal: true}
"#,
    )?;
    fs::write(&env, "LOCKER_WORKSPACE_TEST=before\n")?;
    test.bridge.remember(vec![toml, file])?;
    test.request("review")?;
    assert_eq!(test.request("inspect")?["active"], false);
    native.owns_project = true;
    test.request("apply")?;
    assert_eq!(test.request("inspect")?["project"], native.name);
    test.action(json!({"op":"select","index":1}))?;
    assert!(test.request("apply").is_err());
    let review = test.request("review")?;
    assert_eq!(review["plan"]["project"], test.name);
    assert!(!review.to_string().contains("before"));
    assert_eq!(test.request("inspect")?["active"], false);
    fs::write(&env, "LOCKER_WORKSPACE_TEST=after\n")?;
    assert!(
        test.request("apply")
            .unwrap_err()
            .to_string()
            .contains("changed since review")
    );
    test.request("review")?;
    test.owns_project = true;
    test.request("apply")?;
    test.traffic("ready\n")?;
    let data = test.request("catalog")?;
    let compose = test.name.clone();
    let index = |data: &Value, key: &str| {
        data[key]
            .as_array()
            .unwrap()
            .iter()
            .position(|p| p["project"] == compose)
            .unwrap()
    };
    let p = index(&data, "projects");
    let v = index(&data, "volumes");
    assert!(
        data["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["project"] == native.name && p["active"] == true)
    );
    let image = data["images"]
        .as_array()
        .unwrap()
        .iter()
        .position(|i| i["name"] == "docker.io/library/alpine:3.22")
        .unwrap();
    assert_eq!(data["images"][image]["busy"], true);
    assert!(
        test.action(json!({"op":"untag","index":image,"revision":2}))
            .is_err()
    );
    let target = format!("{}/notes", test.name);
    let delete = json!({"op":"removevolume","index":v,"value":target,"revision":2});
    assert!(
        test.action(delete)
            .unwrap_err()
            .to_string()
            .contains("stop the project")
    );
    let pause = json!({"op":"pausebridge","index":p,"revision":2,"value":"mail"});
    test.action(pause.clone())?;
    test.traffic("blocked\nblocked\n")?;
    assert!(test.action(pause).is_err());
    let data = test.request("catalog")?;
    assert_eq!(data["projects"][p]["paused"], json!(["mail"]));
    test.action(json!({"op":"resumebridge","index":p,"revision":2,"value":"mail"}))?;
    test.traffic("ready\nready\n")?;
    test.request("inspect")?;
    test.action(json!({"op":"stop","instance":"server"}))?;
    test.action(json!({"op":"stop","instance":"client"}))?;
    let data = test.request("catalog")?;
    let v = index(&data, "volumes");
    assert!(
        test.action(json!({"op":"removevolume","index":v,"value":target,"revision":2}))
            .unwrap_err()
            .to_string()
            .contains("stop the project")
    );
    test.request("down")?;
    test.owns_project = false;
    let data = test.request("catalog")?;
    let v = index(&data, "volumes");
    let delete = json!({"op":"removevolume","index":v,"value":target,"revision":2});
    test.action(delete)?;
    test.request("catalog")?;
    test.action(json!({"op":"createvolume","project":test.name,"value":"notes","revision":2}))?;
    let data = test.request("catalog")?;
    let new_index = index(&data, "volumes");
    assert_eq!(data["volumes"][new_index]["name"], "notes");
    test.action(json!({"op":"removevolume","index":new_index,"value":target,"revision":2}))?;
    test.action(json!({"op":"forget","index":1}))?;
    let data = test.request("catalog")?;
    let pos = data["projects"]
        .as_array()
        .unwrap()
        .iter()
        .position(|p| p["project"] == native.name)
        .unwrap();
    test.action(json!({"op":"attach","index":pos,"revision":2}))?;
    assert_eq!(test.request("inspect")?["project"], native.name);
    assert!(test.request("review").is_err());
    test.request("down")?;
    native.owns_project = false;
    Ok(())
}

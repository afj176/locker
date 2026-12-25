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
        let _ = fs::remove_dir(&self.dir);
    }
}

impl Sandbox {
    fn request(&mut self, op: &str) -> Result<Value> {
        let payload = json!({"id":2,"op":op,"instance":"worker","logs":true});
        let msg: Value = serde_json::from_str(&self.bridge.handle(&payload.to_string()))?;
        if let Some(err) = msg["error"].as_str() {
            bail!("{}", err)
        }
        Ok(msg["result"].clone())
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
    let cli = PathBuf::from(env::var_os("LOCKER_TEST_CLI").context("Set LOCKER_TEST_CLI")?)
        .canonicalize()?;
    let name = format!(
        "desk{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis()
    );
    let dir = env::temp_dir().join(&name);
    fs::create_dir(&dir)?;
    let file = dir.join("locker.toml");
    let bridge = Bridge {
        cli,
        history: dir.join("unused"),
        paths: vec![file.clone()],
        selected: None,
        review: None,
        live: Value::Null,
    };
    let mut test = Sandbox {
        bridge,
        dir,
        name,
        owns_project: false,
    };
    let source = r#"[worker]
image = "alpine:3.22"
command = ["sh", "-c", "echo hello; exec sleep 600"]
restart = "always"
memory_mb = 64
"#;
    fs::write(&file, source)?;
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

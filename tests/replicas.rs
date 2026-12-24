//! End-to-end checks through Windows loopback. Use only disposable projects.
#![cfg(windows)]
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};
const FILE: &str = include_str!("../examples/crew/locker.toml");
const WORKER: &str = include_str!("../examples/crew/worker.py");

struct App {
    dir: tempfile::TempDir,
    name: String,
    port: u16,
}
impl App {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        // Only this disposable fixture can be asked to exit or fail probes.
        let worker=WORKER.replace("class Handler", "sick = False\nclass Handler").replace(
            "        if self.path not in",r#"        global sick
        if self.path == "/sick":
            sick = True
        if self.path == "/health" and (sick or (worker == "crew-2" and release == "bad")):
            self.send_error(503)
            return
        if self.path not in"#).replace(r#"("/", "/health", "/slow")"#,r#"("/", "/health", "/slow", "/exit", "/sick")"#)
        .replace("        self.wfile.write(body)\n","        self.wfile.write(body)\n        if self.path == '/exit':\n            self.wfile.flush()\n            os._exit(17)\n");
        fs::write(dir.path().join("worker.py"), worker).unwrap();
        Self {
            dir,
            name: format!("roll-test-{port}"),
            port,
        }
    }

    fn write(&self, count: u16, release: &str) {
        let mut file = FILE
            .replace("8085:", &format!("{}:", self.port))
            .replace("replicas = 3", &format!("replicas = {count}"))
            .replace("\"blue\"", &format!("\"{release}\""))
            .replace("interval = \"2s\"", "interval = \"750ms\"");
        // A real internal consumer exercises service discovery and the virtual
        // endpoint, without a published port of its own.
        file.push_str(
            r#"
[audit]
image="python:3.13-alpine"
read_only=true
wait_healthy=["crew"]
command=["python","-B","-u","-c",'''
import http.client, json, time
for i in range(6):
    c=http.client.HTTPConnection("crew",8000,timeout=2)
    c.request("GET","/")
    print(json.load(c.getresponse())["worker"])
    c.close()
time.sleep(300)
''']
"#,
        );
        fs::write(self.dir.path().join("locker.toml"), file).unwrap();
    }
    fn invoke(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_locker"))
            .current_dir(self.dir.path())
            .args(args)
            .args(["-p", &self.name])
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let output = self.invoke(args);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
    fn status(&self) -> BTreeMap<String, (String, String, u32)> {
        self.ok(&["ps"])
            .lines()
            .skip(1)
            .map(|l| {
                let row: Vec<_> = l.split_whitespace().collect();
                (
                    row[0].to_owned(),
                    (
                        row[1].to_owned(),
                        row[2].to_owned(),
                        row[3].parse().unwrap(),
                    ),
                )
            })
            .collect()
    }
    fn request(&self, path: &str) -> TcpStream {
        let mut socket = TcpStream::connect_timeout(
            &(Ipv4Addr::LOCALHOST, self.port).into(),
            Duration::from_secs(1),
        )
        .expect("connection failed");
        socket
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        write!(
            socket,
            "GET {path} HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        socket
    }
    fn get(&self, path: &str) -> Value {
        let mut wire = vec![];
        self.request(path).read_to_end(&mut wire).unwrap();
        parse(&wire)
    }
    fn check_rotation(&self, n: u16, release: &str) {
        let mut counts = BTreeMap::new();
        for _ in 0..2 * n {
            let item = self.get("/");
            assert_eq!(item["release"], release);
            *counts
                .entry(item["worker"].as_str().unwrap().to_string())
                .or_insert(0) += 1;
        }
        for i in 1..=n {
            assert_eq!(counts[&format!("crew-{i}")], 2);
        }
        println!("Windows rotation: {counts:?}");
    }
    fn recovery(&self, path: &str) {
        let before = self.status();
        let item = self.get(path);
        let member = item["worker"].as_str().unwrap();
        let start = Instant::now();
        let mut requests = 0;
        loop {
            for _ in 0..5 {
                assert_eq!(self.get("/")["release"], "blue");
                requests += 1;
                thread::sleep(Duration::from_millis(15));
            }
            let after = self.status();
            for (n, row) in &before {
                if n != member {
                    assert_eq!(after[n], *row, "unexpected restart of {n}");
                }
            }
            if after[member].0 != before[member].0 && after[member].1 == "healthy" {
                assert_eq!(after[member].2, before[member].2 + 1);
                println!(
                    "Recovered {member} after {path}, {} -> {}, {} ms, {requests} successful requests",
                    before[member].0,
                    after[member].0,
                    start.elapsed().as_millis()
                );
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(16),
                "did not recover {member}: {after:?}"
            );
        }
        self.check_rotation(3, "blue");
    }
    fn rollout(&self, release: &str, success: bool) -> Value {
        self.write(3, release);
        let start = Instant::now();
        let mut seen = BTreeMap::<String, usize>::new();
        let mut transitions = vec![];
        let mut attempts = 0usize;
        let mut max_ms = 0;
        let result = thread::scope(|scope| {
            let handle = scope.spawn(|| self.invoke(&["up", "--pull", "never"]));
            while !handle.is_finished() || seen.values().sum::<usize>() < 10 {
                attempts += 1;
                let t = Instant::now();
                let row = self.get("/");
                max_ms = max_ms.max(t.elapsed().as_millis());
                assert!(t.elapsed() < Duration::from_secs(1), "stalled response");
                let key = row["release"].as_str().unwrap();
                *seen.entry(key.to_string()).or_default() += 1;
                let worker = row["worker"].as_str().unwrap();
                if key == release && !transitions.contains(&worker.to_string()) {
                    transitions.push(worker.to_string());
                }
                thread::sleep(Duration::from_millis(12));
            }
            handle.join().unwrap()
        });
        assert_eq!(result.status.success(), success, "{result:?}");
        if !success {
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("Restored"),
                "{result:?}"
            );
            assert_eq!(transitions, ["crew-1"]);
        } else {
            let log = String::from_utf8(result.stdout).unwrap();
            assert!(
                log.contains("roll") && log.matches("ready").count() == 3,
                "{log}"
            );
        }
        assert!(
            seen.contains_key("blue") && seen.contains_key(release),
            "{seen:?}"
        );
        let report = json!({"target":release,"committed":success,"durationMs":start.elapsed().as_millis(),"responses":seen,"observedNewMembers":transitions,"requests":attempts,"maxResponseMs":max_ms,"failedRequests":attempts-seen.values().sum::<usize>()});
        println!("Rollout {report}");
        report
    }
}
impl Drop for App {
    fn drop(&mut self) {
        let _ = self.invoke(&["down"]);
    }
}
fn parse(bytes: &[u8]) -> Value {
    let wire = std::str::from_utf8(bytes).unwrap();
    assert!(wire.starts_with("HTTP/1.0 200"), "{wire}");
    serde_json::from_str(wire.split_once("\r\n\r\n").unwrap().1).unwrap()
}
#[test]
#[ignore = "requires deployed Locker WSL with python:3.13-alpine cached"]
fn balanced_recovery_scaling_and_rolling_updates_under_traffic() {
    let app = App::new();
    let up = ["up", "--pull", "never"];
    app.write(3, "blue");
    app.ok(&up);
    let initial = app.status();
    assert_eq!(initial.len(), 4);
    let combined = app.ok(&["logs", "crew"]);
    for i in 1..=3 {
        assert!(combined.contains(&format!("crew-{i} reporting")));
    }
    app.check_rotation(3, "blue");
    let logs = app.ok(&["logs", "audit"]);
    assert_eq!(
        logs.lines().collect::<Vec<_>>(),
        ["crew-1", "crew-2", "crew-3", "crew-1", "crew-2", "crew-3"]
    );
    assert!(app.ok(&up).contains("unchanged"));
    assert_eq!(app.status(), initial);
    for n in [4, 3] {
        app.write(n, "blue");
        assert!(app.ok(&["preview", "--pull", "never"]).contains("scale"));
        assert!(app.ok(&up).contains("scale"));
        app.check_rotation(n, "blue");
        let current = app.status();
        assert_eq!(current.len(), n as usize + 1);
        for (name, row) in &initial {
            assert_eq!(current[name], *row);
        }
    }
    app.recovery("/exit");
    app.recovery("/sick");
    let before = app.status();
    app.rollout("bad", false);
    assert_eq!(app.status(), before);
    app.check_rotation(3, "blue");
    let mut slow = app.request("/slow");
    let mut wire = Vec::new();
    while !wire.ends_with(b"\r\n\r\n{") {
        let mut byte = [0];
        slow.read_exact(&mut byte).unwrap();
        wire.push(byte[0]);
        assert!(wire.len() < 4096);
    }
    let slow_response = thread::spawn(move || {
        slow.read_to_end(&mut wire).unwrap();
        parse(&wire)
    });
    let deployment = app.rollout("green", true);
    assert_eq!(slow_response.join().unwrap()["release"], "blue");
    assert!(
        deployment["durationMs"].as_u64().unwrap() >= 3500,
        "up returned before the old connection drained"
    );
    println!("Four-second request completed on blue while new connections moved to green");
    app.check_rotation(3, "green");
    let after = app.status();
    assert_eq!(after["audit"], initial["audit"]);
    for i in 1..=3 {
        let name = format!("crew-{i}");
        assert_ne!(after[&name].0, before[&name].0);
        assert_eq!(after[&name].1, "healthy");
    }
    assert!(app.ok(&up).contains("unchanged"));
    assert_eq!(app.status(), after);
}

#[test]
#[ignore = "requires deployed Locker WSL with python:3.13-alpine cached"]
fn native_build_runs_once_and_reuses_its_tag_across_replicas() {
    let app = App::new();
    let manifest = app.dir.path().join("locker.toml");
    let context = app.dir.path().join("site");
    fs::create_dir(&context).unwrap();
    fs::write(context.join("worker.py"), WORKER).unwrap();
    let file = format!(
        r#"[api]
ports=["{}:8000"]
replicas=2
rolling=true
env={{RELEASE="v1"}}

[api.build]
from="python:3.13-alpine"
context="site"
workdir="/srv"
steps=[{{copy="worker.py"}}]
command=["python","-B","worker.py"]
"#,
        app.port
    );
    fs::write(&manifest, &file).unwrap();
    let up = ["up", "--pull", "never"];
    let log = app.ok(&["up", "--pull", "never", "--no-cache"]);
    assert_eq!(log.matches("[main]").count(), 1, "{log}");
    assert_eq!(app.get("/")["worker"], "api-1");
    assert_eq!(app.get("/")["worker"], "api-2");
    let before = app.status();
    let repeat = app.ok(&up);
    assert_eq!(repeat.matches("cached").count(), 1);
    assert!(repeat.contains("unchanged"));
    assert_eq!(app.status(), before);
    fs::write(&manifest, file.replace("replicas=2", "replicas=1")).unwrap();
    app.ok(&up);
    assert_eq!(app.status()["api-1"], before["api-1"]);
    assert_eq!(app.status().len(), 1);
    fs::write(
        context.join("worker.py"),
        WORKER.replace("os.environ[\"RELEASE\"]", "'v2'"),
    )
    .unwrap();
    let output = app.ok(&up);
    assert!(
        output.contains("roll") && output.matches("built").count() == 1,
        "{output}"
    );
    assert_eq!(app.get("/")["release"], "v2");
}

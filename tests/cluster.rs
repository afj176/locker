//! Live SSH test is opt-in. It never shuts down or reconfigures a host.
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    net::TcpStream,
    path::Path,
    process::{Command, Output},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

const CLI: &str = env!("CARGO_BIN_EXE_locker");
const FLEET: &str = include_str!("../examples/fleet/locker.toml");

fn success(out: Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn offline_plan_reports_placement_without_contacting_hosts_or_printing_values() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("locker.toml"), FLEET).unwrap();
    let text = success(
        Command::new(CLI)
            .current_dir(tmp.path())
            .args(["plan", "-p", "fleet", "--json"])
            .output()
            .unwrap(),
    );
    let plan: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(plan["replicas"][1]["node"], "crew2");
    assert_eq!(plan["replicas"][2]["ports"][0], 8096);
    assert!(!text.contains("blue") && !text.contains("httpd"));
}

struct Project<'a> {
    name: String,
    dir: &'a Path,
}
impl Project<'_> {
    fn run(&self, op: &str) -> Output {
        Command::new(CLI)
            .current_dir(self.dir)
            .args([op, "-p", &self.name])
            .output()
            .unwrap()
    }
    fn change(&self, text: &str) {
        fs::write(self.dir.join("locker.toml"), text).unwrap();
    }
}

fn get() -> String {
    let mut socket = TcpStream::connect(("127.0.0.1", 8096)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    socket
        .write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.") && response.lines().next().unwrap().contains("200"));
    response.split_once("\r\n\r\n").unwrap().1.trim().into()
}

fn assert_fleet(color: &str) {
    let bodies: BTreeSet<_> = (1..=3).map(|_| get()).collect();
    let expected = (1..=3)
        .map(|i| format!("{color} crew{i} web-{i}"))
        .collect();
    assert_eq!(bodies, expected);
}

#[test]
#[ignore = "requires three prepared Linux SSH hosts crew1, crew2, crew3 and free loopback TCP 8096"]
fn live_cluster_rolling_update_and_rollback() {
    let tmp = tempfile::tempdir().unwrap();
    let p = Project {
        name: format!("fleet-test-{}", std::process::id()),
        dir: tmp.path(),
    };
    p.change(FLEET);
    success(p.run("up"));
    let result = std::panic::catch_unwind(|| {
        assert_fleet("blue");
        assert_eq!(success(p.run("up")).matches("keep").count(), 3);
        let green = FLEET.replace("blue", "green");
        p.change(&green);
        assert_eq!(success(p.run("preview")).matches("roll").count(), 3);
        let running = AtomicBool::new(true);
        thread::scope(|scope| {
            let traffic = scope.spawn(|| {
                let mut count = 0;
                while running.load(Ordering::Relaxed) {
                    let body = get();
                    assert!(body.starts_with("blue ") || body.starts_with("green "));
                    count += 1;
                    thread::sleep(Duration::from_millis(35));
                }
                count
            });
            let result = p.run("up");
            running.store(false, Ordering::Relaxed);
            success(result);
            let count = traffic.join().unwrap();
            assert!(count > 0);
            eprintln!("Rollout passed {count} HTTP probes");
        });
        assert_fleet("green");
        let bad = green.replace("green", "broken").replace(
            "wget -qO-",
            r#"test "$LOCKER_REPLICA" != 2 || exit 1; wget -qO-"#,
        );
        p.change(&bad);
        let rejected = p.run("up");
        assert!(!rejected.status.success());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("unhealthy"));
        assert_fleet("green");
        p.change(&green.replace("replicas = 3", "replicas = 4"));
        assert_eq!(success(p.run("up")).matches("keep").count(), 3);
        assert_eq!(success(p.run("ps")).matches("ready").count(), 4);
    });
    success(p.run("down"));
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}

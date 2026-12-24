//! Opt-in tests for an isolated local Linux engine. The Docker CLI is used
//! as an independent observer and to clean up the test's own retained volume.
use std::{
    fs,
    process::{Command, Output},
    thread,
    time::Duration,
};

struct Sandbox {
    dir: tempfile::TempDir,
    name: String,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let suffix = dir
            .path()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        Self {
            dir,
            name: format!("locker-test-{suffix}"),
        }
    }
    fn write(&self, file: &str, value: &str) {
        fs::write(self.dir.path().join(file), value).unwrap();
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_locker"))
            .current_dir(self.dir.path())
            .args(["-p", &self.name])
            .args(args)
            .env_remove("COMPOSE_FILE")
            .output()
            .unwrap()
    }
    fn success(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
    fn volume(&self) -> String {
        format!("locker_{}_data", self.name)
    }
    fn owns_volume(&self) -> bool {
        let inspect = Command::new("docker")
            .args([
                "volume",
                "inspect",
                "--format",
                r#"{{index .Labels "io.locker.project"}}"#,
                &self.volume(),
            ])
            .output()
            .unwrap();
        inspect.status.success() && String::from_utf8_lossy(&inspect.stdout).trim() == self.name
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = self.run(&["down"]);
        if self.owns_volume() {
            let _ = Command::new("docker")
                .args(["volume", "rm", &self.volume()])
                .output();
        }
    }
}

#[test]
#[ignore = "uses a local engine, nginx:alpine and busybox:1.37"]
fn native_dependencies_dns_volume_reuse_and_rollback() {
    let sandbox = Sandbox::new();
    let config = r#"
        [web]
        image = "nginx:alpine"
        volumes = ["data:/crew"]
        [probe]
        image = "busybox:1.37"
        after = ["web"]
        env = { GREETING = "hello-locker" }
        command = ["sh", "-c", "until wget -q -O /dev/null http://web; do sleep 1; done; echo $GREETING; exec tail -f /dev/null"]
    "#;
    sandbox.write("locker.toml", config);
    sandbox.success(&["up"]);
    let mut reached = false;
    for _ in 0..20 {
        if sandbox.success(&["logs", "probe"]).contains("hello-locker") {
            reached = true;
            break;
        }
        thread::sleep(Duration::from_millis(300));
    }
    assert!(
        reached,
        "the probe could not reach web on the project network"
    );
    sandbox.success(&["up"]);
    assert_eq!(sandbox.success(&["ps"]).matches("running").count(), 2);

    // Fail after starting a new dependency. Both new containers must go,
    // while pre-existing web and probe keep running.
    sandbox.write(
        "locker.toml",
        &format!(
            r#"{config}
        [worker]
        image = "nginx:alpine"
        [broken]
        image = "busybox:1.37"
        command = ["/there-is-no-such-executable"]
        after = ["worker"]
    "#
        ),
    );
    let failed = sandbox.run(&["up"]);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("rolling back"));
    let ps = sandbox.success(&["ps"]);
    assert_eq!(ps.lines().count(), 3, "{ps}");
    assert!(ps.contains("web") && ps.contains("probe"));
    sandbox.success(&["down"]);
    assert!(sandbox.owns_volume());
    assert_eq!(sandbox.success(&["ps"]).lines().count(), 1);
}

#[test]
#[ignore = "uses Docker Compose and nginx:alpine"]
fn existing_compose_project() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "compose.yaml",
        "services:\n  web:\n    image: nginx:alpine\n",
    );
    assert_eq!(sandbox.success(&["plan"]).trim(), "web");
    sandbox.success(&["up"]);
    assert!(sandbox.success(&["ps"]).contains("nginx:alpine"));
    sandbox.success(&["down"]);
    assert!(!sandbox.success(&["ps"]).contains("nginx:alpine"));
}

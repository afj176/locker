//! Opt-in end-to-end image checks. Public image pulls may use Docker Hub quota.
use std::process::{Command, Output};

fn locker(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_locker"))
        .args(args)
        .output()
        .unwrap()
}
fn success(args: &[&str]) -> String {
    let out = locker(args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
#[ignore = "contacts Docker Hub and caches the official Alpine image"]
fn pulls_verifies_and_runs_by_both_digests_offline() {
    let report = success(&["pull", "alpine:3.22"]);
    assert_eq!(
        report,
        success(&["verify", "docker.io/library/alpine:3.22"])
    );
    let digests: Vec<_> = report
        .split_whitespace()
        .filter(|s| s.starts_with("sha256:"))
        .collect();
    assert_eq!(digests.len(), 2);
    for digest in digests {
        let version = success(&[
            "run",
            "--pull",
            "never",
            &format!("alpine@{digest}"),
            "cat",
            "/etc/alpine-release",
        ]);
        assert!(version.trim().starts_with("3.22."));
    }
    assert!(success(&["images"]).contains("docker.io/library/alpine:3.22"));
    let miss = locker(&[
        "run",
        "--pull",
        "never",
        "locker-uncached-test:absent",
        "true",
    ]);
    assert_eq!(miss.status.code(), Some(125));
    assert!(String::from_utf8_lossy(&miss.stderr).contains("not cached"));
}

#[test]
#[ignore = "uses official hello-world and Python Alpine images"]
fn image_defaults_and_multilayer_execution() {
    assert!(success(&["run", "hello-world"]).contains("Hello from Docker!"));
    let script = r#"import os,sys
assert sys.version_info[:2] == (3,13)
assert os.getenv("PYTHON_VERSION") == sys.version.split()[0]
assert os.getpid() == 2 and os.getuid() == 1000
assert not os.path.exists("/mnt/c")
print("ok")"#;
    assert_eq!(
        success(&["run", "python:3.13-alpine", "python", "-c", script]).trim(),
        "ok"
    );
    assert_eq!(
        locker(&[
            "run",
            "--pull",
            "never",
            "python:3.13-alpine",
            "python",
            "-c",
            "exit(37)"
        ])
        .status
        .code(),
        Some(37)
    );
}

#[test]
#[ignore = "uses the Redis Alpine image to exercise its entrypoint without starting a server"]
fn entrypoint_preserves_working_directory_and_arguments() {
    let result = success(&[
        "run",
        "redis:7-alpine",
        "sh",
        "-ec",
        r#"test "$PWD" = /data && test -n "$REDIS_VERSION" && redis-server --version"#,
    ]);
    assert!(result.contains("Redis server v=7."));
}

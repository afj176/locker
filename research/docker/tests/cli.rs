use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn locker(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_locker"))
        .current_dir(dir)
        .env_remove("COMPOSE_FILE")
        .env("DOCKER_HOST", "tcp://localhost:1")
        .args(args)
        .output()
        .unwrap()
}
fn ok(out: Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn init_is_exclusive_and_dry_run_never_writes() {
    let d = tempfile::tempdir().unwrap();
    ok(locker(d.path(), &["init", "--dry-run"]));
    let file = d.path().join("locker.toml");
    assert!(!file.exists());
    ok(locker(d.path(), &["init"]));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        include_str!("../../../examples/hello/locker.toml")
    );
    fs::write(&file, "# keep me").unwrap();
    assert!(!locker(d.path(), &["init"]).status.success());
    assert_eq!(fs::read_to_string(&file).unwrap(), "# keep me");
}

#[test]
fn native_plan_is_offline_stable_and_redacted() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("locker.toml"),
        r#"
        [web]
        image='nginx:alpine'
        ports=['8080:80']
        command=['private-command']
        env={ TOKEN='private-value' }
        after=['db']
        [db]
        image='redis'
    "#,
    )
    .unwrap();
    let plan = ok(locker(d.path(), &["plan", "--json", "-p", "demo"]));
    assert!(!plan.contains("private"));
    let parsed: serde_json::Value = serde_json::from_str(&plan).unwrap();
    assert_eq!(parsed["project"], "demo");
    assert_eq!(parsed["steps"][0][0]["name"], "db");
    assert_eq!(parsed["steps"][1][0]["env_keys"][0], "TOKEN");
    let preview = ok(locker(d.path(), &["up", "--dry-run", "-p", "demo"]));
    assert!(preview.contains("127.0.0.1:8080 -> 80/tcp"));
    assert!(!preview.contains("private"));
}

#[test]
fn discovers_compose_and_requires_explicit_swarm_target() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("compose.yaml"), "services: {}").unwrap();
    assert_eq!(
        ok(locker(d.path(), &["--dry-run", "up"])).trim(),
        "docker compose up --detach"
    );
    assert!(
        !locker(d.path(), &["--swarm", "--dry-run", "down"])
            .status
            .success()
    );
    assert!(
        !locker(d.path(), &["--swarm", "-p", "test", "--dry-run", "up"])
            .status
            .success()
    );
    let preview = ok(locker(
        d.path(),
        &[
            "-f",
            "compose.yaml",
            "--swarm",
            "--dry-run",
            "-p",
            "demo",
            "up",
        ],
    ));
    assert_eq!(
        preview.trim(),
        "docker stack deploy --compose-file compose.yaml demo"
    );
}

#[test]
fn mixed_inputs_and_bad_files_fail_before_engine_contact() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("compose.yaml"), "services: {}").unwrap();
    fs::write(
        d.path().join("locker.toml"),
        "[app]\nimage='test'\nports=['65536:80']",
    )
    .unwrap();
    let failure = locker(d.path(), &["up", "-p", "demo"]);
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("HOST:CONTAINER"));
    for args in [
        vec!["-f", "locker.toml", "-f", "compose.yaml", "--dry-run", "up"],
        vec![
            "--swarm",
            "-p",
            "test",
            "-f",
            "locker.toml",
            "--dry-run",
            "up",
        ],
        vec!["--dry-run", "up", "-f", "missing.yml"],
    ] {
        assert!(!locker(d.path(), &args).status.success());
    }
}

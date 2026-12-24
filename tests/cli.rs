use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn locker(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_locker"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn init_never_overwrites_a_project() {
    let dir = tempfile::tempdir().unwrap();
    assert!(locker(dir.path(), &["init"]).status.success());
    let file = dir.path().join("locker.toml");
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        include_str!("../examples/hello/locker.toml")
    );
    fs::write(&file, "# keep").unwrap();
    assert!(!locker(dir.path(), &["init"]).status.success());
    assert_eq!(fs::read_to_string(file).unwrap(), "# keep");
}

#[test]
fn plan_is_offline_and_omits_secrets() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("locker.toml"),
        r#"
        [app]
        image = "test"
        env = { KEY = "private" }
        command = ["private"]
        after = ["db"]
        [db]
        image = "db"
    "#,
    )
    .unwrap();
    let result = locker(dir.path(), &["plan", "--json", "-p", "test"]);
    assert!(result.status.success());
    assert!(!String::from_utf8_lossy(&result.stdout).contains("private"));
    let plan: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(plan["steps"][0][0]["name"], "db");
    assert_eq!(plan["steps"][1][0]["env_keys"][0], "KEY");
}

#[test]
fn compose_and_stack_previews_are_native() {
    for (file, count) in [
        ("examples/compose/compose.yaml", 1),
        ("examples/swarm/stack.yml", 2),
    ] {
        let out = locker(
            Path::new(env!("CARGO_MANIFEST_DIR")),
            &["plan", "-f", file, "--json"],
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let plan: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(plan["steps"][0].as_array().unwrap().len(), count);
    }
}

#[test]
fn refuses_invalid_runs_before_launching() {
    for args in [
        vec!["run"],
        vec!["run", "--builtin"],
        vec!["run", "--hostname", "bad/name", "echo"],
    ] {
        assert!(!locker(Path::new("."), &args).status.success());
    }
}

#[test]
fn project_limits_and_input_files_are_validated_before_launch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("locker.toml");
    let plan = || locker(dir.path(), &["plan", "--json", "-p", "demo"]);
    for bad in [
        "memory_mb=0",
        "pids=2",
        "cpus=nan",
        "cpus=0.0",
        "files=['../token']",
        "files=['.env']",
        "files=['a/b']",
        "volumes=['state:/proc/sys']",
        "volumes=['a:/data','b:/data/dir']",
        "volumes=['cfg:/etc/hosts']",
    ] {
        fs::write(&path, format!("[app]\nimage='test'\n{bad}")).unwrap();
        assert!(!plan().status.success(), "{bad}");
    }
    fs::write(
        &path,
        "[app]\nimage='test'\nmemory_mb=64\ncpus=0.5\npids=24\nfiles=['server.py']",
    )
    .unwrap();
    let result = plan();
    assert!(result.status.success());
    let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["steps"][0][0]["memory_mb"], 64);
    assert_eq!(value["steps"][0][0]["files"][0], "server.py");
    let missing = locker(dir.path(), &["up", "-p", "demo"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("server.py"));
}

#[cfg(windows)]
#[test]
fn up_rejects_a_windows_port_not_owned_by_the_project() {
    let occupied = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = occupied.local_addr().unwrap().port();
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("locker.toml"),
        format!("[web]\nimage='test'\nports=['{port}:8000']"),
    )
    .unwrap();
    let result = locker(dir.path(), &["up", "-p", "port-check", "--pull", "never"]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("Windows port"));
}

#[test]
fn compose_plan_reports_checks_and_policies_without_leaking_probe_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("docker-compose.yaml");
    fs::write(
        &file,
        r#"
name: demo
services:
  cache:
    image: redis:7-alpine
    healthcheck:
      test: "redis-cli -a example-secret ping"
      interval: 500ms
    restart: unless-stopped
  web:
    image: alpine:3.22
    depends_on:
      cache:
        condition: service_healthy
    command: "sleep 5"
    restart: on-failure:3
    mem_limit: 32m
    cpus: "0.25"
    pids_limit: 15
"#,
    )
    .unwrap();
    let result = locker(dir.path(), &["plan", "--json"]);
    assert!(result.status.success(), "{result:?}");
    assert!(!String::from_utf8_lossy(&result.stdout).contains("example-secret"));
    let plan: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(plan["project"], "demo");
    assert_eq!(plan["steps"][0][0]["healthcheck"], true);
    let web = &plan["steps"][1][0];
    assert_eq!(web["restart"], "on-failure:3");
    assert_eq!(web["wait_healthy"][0], "cache");
    assert_eq!(web["memory_mb"], 32);
    assert_eq!(web["cpus"], 0.25);
    for extra in [
        "restart: sometimes",
        "build: ../outside",
        "healthcheck: {test: [CMD, echo], retries: 0}",
        "healthcheck: {test: echo, timeout: -1s}",
        "depends_on: {db: {condition: service_healthy}}",
    ] {
        fs::write(
            &file,
            format!("services:\n  db:\n    image: redis\n  web:\n    image: alpine\n    {extra}\n"),
        )
        .unwrap();
        assert!(
            !locker(dir.path(), &["plan", "-p", "demo"]).status.success(),
            "{extra}"
        );
    }
}

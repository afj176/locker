//! Phase 4.5 fixtures use project-local inputs and only previously cached images.
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_locker"))
        .current_dir(dir)
        .args(args)
        .env("LOCKER_TEST_PORT_OVERRIDE", "18434")
        .output()
        .unwrap()
}

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn compose_environment_and_paths_are_resolved_before_wsl() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let compose = dir.join("compose.yaml");
    fs::write(
        dir.join(".env"),
        "VAR_A=alpine\nTAG=3.22\nIMAGE=\"${VAR_A}:$TAG\"\nLOCKER_TEST_PORT_OVERRIDE=1234\n",
    )
    .unwrap();
    fs::write(dir.join("site.env"), "SECRET=redacted-probe\n").unwrap();
    fs::write(
        &compose,
        r#"
name: env-check
services:
  web:
    image: "${IMAGE:?must provide IMAGE}"
    env_file: ./site.env
    environment:
      LABEL: "${LABEL:-hello}"
    ports: ["${LOCKER_TEST_PORT_OVERRIDE}:${PRIVATE:-8000}"]
    networks: [outer]
    volumes: ["./site.env:/app/config:ro"]
networks:
  outer: {}
"#,
    )
    .unwrap();
    let output = success(cli(dir, &["plan", "--json"]));
    let plan: serde_json::Value = serde_json::from_str(&output).unwrap();
    let web = &plan["steps"][0][0];
    assert_eq!(web["image"], "alpine:3.22");
    assert_eq!(web["ports"][0]["host"], 18434);
    assert_eq!(web["ports"][0]["container"], 8000);
    assert_eq!(web["volumes"][0]["read_only"], true);
    assert!(!output.contains("redacted-probe"));
    assert_eq!(web["env_keys"], serde_json::json!(["LABEL", "SECRET"]));
    fs::write(dir.join("other.env"), "IMAGE=python:3.13-alpine\n").unwrap();
    assert!(success(cli(dir, &["plan", "--env-file", "other.env"])).contains("python:3.13-alpine"));
    fs::write(dir.join("other.env"), "").unwrap();
    assert!(
        !cli(dir, &["plan", "--env-file", "other.env"])
            .status
            .success()
    );
    for bad in [
        "env_file: ../outside",
        "networks: [missing]",
        "volumes: ['./../outside:/app']",
        "volumes: ['/home:/files']",
        "build: {context: ., dockerfile: ../bad}",
    ] {
        fs::write(
            &compose,
            format!("name: fail\nservices:\n  web:\n    image: alpine\n    {bad}\n"),
        )
        .unwrap();
        assert!(!cli(dir, &["plan"]).status.success(), "{bad}");
    }
}

#[test]
fn override_files_and_profiles_follow_docker_compose() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::write(
        dir.join("compose.yaml"),
        r#"
name: layered
x-logging: &quiet {driver: none}
services:
  web:
    image: nginxinc/nginx-unprivileged:alpine
    container_name: site
    labels: {tier: front}
    ports: ["8080:8080"]
    environment: {MODE: prod}
  tools:
    image: alpine:3.22
    profiles: [debug]
"#,
    )
    .unwrap();
    fs::write(
        dir.join("compose.override.yaml"),
        "services:\n  web:\n    environment: {TRACE: '1'}\n    ports: ['9090:9090']\n",
    )
    .unwrap();
    fs::write(
        dir.join("prod.yaml"),
        "services:\n  web:\n    image: nginxinc/nginx-unprivileged:1.29\n",
    )
    .unwrap();
    let plan = |args: &[&str]| -> serde_json::Value {
        let mut all = vec!["plan", "--json"];
        all.extend(args);
        serde_json::from_str(&success(cli(dir, &all))).unwrap()
    };
    let ports = |plan: &serde_json::Value| plan["steps"][0][0]["ports"].as_array().unwrap().len();
    // Found by itself, the Compose file takes its override file with it.
    let found = plan(&[]);
    assert_eq!(found["project"], "layered");
    assert_eq!(found["steps"][0].as_array().unwrap().len(), 1);
    assert_eq!(ports(&found), 2);
    assert_eq!(
        found["steps"][0][0]["env_keys"],
        serde_json::json!(["MODE", "TRACE"])
    );
    assert_eq!(found["steps"][0][0]["networks"]["default"][0], "site");
    // Named with -f, it is read alone, and further files are laid over it.
    let alone = plan(&["-f", "compose.yaml"]);
    assert_eq!(ports(&alone), 1);
    let layered = plan(&["-f", "compose.yaml", "-f", "prod.yaml"]);
    assert_eq!(
        layered["steps"][0][0]["image"],
        "nginxinc/nginx-unprivileged:1.29"
    );
    assert_eq!(ports(&layered), 1);
    // A profile adds its services. The environment turns one on as well.
    let names = |plan: &serde_json::Value| -> Vec<String> {
        plan["steps"][0]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names(&plan(&["--profile", "debug"])), ["tools", "web"]);
    let from_env = Command::new(env!("CARGO_BIN_EXE_locker"))
        .current_dir(dir)
        .args(["plan", "--json"])
        .env("COMPOSE_PROFILES", "debug")
        .output()
        .unwrap();
    let from_env: serde_json::Value = serde_json::from_str(&success(from_env)).unwrap();
    assert_eq!(names(&from_env), ["tools", "web"]);
    // A locker.toml project is one file, and a refusal names what Locker does.
    fs::write(dir.join("locker.toml"), "[web]\nimage = 'alpine'\n").unwrap();
    assert!(
        !cli(dir, &["plan", "-f", "locker.toml", "-f", "prod.yaml"])
            .status
            .success()
    );
    fs::write(
        dir.join("prod.yaml"),
        "services:\n  web:\n    privileged: true\n",
    )
    .unwrap();
    let refused = cli(dir, &["plan", "-f", "compose.yaml", "-f", "prod.yaml"]);
    assert!(!refused.status.success());
    let text = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(
        text.contains("compose.yaml and prod.yaml") && text.contains("never runs privileged"),
        "{text}"
    );
}

#[test]
#[cfg(windows)]
#[ignore = "requires deployed WSL runtime and cached Alpine"]
fn a_service_starts_after_its_job_finishes_and_not_when_it_fails() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let name = format!("jobs-{}", std::process::id());
    struct Stop<'a>(&'a Path, String);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = cli(self.0, &["down", "-p", &self.1]);
        }
    }
    let _stop = Stop(dir, name.clone());
    fs::create_dir(dir.join("shared")).unwrap();
    let project = |job: &str| {
        fs::write(
            dir.join("compose.yaml"),
            format!(
                r#"
services:
  migrate:
    image: alpine:3.22
    container_name: schema
    volumes: ["./shared:/out"]
    command: ["sh", "-c", "{job}"]
  web:
    image: alpine:3.22
    volumes: ["./shared:/out"]
    depends_on:
      migrate: {{condition: service_completed_successfully}}
    command: ["sh", "-c", "cat /out/schema > /out/seen && sleep 600"]
"#
            ),
        )
        .unwrap();
    };
    let up = || cli(dir, &["up", "-p", &name, "--pull", "never"]);
    let status = |service: &str| -> String {
        let table = success(cli(dir, &["ps", "-p", &name]));
        table
            .lines()
            .find(|line| line.starts_with(service))
            .and_then(|line| line.split_whitespace().nth(2))
            .unwrap_or("missing")
            .to_owned()
    };
    // The job takes a moment, so a service that did not wait would find no file.
    project("sleep 1 && echo v1 > /out/schema");
    success(up());
    assert_eq!(fs::read_to_string(dir.join("shared/seen")).unwrap(), "v1\n");
    assert_eq!(status("migrate"), "completed");
    assert_eq!(status("web"), "running");
    // Each up runs the job again, as Docker Compose does. What waited for it
    // keeps running.
    fs::remove_file(dir.join("shared/schema")).unwrap();
    let again = success(up());
    assert!(
        again.contains("recreate  migrate") && again.contains("unchanged web"),
        "{again}"
    );
    assert_eq!(
        fs::read_to_string(dir.join("shared/schema")).unwrap(),
        "v1\n"
    );
    // A changed job runs too, and the up waits for it.
    project("echo v2 > /out/schema");
    let changed = success(up());
    assert!(changed.contains("recreate  migrate"), "{changed}");
    assert_eq!(
        fs::read_to_string(dir.join("shared/schema")).unwrap(),
        "v2\n"
    );
    assert_eq!(status("migrate"), "completed");
    // A job that fails stops the up and says why. What ran before is put back.
    project("echo broken schema >&2; exit 3");
    let failed = up();
    assert!(!failed.status.success());
    let text = String::from_utf8_lossy(&failed.stderr).into_owned();
    assert!(
        text.contains("migrate exited") && text.contains("broken schema"),
        "{text}"
    );
    assert_eq!(status("web"), "running");
}

#[test]
#[cfg(windows)]
#[ignore = "requires deployed WSL runtime and cached Python and Redis"]
fn real_network_isolation_and_windows_binds() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let name = format!("nets-{}", std::process::id());
    let run = |args: &[&str]| cli(dir, args);
    struct Stop<'a>(&'a Path, String);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = cli(self.0, &["down", "-p", &self.1]);
        }
    }
    let document = r#"
services:
  cache:
    image: redis:7-alpine
    command: [redis-server, --dir, /tmp, --save, ""]
    networks:
      private:
        aliases: [internal-cache]
    healthcheck:
      test: ["CMD", "redis-cli", "ping"]
      interval: 150ms
  allowed:
    image: python:3.13-alpine
    networks: [private, public]
    volumes: ["./shared:/out", "./marker:/in:ro"]
    depends_on:
      cache: {condition: service_healthy}
    env_file: ./service.env
    environment:
      OVERRIDE: $LABEL
    command:
      - python
      - -uc
      - |
        import os, pathlib, socket, time
        assert os.environ["OVERRIDE"] == "from project"
        assert os.environ["QUOTED"] == "literal $$LABEL"
        marker = pathlib.Path("/in")
        try:
            marker.write_text("broken")
        except OSError:
            pass
        else:
            raise AssertionError("read-only mount was writable")
        ip = socket.gethostbyname("internal-cache")
        with socket.create_connection((ip, 6379), timeout=1) as db:
            db.sendall(b"PING\r\n")
            assert db.recv(128) == b"+PONG\r\n"
        pathlib.Path("/out/target").write_text(ip)
        while True:
            pathlib.Path("/out/observed").write_text(marker.read_text())
            time.sleep(0.1)
    healthcheck:
      test: [CMD, test, -s, /out/target]
      interval: 250ms
  isolated:
    image: python:3.13-alpine
    networks: [public]
    volumes: ["./shared:/out:ro"]
    depends_on:
      allowed: {condition: service_healthy}
    command:
      - python
      - -uc
      - |
        import socket, time
        print("checking private IP")
        try:
            socket.create_connection((open("/out/target").read(),6379),timeout=1)
        except OSError:
            print("private IP blocked")
        else:
            raise AssertionError("private endpoint reachable by IP")
        try:
            socket.gethostbyname("internal-cache")
        except socket.gaierror:
            print("private alias unavailable")
        else:
            raise AssertionError("private alias visible")
        open("/tmp/ok","w").close()
        time.sleep(30)
    healthcheck:
      test: [CMD, test, -e, /tmp/ok]
      interval: 200ms
      start_period: 10s
      start_interval: 300ms
networks:
  private: {internal: true}
  public: {}
"#;
    fs::write(
        dir.join("compose.yaml"),
        format!("name: {name}\n{document}"),
    )
    .unwrap();
    fs::create_dir(dir.join("shared")).unwrap();
    fs::write(dir.join(".env"), "LABEL=from project\n").unwrap();
    fs::write(
        dir.join("service.env"),
        "OVERRIDE=from file\nQUOTED='literal $LABEL'\n",
    )
    .unwrap();
    fs::write(dir.join("marker"), "red").unwrap();
    success(run(&["up", "--pull", "never"]));
    let _stop = Stop(dir, name);
    let log = success(run(&["logs", "isolated"]));
    assert!(log.contains("private IP blocked"), "{log}");
    let address = fs::read_to_string(dir.join("shared/target")).unwrap();
    assert!(address.starts_with("10.219."));
    let observed = || fs::read_to_string(dir.join("shared/observed")).unwrap_or_default();
    assert_eq!(observed(), "red");
    fs::write(dir.join("marker"), "blue").unwrap();
    for _ in 0..40 {
        if observed() == "blue" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(observed(), "blue");
    let second = success(run(&["up", "--pull", "never"]));
    assert_eq!(second.matches("unchanged").count(), 3);
    println!(
        "Three healthy services. Alias resolved to {address} on private network. {log}Live file changed red to blue."
    );
}

#[test]
#[cfg(windows)]
#[ignore = "requires deployed WSL runtime and cached Alpine"]
fn cached_build_recreates_only_the_consumer_and_failed_run_keeps_the_tag() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let name = format!("build-check-{}", std::process::id());
    let run = |args: &[&str]| cli(dir, args);
    const TAG: &str = "locker-local/compat-check:dev";
    let yaml = r#"
services:
  app:
    build:
      context: ./app
      args: {MODE: test}
    image: locker-local/compat-check:dev
  other:
    image: alpine:3.22
    command: ["sleep","90"]
"#;
    fs::write(dir.join("compose.yml"), format!("name: {name}\n{yaml}")).unwrap();
    let app = dir.join("app");
    fs::create_dir(&app).unwrap();
    fs::write(
        app.join("Dockerfile"),
        r#"FROM alpine:3.22
WORKDIR /work
ARG MODE
COPY . .
RUN test "$MODE" = test && test ! -e ignored.bin && cat input > generated
CMD ["sh", "-c", "cat generated; sleep 90"]
"#,
    )
    .unwrap();
    fs::write(app.join(".dockerignore"), "*.bin\n").unwrap();
    fs::write(app.join("input"), "first").unwrap();
    fs::write(app.join("ignored.bin"), [0, 1, 255]).unwrap();
    let up = || run(&["up", "--pull", "never"]);
    success(up());
    struct Stop<'a>(&'a Path, String);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = cli(self.0, &["down", "-p", &self.1]);
        }
    }
    let _stop = Stop(dir, name);
    assert_eq!(success(run(&["logs", "app"])).trim(), "first");
    fs::write(app.join("ignored.bin"), [3, 99, 5]).unwrap();
    let noop = success(up());
    assert!(
        noop.contains("cached") && noop.matches("unchanged").count() == 2,
        "{noop}"
    );
    fs::write(app.join("input"), "second").unwrap();
    let update = success(up());
    assert!(
        update.contains("recreate  app") && update.contains("unchanged other"),
        "{update}"
    );
    assert_eq!(success(run(&["logs", "app"])).trim(), "second");
    fs::write(app.join("Dockerfile"), "FROM alpine:3.22\nRUN exit 12\n").unwrap();
    let bad = up();
    assert!(
        !bad.status.success()
            && String::from_utf8_lossy(&bad.stderr).contains("isolated RUN failed"),
        "{bad:?}"
    );
    success(run(&["verify", TAG]));
    assert_eq!(
        success(run(&["run", "--pull", "never", TAG, "cat", "generated"])).trim(),
        "second"
    );
}

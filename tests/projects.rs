//! Exercises deployed WSL project handling using the local cache.
#![cfg(windows)]
use std::{
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

fn locker(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_locker"))
        .args(args)
        .output()
        .unwrap()
}

fn expect_success(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

struct Running(String);

impl Running {
    fn start(name: String, source: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("locker.toml");
        fs::write(&file, source).unwrap();
        fs::write(dir.path().join("fixture.txt"), "file from Windows").unwrap();
        let args = [
            "up",
            "-p",
            &name,
            "--pull",
            "never",
            "-f",
            file.to_str().unwrap(),
        ];
        expect_success(locker(&args));
        Self(name)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let result = locker(&["down", "-p", &self.0]);
        if !std::thread::panicking() {
            expect_success(result);
        }
    }
}

#[test]
#[ignore = "needs the Locker distro and cached python:3.13-alpine"]
fn kernel_enforces_limits_before_service_code_runs() {
    let name = format!("limit-check-{}", std::process::id());
    let source = r#"
[probe]
image = "python:3.13-alpine"
cpus = 0.10
memory_mb = 48
pids = 6
files = ["fixture.txt"]
command = ["python", "-B", "-u", "-c", '''
import errno, subprocess, time
assert open('/app/fixture.txt').read() == 'file from Windows'
try:
    open('/app/fixture.txt', 'w')
except OSError as e:
    assert e.errno == errno.EROFS
else:
    raise AssertionError('writable input')
children = []
try:
    for _ in range(6):
        children.append(subprocess.Popen(['/bin/sleep','5']))
except BlockingIOError as e:
    assert e.errno == errno.EAGAIN
else:
    raise AssertionError('exceeded task ceiling')
finally:
    for child in children:
        child.terminate()
        child.wait()
end = time.monotonic() + 1
while time.monotonic() < end:
    pass
print('probe complete')
time.sleep(30)
''']
"#;
    let project = Running::start(name.clone(), source);
    let started = Instant::now();
    loop {
        let log = expect_success(locker(&["logs", "-p", &name, "probe"]));
        if log.contains("probe complete") {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "probe failed: {log}"
        );
        thread::sleep(Duration::from_millis(200));
    }
    let group = format!("/sys/fs/cgroup/locker-wsl-v1/{name}.probe");
    let inspect = |script: &str| {
        Command::new("wsl.exe")
            .args([
                "-d", "Locker", "--user", "locker", "--cd", "/", "--exec", "/bin/sh", "-ec",
                script, "sh", &group,
            ])
            .output()
            .unwrap()
    };
    let report = expect_success(inspect(
        r#"
        cd "$1"
        cat cpu.max memory.max memory.swap.max pids.max pids.events cpu.stat
        test "$(cat cpu.max)" = '10000 100000'
        test "$(cat memory.max)" = 50331648
        test "$(cat memory.swap.max)" = 0
        test "$(cat pids.max)" = 6
        grep -Eq '^max [1-9]' pids.events
        grep -Eq '^nr_throttled [1-9]' cpu.stat
    "#,
    ));
    println!("{report}");
    drop(project);
    expect_success(inspect(r#"test ! -d "$1""#));
}

fn check_http(port: u16) {
    let start = Instant::now();
    loop {
        let request = || -> std::io::Result<String> {
            let mut socket = TcpStream::connect_timeout(
                &(Ipv4Addr::LOCALHOST, port).into(),
                Duration::from_secs(1),
            )?;
            socket.set_read_timeout(Some(Duration::from_secs(2)))?;
            socket.write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
            let mut response = String::new();
            socket.read_to_string(&mut response)?;
            Ok(response)
        };
        if let Ok(response) = request() {
            assert!(response.ends_with("Hello from Locker!"), "{response}");
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "localhost:{port} was unreachable"
        );
    }
}

#[test]
#[ignore = "needs WSL localhost forwarding and cached python:3.13-alpine"]
fn simultaneous_projects_can_reuse_the_same_private_port() {
    let mut projects = vec![];
    for index in 0..2 {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let source = include_str!("../examples/hello/locker.toml")
            .replace("8080:8000", &format!("{port}:8000"));
        let name = format!("network-check-{}-{index}", std::process::id());
        projects.push((Running::start(name, &source), port));
    }
    for (_, port) in &projects {
        check_http(*port);
    }
    let (project, port) = projects.pop().unwrap();
    let name = project.0.clone();
    drop(project);
    // An immediate restart can race the WSL localhost relay shutting down.
    let source =
        include_str!("../examples/hello/locker.toml").replace("8080:8000", &format!("{port}:8000"));
    let _restarted = Running::start(name, &source);
    check_http(port);
    check_http(projects[0].1);
}

#[test]
#[ignore = "needs WSL and cached python:3.13-alpine"]
fn failed_start_releases_project_and_stops_earlier_services() {
    let name = format!("rollback-check-{}", std::process::id());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("locker.toml");
    fs::write(
        &file,
        r#"
[first]
image = "python:3.13-alpine"
command = ["/bin/sleep", "30"]
[second]
image = "python:3.13-alpine"
after = ["first"]
command = ["/bin/false"]
"#,
    )
    .unwrap();
    let failure = locker(&[
        "up",
        "--pull",
        "never",
        "-p",
        &name,
        "-f",
        file.to_str().unwrap(),
    ]);
    if failure.status.success() {
        // A failed assertion should never leave the temporary project running.
        let _ = locker(&["down", "-p", &name]);
    }
    assert!(!failure.status.success());
    assert!(
        String::from_utf8_lossy(&failure.stderr).contains("second exited"),
        "{failure:?}"
    );
    assert!(expect_success(locker(&["ps", "-p", &name])).contains("is stopped"));
    // A surviving service would keep the original cgroup populated.
    let _retry = Running::start(
        name.clone(),
        r#"
[first]
image = "python:3.13-alpine"
command = ["/bin/sleep", "30"]
"#,
    );
    let failed_update = locker(&[
        "up",
        "--pull",
        "never",
        "-p",
        &name,
        "-f",
        file.to_str().unwrap(),
    ]);
    assert!(!failed_update.status.success());
    assert!(
        String::from_utf8_lossy(&failed_update.stderr)
            .contains("Restored the previous configuration"),
        "{failed_update:?}"
    );
    let status = expect_success(locker(&["ps", "-p", &name]));
    assert!(status.contains("first") && status.contains("running") && !status.contains("second"));
}

fn service_state<'a>(table: &'a str, name: &str) -> (&'a str, &'a str, u32) {
    let mut fields = table
        .lines()
        .find_map(|line| {
            let mut row = line.split_whitespace();
            (row.next() == Some(name)).then_some(row)
        })
        .unwrap_or_else(|| panic!("missing {name}: {table}"));
    (
        fields.next().unwrap(),
        fields.next().unwrap(),
        fields.next().unwrap().parse().unwrap(),
    )
}

#[test]
#[ignore = "needs WSL and cached alpine:3.22"]
fn compose_probes_share_guest_state_and_restarts_follow_exit_policy() {
    let name = format!("policy-check-{}", std::process::id());
    let dir = tempfile::tempdir().unwrap();
    let yaml = r#"
services:
  api:
    image: alpine:3.22
    environment:
      PROBE_KEY: ready
    command: [sh, -c, "touch /tmp/ready; sleep 2; touch /tmp/slow; sleep 3; touch /tmp/recovered; sleep 30"]
    restart: always
    healthcheck:
      test: ["CMD-SHELL", "test -f /tmp/$$PROBE_KEY && { test ! -f /tmp/slow || test -f /tmp/recovered || sleep 15; }"]
      interval: 150ms
      timeout: 120ms
      retries: 2
  failed:
    image: alpine:3.22
    command: [sh, -c, "sleep 1; exit 7"]
    restart: on-failure:2
    depends_on:
      api:
        condition: service_healthy
  clean:
    image: alpine:3.22
    command: "sleep 1"
    restart: on-failure
  never:
    image: alpine:3.22
    command: [sh, -c, "sleep 1; exit 1"]
    restart: "no"
  always:
    image: alpine:3.22
    command: ["sleep", "1"]
    restart: always
  unless:
    image: alpine:3.22
    command: ["sleep", "1"]
    restart: unless-stopped
"#;
    fs::write(
        dir.path().join("docker-compose.yml"),
        format!("name: {name}\n{yaml}"),
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_locker"))
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap()
    };
    expect_success(run(&["up", "--pull", "never"]));
    let _project = Running(name.clone());
    let initial = expect_success(run(&["ps"]));
    let (original, status, _) = service_state(&initial, "api");
    assert_eq!(status, "healthy", "{initial}");
    let start = Instant::now();
    let mut timeout_seen = false;
    loop {
        let table = expect_success(run(&["ps"]));
        let (pid, health, restarts) = service_state(&table, "api");
        assert_eq!(pid, original);
        assert_eq!(restarts, 0);
        timeout_seen |= health == "unhealthy";
        if timeout_seen
            && health == "healthy"
            && service_state(&table, "failed") == ("-", "exited", 2)
        {
            assert_eq!(service_state(&table, "clean"), ("-", "exited", 0));
            assert_eq!(service_state(&table, "never"), ("-", "exited", 0));
            for name in ["always", "unless"] {
                assert!(service_state(&table, name).2 >= 1);
            }
            println!("Timeout and recovery observed\n{table}");
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(16), "{table}");
        thread::sleep(Duration::from_millis(200));
    }
    assert!(expect_success(run(&["logs", "api"])).contains("healthcheck timed out"));
}

#[test]
#[ignore = "needs WSL and cached alpine:3.22"]
fn compose_reuses_services_rolls_back_failed_replacements_and_updates_membership() {
    let name = format!("reconcile-{}", std::process::id());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("compose.yaml");
    let up = |yaml: &str| {
        fs::write(&file, yaml).unwrap();
        locker(&[
            "up",
            "-f",
            file.to_str().unwrap(),
            "--pull",
            "never",
            "-p",
            &name,
        ])
    };
    let ps = || expect_success(locker(&["ps", "-p", &name]));
    let yaml = r#"
services:
  cache:
    image: alpine:3.22
    command: ["sleep","60"]
    healthcheck:
      test: ["CMD","true"]
      interval: 100ms
  web:
    image: alpine:3.22
    command: ["sleep","45"]
    environment: {LABEL: Before}
    depends_on: {cache: {condition: service_healthy}}
"#;
    expect_success(up(yaml));
    let _project = Running(name.clone());
    let original = ps();
    let (cache, ..) = service_state(&original, "cache");
    let (web, ..) = service_state(&original, "web");
    let noop = expect_success(up(&format!("# comment\n{yaml}")));
    assert_eq!(noop.matches("unchanged").count(), 2);
    let status = ps();
    assert_eq!(service_state(&status, "cache").0, cache);
    assert_eq!(service_state(&status, "web").0, web);
    let edited = yaml.replace("Before", "After");
    expect_success(up(&edited));
    let updated = ps();
    let (new_web, ..) = service_state(&updated, "web");
    assert_ne!(new_web, web);
    assert_eq!(service_state(&updated, "cache").0, cache);
    let bad = up(&edited.replace(r#"["CMD","true"]"#, r#"["CMD","false"]"#));
    assert!(!bad.status.success());
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("Restored the previous configuration"),
        "{bad:?}"
    );
    let restored = ps();
    assert_eq!(service_state(&restored, "cache").1, "healthy");
    assert_eq!(service_state(&restored, "web").0, new_web);
    let extended = format!("{edited}\n  worker:\n    image: alpine:3.22\n    command: sleep 30\n");
    expect_success(up(&extended));
    assert_eq!(service_state(&ps(), "worker").1, "running");
    expect_success(up(&edited));
    let final_state = ps();
    assert!(!final_state.contains("worker"));
    assert_eq!(service_state(&final_state, "web").0, new_web);
}

#[test]
#[ignore = "needs WSL localhost forwarding and cached python:3.13-alpine"]
fn toml_changes_to_bundled_files_and_ports_only_replace_their_owner() {
    let name = format!("bundle-check-{}", std::process::id());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("locker.toml");
    let data = dir.path().join("fixture.txt");
    let up = |port: u16| {
        let web = include_str!("../examples/hello/locker.toml")
            .replace("8080:8000", &format!("{port}:8000"));
        let source = format!(
            "{web}\nfiles=['fixture.txt']\n[other]\nimage='python:3.13-alpine'\ncommand=['/bin/sleep','30']\n"
        );
        fs::write(&file, source).unwrap();
        expect_success(locker(&[
            "up",
            "--pull",
            "never",
            "-p",
            &name,
            "-f",
            file.to_str().unwrap(),
        ]))
    };
    let port = || {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    };
    let ps = || expect_success(locker(&["ps", "-p", &name]));
    let first = port();
    fs::write(&data, "first").unwrap();
    up(first);
    let _project = Running(name.clone());
    check_http(first);
    let initial = ps();
    let other = service_state(&initial, "other").0;
    fs::write(&data, "second").unwrap();
    up(first);
    let edit = ps();
    assert_ne!(
        service_state(&initial, "web").0,
        service_state(&edit, "web").0
    );
    assert_eq!(service_state(&edit, "other").0, other);
    let second = port();
    up(second);
    check_http(second);
    let moved = ps();
    assert_ne!(
        service_state(&edit, "web").0,
        service_state(&moved, "web").0
    );
    assert_eq!(service_state(&moved, "other").0, other);
    assert!(moved.contains(&format!("127.0.0.1:{second}->8000")));
    assert!(!moved.contains(&format!("127.0.0.1:{first}->8000")));
}

#[test]
#[ignore = "needs deployed Locker and cached Python Alpine"]
fn published_routes_survive_rollback_and_release_removed_ports() {
    let name = format!("ports-check-{}", std::process::id());
    let reserve = || TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let a = reserve();
    let b = reserve();
    let first = a.local_addr().unwrap().port();
    let second = b.local_addr().unwrap().port();
    drop((a, b));
    let manifest =
        |ports: &str| include_str!("../examples/hello/locker.toml").replace("8080:8000", ports);
    let project = Running::start(name.clone(), &manifest(&format!("{first}:8000")));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("locker.toml");
    let apply = |source: &str| {
        fs::write(&file, source).unwrap();
        locker(&[
            "up",
            "--pull",
            "never",
            "-f",
            file.to_str().unwrap(),
            "-p",
            &name,
        ])
    };
    let released = |port: u16| {
        let start = Instant::now();
        while TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(4),
                "port {port} remained bound"
            );
            thread::sleep(Duration::from_millis(30));
        }
    };
    check_http(first);
    let updated = manifest(&format!("{second}:8000"));
    let broken = updated.replace(
        "from http.server import",
        "raise SystemExit(9)\nfrom http.server import",
    );
    assert!(!apply(&broken).status.success());
    check_http(first);
    released(second);
    expect_success(apply(&updated));
    check_http(second);
    released(first);
    drop(project);
    released(second);
}

#[test]
#[ignore = "needs deployed Locker and cached Python Alpine"]
fn live_check_detects_retagged_images_and_forced_builds() {
    let name = format!("repeat-{}", std::process::id());
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("locker.toml");
    let src = tmp.path().join("index.html");
    fs::write(
        &file,
        format!(
            r#"
[web]
ports=["{port}:8000"]
[web.build]
from="python:3.13-alpine"
workdir="/site"
steps=[{{copy="index.html"}}]
command=["python","-B","-m","http.server","8000"]
"#
        ),
    )
    .unwrap();
    let execute = |verb: &str, extra: &[&str]| {
        let mut args = vec![
            verb,
            "--pull",
            "never",
            "-p",
            &name,
            "-f",
            file.to_str().unwrap(),
        ];
        args.extend(extra);
        expect_success(locker(&args))
    };
    fs::write(&src, "Hello from Locker!").unwrap();
    let first = execute("up", &[]);
    let project = Running(name.clone());
    check_http(port);
    let id = |log: &str| {
        log.split_whitespace()
            .find(|s| s.starts_with("sha256:"))
            .unwrap()
            .to_string()
    };
    let unchanged = execute("up", &[]);
    assert!(unchanged.contains("unchanged") && unchanged.contains("cached"));
    assert_eq!(id(&first), id(&unchanged));
    // Change the tag while the original service remains live. Repeating
    // its original request must restore the tag, even with identical input.
    fs::write(&src, "shadow").unwrap();
    assert_ne!(id(&first), id(&execute("build", &[])));
    fs::write(&src, "Hello from Locker!").unwrap();
    assert_eq!(id(&first), id(&execute("up", &[])));
    let tag = format!("locker-local/{name}-web:latest");
    assert_eq!(
        expect_success(locker(&[
            "run",
            "--pull",
            "never",
            &tag,
            "cat",
            "/site/index.html"
        ])),
        "Hello from Locker!"
    );
    assert!(execute("up", &["--no-cache"]).contains("built"));
    check_http(port);
    drop(project);
}

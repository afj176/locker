//! Run against the deployed Locker binaries, entirely from the Alpine cache.
#![cfg(windows)]
use std::{
    fs,
    path::Path,
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_locker"))
        .current_dir(dir)
        .args(args)
        .env_remove("LOCKER_CACHE_MB")
        .output()
        .unwrap()
}

fn ok(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
#[ignore = "requires deployed Locker and cached Alpine"]
fn private_root_supports_copy_up_deletions_and_opt_out() {
    let run = |args: &[&str]| ok(cli(Path::new("."), args));
    let original = run(&[
        "run",
        "--pull",
        "never",
        "alpine:3.22",
        "cat",
        "/etc/alpine-release",
    ]);
    run(&[
        "run",
        "--pull",
        "never",
        "alpine:3.22",
        "sh",
        "-ec",
        r#"
        mkdir /workspace
        echo new > /workspace/file
        echo edit > /etc/alpine-release
        test "$(cat /etc/alpine-release)" = edit
        rm /etc/alpine-release
        test ! -f /etc/alpine-release
        test "$(cat /workspace/file)" = new
        grep -q ' / rw,nosuid,nodev' /proc/self/mountinfo
    "#,
    ]);
    let after = run(&[
        "run",
        "--pull",
        "never",
        "alpine:3.22",
        "sh",
        "-ec",
        "test ! -e /workspace && cat /etc/alpine-release",
    ]);
    assert_eq!(original, after);
    run(&[
        "run",
        "--read-only",
        "--pull",
        "never",
        "alpine:3.22",
        "sh",
        "-ec",
        "if touch /blocked; then exit 1; fi; touch /tmp/ok",
    ]);
    run(&["verify", "alpine:3.22"]);
}

struct Project<'a>(&'a Path, String);
impl Drop for Project<'_> {
    fn drop(&mut self) {
        let _ = cli(self.0, &["down", "-p", &self.1]);
    }
}

#[test]
#[ignore = "requires deployed Locker and cached Alpine"]
fn service_layer_survives_process_restart_and_rollback_only() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let name = format!("layers-{}", std::process::id());
    let source = r#"
services:
  writer:
    image: alpine:3.22
    restart: on-failure:2
    command:
      - sh
      - -ec
      - |
        if [ ! -f /marker ]; then
          test -e /etc/alpine-release
          rm /etc/alpine-release
          echo FIRST > /marker
          echo fresh
          exit 8
        fi
        test ! -e /etc/alpine-release
        cat /marker
        sleep 120
  reader:
    image: alpine:3.22
    read_only: true
    command: ["sh","-ec","test -e /etc/alpine-release; test ! -e /marker; if touch /blocked; then exit 1; fi; echo protected; sleep 120"]
"#;
    let file = dir.join("compose.yaml");
    let write = |body: &str| fs::write(&file, format!("name: {name}\n{body}")).unwrap();
    let run = |args: &[&str]| ok(cli(dir, args));
    let up = || cli(dir, &["up", "--pull", "never"]);
    let wait = |needle: &str| {
        let start = Instant::now();
        loop {
            let log = run(&["logs", "writer"]);
            if log.contains(needle) {
                return log;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "{log}");
            thread::sleep(Duration::from_millis(100));
        }
    };
    write(source);
    let _project = Project(dir, name.clone());
    ok(up());
    let first = wait("FIRST");
    assert!(first.contains("fresh"), "{first}");
    assert!(run(&["logs", "reader"]).contains("protected"));
    assert_eq!(ok(up()).matches("unchanged").count(), 2);
    write(
        &source
            .replace("echo FIRST > /marker", "exit 33")
            .replace("on-failure:2", "\"no\""),
    );
    let bad = up();
    assert!(!bad.status.success(), "{bad:?}");
    assert!(
        !wait("FIRST").contains("fresh"),
        "rollback should restore the previous layer"
    );
    write(&source.replace("FIRST", "SECOND"));
    assert!(ok(up()).contains("recreate  writer"));
    assert!(wait("SECOND").contains("fresh"));
    run(&["down", "-p", &name]);
    ok(up());
    assert!(wait("SECOND").contains("fresh"));
}

#[test]
#[ignore = "requires deployed Locker and cached Alpine"]
fn incremental_build_skips_prefix_and_invalidates_only_the_suffix() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let tag = "locker-local/instruction-check:dev";
    let source = r#"FROM alpine:3.22
WORKDIR /srv
COPY requirements.* ./
RUN head -c 16 /dev/urandom | sha256sum > token; cat requirements.txt > deps; rm requirements.txt
ARG LABEL
ENV EDITION=$LABEL
COPY app.py .
RUN test ! -e requirements.txt && cat deps app.py > output && echo "$EDITION" >> output
CMD ["cat", "output"]
"#;
    fs::write(dir.join("Dockerfile"), source).unwrap();
    fs::write(dir.join("requirements.txt"), "deps1\n").unwrap();
    fs::write(dir.join("app.py"), "blue\n").unwrap();
    let build = |arg: &str, force: bool| {
        let mut args = vec![
            "build",
            "--pull",
            "never",
            "--network",
            "none",
            "--build-arg",
            arg,
            "-t",
            tag,
        ];
        if force {
            args.push("--no-cache");
        }
        let output = cli(dir, &args);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    let run = |extra: &[&str]| {
        let mut args = vec!["run", "--pull", "never", tag];
        args.extend(extra);
        ok(cli(dir, &args))
    };
    // Prime the other branch first. After a forced refresh of the
    // common dependency step, its old complete image must not win.
    fs::write(dir.join("app.py"), "red\n").unwrap();
    build("LABEL=alpha", true);
    let stale = run(&["cat", "token"]);
    fs::write(dir.join("app.py"), "blue\n").unwrap();
    build("LABEL=alpha", true);
    let token = run(&["cat", "token"]);
    assert_ne!(stale, token);
    fs::write(dir.join("app.py"), "red\n").unwrap();
    let log = build("LABEL=alpha", false);
    assert!(
        log.lines()
            .any(|s| s.contains("reuse") && s.contains("#3] RUN")),
        "{log}"
    );
    assert!(
        log.lines()
            .any(|s| s.contains("execute") && s.contains("#7] RUN")),
        "{log}"
    );
    assert_eq!(token, run(&["cat", "token"]));
    assert_eq!(run(&[]), "deps1\nred\nalpha\n");
    build("LABEL=beta", false);
    assert_eq!(token, run(&["cat", "token"]));
    assert_eq!(run(&[]), "deps1\nred\nbeta\n");
    fs::write(dir.join("requirements.txt"), "deps2\n").unwrap();
    build("LABEL=beta", false);
    let other = run(&["cat", "token"]);
    assert_ne!(token, other);
    assert_eq!(run(&[]), "deps2\nred\nbeta\n");
    build("LABEL=beta", true);
    assert_ne!(other, run(&["cat", "token"]));
    ok(cli(dir, &["verify", tag]));
}

#[test]
#[ignore = "requires Locker, cached Python Alpine and network access to PyPI"]
fn single_stage_edit_reuses_real_pip_install() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let tag = "locker-local/pip-check:dev";
    fs::write(
        dir.join("requirements.txt"),
        include_bytes!("../examples/parcel/web/requirements.txt"),
    )
    .unwrap();
    fs::write(dir.join("Dockerfile"),r#"FROM python:3.13-alpine
WORKDIR /srv
COPY requirements.txt .
RUN python -m pip install --no-cache-dir --disable-pip-version-check --only-binary=:all: --require-hashes --no-compile --target /opt/packages -r requirements.txt
ENV PYTHONPATH=/opt/packages PYTHONDONTWRITEBYTECODE=1
COPY app.py .
RUN --network=none python app.py > /result
CMD ["cat","/result"]
"#).unwrap();
    let build = |fresh: bool| {
        let mut args = vec!["build", "--pull", "never", "-t", tag];
        if fresh {
            args.push("--no-cache");
        }
        let start = Instant::now();
        let out = cli(dir, &args);
        let elapsed = start.elapsed();
        let steps = String::from_utf8_lossy(&out.stderr).into_owned();
        let result = ok(out);
        println!("{elapsed:?}\n{steps}{result}");
        (steps, result)
    };
    let edit = |label: &str| {
        fs::write(
            dir.join("app.py"),
            format!("import bottle, waitress, packaging\nprint('{label}', bottle.__version__)\n"),
        )
        .unwrap()
    };
    edit("original");
    let (steps, _) = build(true);
    assert!(
        steps
            .lines()
            .any(|l| l.contains("execute") && l.contains("#3] RUN"))
    );
    edit("edited");
    let (steps, _) = build(false);
    assert!(
        steps
            .lines()
            .any(|l| l.contains("reuse") && l.contains("#3] RUN"))
    );
    assert!(
        steps
            .lines()
            .any(|l| l.contains("execute") && l.contains("#6] RUN"))
    );
    assert!(build(false).1.contains("cached"));
    let out = ok(cli(dir, &["run", "--pull", "never", tag]));
    assert!(out.starts_with("edited 0.13."), "{out}");
    ok(cli(dir, &["verify", tag]));
}

#[test]
#[ignore = "requires Locker and cached Alpine"]
fn a_slow_dependency_cannot_hide_an_immediate_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let name = format!("delayed-{}", std::process::id());
    let yaml = r#"
services:
  first:
    image: alpine:3.22
    network_mode: none
    command: ["sleep","60"]
    healthcheck:
      test: [CMD, "true"]
      interval: 400ms
  late:
    image: alpine:3.22
    network_mode: none
    depends_on:
      first: {condition: service_healthy}
    command: ["sh","-c","sleep 0.10; exit 23"]
"#;
    fs::write(dir.join("compose.yaml"), format!("name: {name}\n{yaml}")).unwrap();
    let _project = Project(dir, name);
    let out = cli(dir, &["up", "--pull", "never"]);
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("late exited"),
        "{out:?}"
    );
}

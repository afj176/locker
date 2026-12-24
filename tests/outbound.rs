//! Integration checks against our installed WSL binaries. Only the final test
//! needs the public network. All base images must already be cached.
#![cfg(windows)]

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_locker"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}
fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}
fn failure(out: Output, message: &str) {
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains(message),
        "{out:?}"
    );
}

#[test]
#[ignore = "needs Locker WSL and cached Alpine"]
fn stage_graph_cache_and_copy_boundaries() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let tag = "locker-local/stage-check:dev";
    let recipe = dir.join("Dockerfile");
    let source = r#"ARG BASE=alpine:3.22
FROM $BASE AS first
WORKDIR /build
ARG EDITION=demo
COPY input .
RUN mkdir out && cat input > out/data && echo "$EDITION" >> out/data && touch private

FROM first AS child
RUN test -f private && test "$EDITION" = demo && echo child >> out/data

FROM alpine:3.22 AS unused
RUN exit 14

FROM scratch AS artifacts
COPY --from=1 /build/out /out

FROM alpine:3.22 AS release
COPY --from=artifacts --chmod=755 /out/data /srv/data
COPY app /srv/app
RUN test -x /srv/data && test ! -e /build/private && test -z "$EDITION"
CMD ["cat", "/srv/data", "/srv/app"]

FROM release AS debug
RUN exit 15
"#;
    fs::write(&recipe, source).unwrap();
    fs::write(dir.join("input"), "one\n").unwrap();
    fs::write(dir.join("app"), "blue\n").unwrap();
    let build = |target: &str, extra: &[&str]| {
        let mut args = vec![
            "build",
            "--pull",
            "never",
            "--network",
            "none",
            "--target",
            target,
            "-t",
            tag,
        ];
        args.extend(extra);
        cli(dir, &args)
    };
    let run = || success(cli(dir, &["run", "--pull", "never", tag]));
    let first = success(build("release", &["--no-cache"]));
    assert_eq!(first.matches("built").count(), 4, "{first}");
    assert_eq!(run(), "one\ndemo\nchild\nblue\n");
    fs::write(dir.join("app"), "red\n").unwrap();
    let second = success(build("4", &[]));
    assert_eq!(second.matches("cached").count(), 3, "{second}");
    assert_eq!(run(), "one\ndemo\nchild\nred\n");
    assert_eq!(success(build("release", &[])).matches("cached").count(), 4);
    fs::write(dir.join("input"), "two\n").unwrap();
    success(build("release", &[]));
    assert_eq!(run(), "two\ndemo\nchild\nred\n");
    failure(build("absent", &[]), "unknown build target");
    failure(build("debug", &[]), "isolated RUN failed");
    for (line, error) in [
        (
            "COPY --from=missing /etc/issue /out",
            "requires an earlier stage",
        ),
        (
            "COPY --from=0 /escape/passwd /out",
            "traverses a file or link",
        ),
        ("COPY --from=0 /../../outside /out", "path escapes image"),
        (
            "COPY --from=0 /etc/issue /escape/file",
            "traverses a symlink or file",
        ),
        ("RUN --network=default true", "cannot override"),
        ("RUN --network=host true", "unsupported RUN option"),
    ] {
        fs::write(&recipe,format!("FROM alpine:3.22\nRUN ln -s /etc /escape\nFROM alpine:3.22 AS release\nRUN ln -s /etc /escape\n{line}\n")).unwrap();
        failure(build("release", &[]), error);
    }
    assert_eq!(run(), "two\ndemo\nchild\nred\n");
    success(cli(dir, &["verify", tag]));
}

struct Running<'a>(&'a Path, String);
impl Drop for Running<'_> {
    fn drop(&mut self) {
        let _ = cli(self.0, &["down", "-p", &self.1]);
    }
}

#[test]
#[ignore = "needs Locker WSL and cached Alpine"]
fn disconnected_and_dual_homed_services_get_the_right_routes() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let name = format!("routes-{}", std::process::id());
    let yaml = r#"
services:
  private:
    image: alpine:3.22
    networks: [inside]
    command: ["sh", "-ec", "ip route; if ip route | grep -q default; then exit 1; fi; sleep 90"]
  edge:
    image: alpine:3.22
    networks: [inside, outside]
    command: ["sh", "-ec", "ip route | grep default; cat /etc/resolv.conf; grep private /etc/hosts; sleep 90"]
  alone:
    image: alpine:3.22
    network_mode: none
    command: ["sh", "-ec", "ip link; cat /etc/hosts; sleep 90"]
networks:
  inside: {internal: true}
  outside: {}
"#;
    fs::write(dir.join("compose.yaml"), format!("name: {name}\n{yaml}")).unwrap();
    let run = |args: &[&str]| success(cli(dir, args));
    run(&["up", "--pull", "never"]);
    let _project = Running(dir, name);
    let private = run(&["logs", "private"]);
    assert!(
        private.contains("10.219.") && !private.contains("uplink"),
        "{private}"
    );
    let edge = run(&["logs", "edge"]);
    assert!(
        edge.contains("default via 10.0.2.2")
            && edge.contains("nameserver 10.0.2.3")
            && edge.contains(" private"),
        "{edge}"
    );
    let isolated = run(&["logs", "alone"]);
    assert!(
        isolated.contains("lo:")
            && !isolated.contains("eth0")
            && !isolated.contains("uplink")
            && !isolated.contains("private"),
        "{isolated}"
    );
    let direct = run(&[
        "run",
        "--network",
        "none",
        "--pull",
        "never",
        "alpine:3.22",
        "ip",
        "route",
    ]);
    assert!(direct.trim().is_empty(), "{direct}");
}

#[test]
#[ignore = "needs Locker WSL, cached Python and internet access to PyPI"]
fn real_dns_https_and_offline_run_steps() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    const TAG: &str = "locker-local/internet-check:dev";
    let recipe = r#"FROM python:3.13-alpine AS fetch
RUN python -c "import urllib.request; assert urllib.request.urlopen('https://pypi.org/pypi/bottle/json',timeout=8).status==200; open('/proof','w').write('ok')"
FROM python:3.13-alpine
COPY --from=fetch /proof /proof
RUN --network=none python -c "import socket; assert [n for _,n in socket.if_nameindex()] == ['lo']"
CMD ["python","-c","import socket, urllib.request; print(open('/proof').read(),socket.gethostbyname('pypi.org'),urllib.request.urlopen('https://pypi.org/pypi/bottle/json',timeout=8).status)"]
"#;
    fs::write(dir.join("Dockerfile"), recipe).unwrap();
    success(cli(
        dir,
        &["build", "--pull", "never", "--no-cache", "-t", TAG],
    ));
    let out = success(cli(
        dir,
        &["run", "--network", "default", "--pull", "never", TAG],
    ));
    assert!(
        out.starts_with("ok ") && out.trim_end().ends_with(" 200"),
        "{out}"
    );
    // A prior online cache hit must never conceal a blocked RUN.
    failure(
        cli(
            dir,
            &["build", "--pull", "never", "--network", "none", "-t", TAG],
        ),
        "isolated RUN failed",
    );
    success(cli(dir, &["verify", TAG]));
}

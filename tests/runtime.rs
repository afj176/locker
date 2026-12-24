//! End-to-end checks. Run after installing the Linux runtime in Locker.
#![cfg(any(windows, target_os = "linux"))]

use std::process::{Command, Output};

fn guest(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_locker"))
        .args(["run", "--builtin"])
        .args(args)
        .env("LOCKER_SENTINEL", "must-not-leak")
        .output()
        .unwrap()
}

fn host(script: &str) -> Output {
    #[cfg(windows)]
    let mut shell = {
        let mut wsl = Command::new("wsl.exe");
        wsl.args([
            "-d", "Locker", "--user", "locker", "--cd", "/", "--exec", "/bin/sh",
        ]);
        wsl
    };
    #[cfg(target_os = "linux")]
    let mut shell = Command::new("/bin/sh");
    shell.args(["-ec", script]).output().unwrap()
}

fn success(out: Output) -> String {
    assert!(
        out.status.success(),
        "{:?}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
#[ignore = "requires the deployed Linux runtime"]
fn seven_distinct_namespaces_and_private_hostname() {
    let inspect = r#"for n in user pid mnt uts net ipc cgroup; do readlink /proc/self/ns/$n; done"#;
    let outside = success(host(inspect));
    let inside = success(guest(&["sh", "-ec", inspect]));
    assert_eq!(outside.lines().count(), 7);
    assert_eq!(inside.lines().count(), 7);
    for (original, isolated) in outside.lines().zip(inside.lines()) {
        assert_ne!(original, isolated);
    }
    assert_eq!(
        success(guest(&["--hostname", "cubby", "hostname"])).trim(),
        "cubby"
    );
    assert_eq!(success(guest(&["hostname"])).trim(), "locker");
}

#[test]
#[ignore = "requires the deployed Linux runtime"]
fn unprivileged_read_only_guest_and_disposable_tmp() {
    success(guest(&[
        "sh",
        "-ec",
        r#"
        test "$$" = 2
        test "$(id -u)" = 1000
        test "$(id -g)" = 1000
        test -z "$LOCKER_SENTINEL"
        for path in /mnt /init /opt /run /proc/sys /var/run/docker.sock; do test ! -e "$path"; done
        grep -q '^NoNewPrivs:[[:space:]]*1' /proc/self/status
        test "$(grep -c '^Cap.*0000000000000000$' /proc/self/status)" = 5
        if cat /proc/1/environ >/dev/null 2>&1; then exit 91; fi
        grep -q ' / ro,' /proc/self/mountinfo
        grep -q ' /tmp rw,nosuid,nodev,noexec' /proc/self/mountinfo
        test "$(grep -c ':' /proc/self/net/dev)" = 1
        grep -q 'lo:' /proc/self/net/dev
        touch /tmp/private
    "#,
    ]));
    success(guest(&["sh", "-ec", "test ! -e /tmp/private"]));
}

#[test]
#[ignore = "requires the deployed Linux runtime"]
fn literal_arguments_and_exit_codes_cross_the_windows_boundary() {
    let literal = "space $HOME & * ; $(hostname)";
    assert_eq!(success(guest(&["echo", literal])).trim(), literal);
    assert_eq!(guest(&["sh", "-c", "exit 37"]).status.code(), Some(37));
    assert_eq!(
        guest(&["sh", "-c", "kill -TERM $$"]).status.code(),
        Some(143)
    );
    assert_eq!(guest(&["missing-program"]).status.code(), Some(127));
}

#[test]
#[ignore = "requires the deployed Linux runtime"]
fn supervisor_forwards_termination_and_reaps_descendants() {
    // Only signal the runtime started by this shell, using its own $! PID.
    success(host(
        r#"
        runtime=/usr/local/bin/locker-runtime-v1
        "$runtime" signal-check sh -c 'sleep 10 & wait' &
        child=$!
        sleep 0.3
        kill -TERM "$child"
        result=0
        wait "$child" || result=$?
        test "$result" = 143
        # The inherited output pipe stays open if the orphan escapes cleanup.
        reply=$("$runtime" child-check sh -c '(sleep 1; echo leaked) & echo done')
        test "$reply" = done
        test ! -e /opt/locker/rootfs/tmp/private
    "#,
    ));
}

#[test]
#[ignore = "requires the deployed Linux runtime"]
fn parallel_runs_have_separate_scratch_space() {
    success(host(
        r#"
        runtime=/usr/local/bin/locker-runtime-v1
        probe='echo "$(hostname)" > /tmp/owner; sleep 0.2; test "$(cat /tmp/owner)" = "$(hostname)"'
        "$runtime" first sh -ec "$probe" &
        first=$!
        "$runtime" second sh -ec "$probe" &
        second=$!
        wait "$first"
        wait "$second"
        test ! -e /opt/locker/rootfs/tmp/owner
    "#,
    ));
}

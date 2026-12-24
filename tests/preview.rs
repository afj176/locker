//! Phase 4.8. Compare actual CLI output and live PIDs, including input switches.
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_locker"))
        .current_dir(dir)
        .args(args)
        .env_remove("PARCEL_PORT")
        .output()
        .unwrap()
}

fn ok(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}
fn json(out: Output) -> Value {
    serde_json::from_str(&ok(out)).unwrap()
}

#[test]
fn imported_examples_have_identical_offline_plans() {
    for (dir, source) in [
        ("examples/parcel", "compose.yaml"),
        ("examples/swarm", "stack.yml"),
    ] {
        let dir = Path::new(dir);
        let native = json(cli(dir, &["plan", "--json"]));
        assert_eq!(native, json(cli(dir, &["plan", "-f", source, "--json"])));
        assert_eq!(native["version"], 1);
        assert!(native["blockers"].as_array().unwrap().is_empty());
    }
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("docker-stack.yml"),
        "services: {app: {image: alpine, deploy: {replicas: 3}}}",
    )
    .unwrap();
    let result = json(cli(tmp.path(), &["plan", "-p", "only-stack", "--json"]));
    assert_eq!(result["steps"][0].as_array().unwrap().len(), 3);
    assert_eq!(result["steps"][0][1]["service"], "app");
    assert!(result["blockers"].as_array().unwrap().is_empty());
    assert_eq!(result["steps"][0][1]["rolling"], true);
}

#[cfg(windows)]
mod live {
    use super::*;
    struct Running<'a>(&'a Path, String);
    impl Drop for Running<'_> {
        fn drop(&mut self) {
            let _ = cli(self.0, &["down", "-p", &self.1]);
        }
    }
    fn pid(table: &str, service: &str) -> String {
        table
            .lines()
            .map(str::split_whitespace)
            .find(|row| row.clone().next() == Some(service))
            .unwrap()
            .nth(1)
            .unwrap()
            .to_owned()
    }

    #[test]
    #[ignore = "requires deployed WSL and cached Alpine"]
    fn preview_is_read_only_and_predicts_the_partial_update() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let name = format!("preview-{}", std::process::id());
        let _guard = Running(dir, name.clone());
        let file = dir.join("locker.toml");
        let source = r#"
[db]
image="alpine:3.22"
command=["sleep","600"]
volumes=["stash:/data"]
healthcheck={test=["CMD","true"],interval="1s"}
[web]
image="alpine:3.22"
command=["sleep","600"]
env={TOKEN="secret-env"}
files=["app.txt"]
wait_healthy=["db"]
"#;
        fs::write(&file, source).unwrap();
        let app = dir.join("app.txt");
        fs::write(&app, "secret-content").unwrap();
        let preview = || {
            json(cli(
                dir,
                &["preview", "-p", &name, "--pull", "never", "--json"],
            ))
        };
        let ps = || ok(cli(dir, &["ps", "-p", &name]));
        let up = || ok(cli(dir, &["up", "-p", &name, "--pull", "never"]));
        let pending = preview();
        assert_eq!(pending["changes"][1]["action"], "create");
        assert_eq!(pending["volumes"]["attach"][0], "stash");
        assert!(ps().contains("stopped"));
        assert_eq!(up().matches("create").count(), 2);
        let before = ps();
        let keep = preview();
        assert_eq!(keep["changes"][1]["action"], "keep");
        assert_eq!(keep["changes"][1]["layer"], "retain");
        assert_eq!(
            keep,
            json(cli(
                dir,
                &["up", "--dry-run", "-p", &name, "--pull", "never", "--json"]
            ))
        );
        let refresh = json(cli(
            dir,
            &["preview", "-p", &name, "--pull", "always", "--json"],
        ));
        assert_eq!(refresh["changes"][0]["action"], "unknown");
        fs::write(&app, "secret-replacement").unwrap();
        let report = preview();
        assert_eq!(report["changes"][0]["action"], "keep");
        assert_eq!(report["changes"][1]["action"], "replace");
        assert_eq!(report["changes"][1]["reasons"][0], "app.txt changed");
        assert_eq!(report["changes"][1]["layer"], "replace");
        assert_eq!(report["volumes"]["retain"][0], "stash");
        assert!(!report.to_string().contains("secret-"));
        assert_eq!(pid(&ps(), "web"), pid(&before, "web"));
        // An intervening edit must override a previously previewed replacement.
        fs::write(&app, "secret-content").unwrap();
        assert_eq!(up().matches("unchanged").count(), 2);
        fs::write(&app, "secret-replacement").unwrap();
        assert!(up().contains("recreate  web"));
        let after = ps();
        assert_eq!(pid(&after, "db"), pid(&before, "db"));
        assert_ne!(pid(&after, "web"), pid(&before, "web"));
        fs::write(&file, "[web]\nimage='alpine:3.22'\ncommand=['sleep','600']").unwrap();
        let removed = preview();
        assert_eq!(removed["changes"][0]["action"], "remove");
        assert_eq!(removed["volumes"]["detach"][0], "stash");
        assert_eq!(removed["volumes"]["retain"][0], "stash");
        assert!(up().contains("remove    db"));
        fs::write(&file, "[web]\nimage='alpine:unavailable-preview-48'").unwrap();
        let missing = preview();
        assert!(
            missing["blockers"][0]
                .as_str()
                .unwrap()
                .contains("--pull never")
        );
        assert!(ps().contains("running"));
    }

    #[test]
    #[ignore = "requires deployed WSL and cached Alpine"]
    fn native_compose_and_stack_share_a_live_build_without_mutating_the_cache_on_preview() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let name = format!("import-{}", std::process::id());
        let _guard = Running(dir, name.clone());
        let native = "[worker]\nbuild='.'\nisolated=true\ncommand=['sleep','600']\nmemory_mb=32\n";
        fs::write(dir.join("locker.toml"), native).unwrap();
        let yaml = "services:\n  worker:\n    build: .\n    network_mode: none\n    command: [sleep, '600']\n";
        fs::write(
            dir.join("compose.yaml"),
            format!("{yaml}    mem_limit: 32m\n"),
        )
        .unwrap();
        fs::write(
            dir.join("stack.yml"),
            format!("{yaml}    deploy: {{replicas: 1, resources: {{limits: {{memory: 32m}}}}}}\n"),
        )
        .unwrap();
        fs::write(
            dir.join("Dockerfile"),
            "FROM alpine:3.22\nCOPY payload /message\n",
        )
        .unwrap();
        fs::write(dir.join("payload"), &name).unwrap();
        let up = |file: &str| {
            ok(cli(
                dir,
                &["up", "-p", &name, "--pull", "never", "-f", file],
            ))
        };
        let preview = |file: &str| {
            json(cli(
                dir,
                &[
                    "preview", "-p", &name, "--json", "--pull", "never", "-f", file,
                ],
            ))
        };
        let images = || {
            ok(cli(dir, &["images"]))
                .lines()
                .filter(|line| line.contains(&name))
                .collect::<String>()
        };
        let initial = images();
        let pending = preview("locker.toml");
        assert_eq!(pending["changes"][0]["action"], "create");
        assert!(pending["changes"][0]["unresolved"].is_string());
        assert_eq!(images(), initial);
        up("locker.toml");
        let tag = images();
        assert!(!tag.is_empty());
        let ps = || pid(&ok(cli(dir, &["ps", "-p", &name])), "worker");
        let before = ps();
        for file in ["compose.yaml", "stack.yml", "locker.toml"] {
            let report = preview(file);
            assert_eq!(report["changes"][0]["action"], "keep", "{report}");
            assert!(up(file).contains("unchanged worker"));
            assert_eq!(ps(), before);
        }
        fs::write(dir.join("payload"), format!("changed-{name}")).unwrap();
        let pending = preview("locker.toml");
        assert_eq!(pending["changes"][0]["action"], "unknown");
        assert_eq!(pending["changes"][0]["layer"], "conditional");
        assert_eq!(images(), tag);
        assert_eq!(ps(), before);
        assert!(up("locker.toml").contains("recreate  worker"));
        assert_ne!(ps(), before);
        assert_eq!(preview("stack.yml")["changes"][0]["action"], "keep");
    }
}

//! Native recipes never need a Dockerfile or a registry for locally cached bases.
use locker_core::{
    BuildSource, Bundle, Project,
    build::{self, Step},
};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_locker"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

const PROJECT: &str = r#"
[web.build]
network="none"
target="app"

[[web.build.stages]]
name="tools"
from="alpine:3.22"
workdir="/tools"
env={ LABEL="native token" }
steps=[
    {copy="input"},
    {run=["sh","-ec","test ! -e /sys/class/net/eth0; echo \"$LABEL\" > result; cat input >> result"]},
]

[[web.build.stages]]
name="unrelated"
from="alpine:3.22"
steps=[{copy="missing"}, {run="exit 6"}]

[[web.build.stages]]
name="app"
from="alpine:3.22"
workdir="/site"
steps=[
    {from="tools",copy="/tools/result",to="./"},
    {copy=["note","read me"]},
    {run="test -s result && test -s note"},
]
command=["cat","result","note","read me"]
"#;

#[test]
fn graph_roundtrips_redacts_and_selects_dependencies() {
    let project = Project::parse("native", PROJECT).unwrap();
    let preview = serde_json::to_string(&project.plan()).unwrap();
    assert!(!preview.contains("native token") && !preview.contains("exit 6"));
    let BuildSource::Native(stages) = &project.services()["web"].build.as_ref().unwrap().source
    else {
        panic!()
    };
    assert_eq!(
        build::graph(stages, Some("app")).unwrap().needed,
        [true, false, true]
    );
    let bytes = serde_json::to_vec(&Bundle {
        project,
        files: Default::default(),
        bind_root: None,
    })
    .unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("dockerfile"));
    let decoded: Bundle = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        decoded.project.workload(),
        Project::parse("native", PROJECT).unwrap().workload()
    );
    let mut malformed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    malformed["workload"]["services"]["web"]["build"]["native"][0]["steps"][3]["run"]["network"] =
        "default".into();
    assert!(serde_json::from_value::<Bundle>(malformed).is_err());
}

#[test]
fn native_shorthand_is_typed_and_strict() {
    let prefix = "[app.build]\nfrom='alpine:3.22'\n";
    let p = Project::parse(
        "demo",
        &format!("{prefix}steps=[{{run='echo ok'}},{{copy='a b',mode='755'}}]"),
    )
    .unwrap();
    let BuildSource::Native(stages) = &p.services()["app"].build.as_ref().unwrap().source else {
        panic!()
    };
    assert!(matches!(&stages[0].steps[0],Step::Run{argv,..} if argv==&["/bin/sh","-c","echo ok"]));
    assert!(matches!(&stages[0].steps[1],Step::Copy(spec) if spec.mode==Some(0o755)));
    for invalid in [
        "dockerfile='unused'",
        "stages=[]",
        "target='missing'",
        "workdir='../outside'",
        "steps=[{copy='../escape'}]",
        "steps=[{copy='/root'}]",
        "steps=[{copy='a',to='../b'}]",
        "steps=[{copy='a',from='future'}]",
        "steps=[{copy='a',run='true'}]",
        "steps=[{run=[]}]",
        "steps=[{run='true',to='x'}]",
        "steps=[{run='true',extra=2}]",
        "network='none'\nsteps=[{run='true',network='default'}]",
        "command=[]",
        "steps=[{copy='x',mode='4755'}]",
        "steps=[{copy='x',network='default'}]",
    ] {
        assert!(
            Project::parse("demo", &format!("{prefix}{invalid}")).is_err(),
            "{invalid}"
        );
    }
    for bad in ["[web.build]\nsteps=[]", "[web.build]\nstages=[]"] {
        assert!(Project::parse("demo", bad).is_err());
    }
    assert!(Project::parse("demo", &PROJECT.replace("name=\"app\"", "name=\"tools\"")).is_err());
    assert!(
        Project::parse(
            "demo",
            &PROJECT.replacen("from=\"alpine:3.22\"", "from=\"app\"", 1)
        )
        .is_err()
    );
}

#[test]
fn example_plans_without_dockerfile() {
    let dir = Path::new("examples/tagpress");
    assert!(!dir.join("Dockerfile").exists() && !dir.join("site/Dockerfile").exists());
    let plan = success(cli(dir, &["plan", "--json"]));
    let v: serde_json::Value = serde_json::from_str(&plan).unwrap();
    assert_eq!(v["steps"][0][0]["build_stages"][1]["name"], "release");
    assert!(!plan.contains("pip") && !plan.contains("smoke_test"));
}

#[test]
#[ignore = "requires deployed Locker and cached Alpine"]
fn native_targets_cache_changes_and_failed_build_preserve_the_published_tag() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("locker.toml"), PROJECT).unwrap();
    for name in ["input", "note", "read me"] {
        fs::write(dir.join(name), format!("{name}\n")).unwrap();
    }
    let tag = "locker-local/native-test-web:latest";
    let build = |extra: &[&str]| {
        let mut args = vec![
            "build",
            "-p",
            "native-test",
            "--service",
            "web",
            "--pull",
            "never",
        ];
        args.extend(extra);
        cli(dir, &args)
    };
    let run = || success(cli(dir, &["run", "--pull", "never", tag]));
    let first = success(build(&["--no-cache"]));
    assert!(
        first.contains("[tools #4] RUN") && !first.contains("[unrelated"),
        "{first}"
    );
    assert_eq!(run(), "native token\ninput\nnote\nread me\n");
    fs::write(dir.join("Dockerfile"), "FROM invalid\nRUN exit 42").unwrap();
    fs::write(dir.join("other"), "ignored").unwrap();
    assert_eq!(success(build(&[])).matches("cached").count(), 2);
    fs::write(dir.join("note"), "edited\n").unwrap();
    let change = success(build(&[]));
    assert!(
        change
            .lines()
            .any(|s| s.contains("cached") && s.contains("[tools]")),
        "{change}"
    );
    assert!(
        change
            .lines()
            .any(|s| s.contains("reuse") && s.contains("[app #2] COPY")),
        "{change}"
    );
    assert_eq!(run(), "native token\ninput\nedited\nread me\n");
    fs::write(dir.join("input"), "new\n").unwrap();
    assert!(success(build(&[])).contains("[tools #4] RUN"));
    assert_eq!(run(), "native token\nnew\nedited\nread me\n");
    fs::write(dir.join(".lockerignore"), "note\n").unwrap();
    assert!(!build(&[]).status.success());
    fs::write(dir.join(".lockerignore"), "").unwrap();
    fs::write(
        dir.join("locker.toml"),
        PROJECT.replace("test -s result && test -s note", "exit 27"),
    )
    .unwrap();
    assert!(!build(&[]).status.success());
    assert_eq!(run(), "native token\nnew\nedited\nread me\n");
    let tool = success(build(&[
        "--target",
        "tools",
        "-t",
        "locker-local/native-test-tools:latest",
    ]));
    assert!(tool.contains("[tools]") && !tool.contains("[app]"));
    success(cli(dir, &["verify", tag]));
}

#[test]
#[ignore = "needs deployed Locker and cached Alpine"]
fn writable_build_steps_cannot_mutate_the_base_or_a_reused_checkpoint() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let tag = "locker-local/cow-test:dev";
    let build = |step: &str, force: bool| {
        let recipe = format!(
            r#"
[web.build]
from="alpine:3.22"
network="none"
steps=[
    {{run="echo original > /marker"}},
    {{run="{step}"}},
]
command=["cat","/marker"]
"#
        );
        fs::write(dir.join("locker.toml"), recipe).unwrap();
        let mut args = vec!["build", "--pull", "never", "-p", "cow-test", "-t", tag];
        if force {
            args.push("--no-cache");
        }
        cli(dir, &args)
    };
    let change = success(build(
        "echo private > /marker && rm /etc/alpine-release && chmod 700 /bin/busybox",
        true,
    ));
    assert!(
        change.contains("publication shared") && change.contains("copied 0 bytes"),
        "{change}"
    );
    assert_eq!(
        success(cli(dir, &["run", "--pull", "never", tag])),
        "private\n"
    );
    assert!(
        !build("echo failed > /marker && exit 14", false)
            .status
            .success()
    );
    success(cli(dir, &["verify", tag]));
    success(cli(dir, &["verify", "alpine:3.22"]));
    let reused = success(build(
        "test -f /etc/alpine-release && grep -q original /marker",
        false,
    ));
    assert!(
        reused
            .lines()
            .any(|l| l.contains("reuse") && l.contains("#1] RUN")),
        "{reused}"
    );
    assert_eq!(
        success(cli(dir, &["run", "--pull", "never", tag])),
        "original\n"
    );
}

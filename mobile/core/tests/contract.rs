//! What the phone core and the real `locker` command agree on.
//!
//! The other tests answer the phone with made-up replies. Here the replies are
//! built the way the real command builds them, copied field for field from the
//! code that prints them on a Linux host. That code lives in a Linux-only
//! program this workspace cannot link, so the first test reads its source and
//! fails when a flag, request word, field or exit code the phone relies on is
//! renamed or removed. When it fails, compare both sides again and update the
//! stand-in machine below to match.
//!
//! Nothing here runs a `locker` program.
use anyhow::Result;
use locker_remote_core::{Remote, explain};
use russh::{
    Channel, ChannelId,
    keys::{Algorithm, PrivateKey},
    server::{self, Auth, Msg, Server as _, Session, VerifiedPublicKey},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::net::TcpListener;

/// The command line parser of `locker`.
const CLI: &str = include_str!("../../../src/main.rs");
/// `locker local list` on the calling side.
const CLI_LOCAL: &str = include_str!("../../../src/local.rs");
/// `locker-project`, which `locker` starts on a Linux host.
const PROJECT: &str = include_str!("../../../crates/runtime/src/project/mod.rs");
const PROJECT_MAIN: &str = include_str!("../../../crates/runtime/src/bin/locker-project.rs");
const INVENTORY: &str = include_str!("../../../crates/runtime/src/project/local.rs");
const INSPECT: &str = include_str!("../../../crates/runtime/src/project/inspect.rs");
/// The supervisor that answers for one running project.
const SUPERVISOR: &str = include_str!("../../../crates/runtime/src/project/services.rs");
const INSTALLER: &str = include_str!("../../../packaging/install.sh");
/// What the `.deb` and `.rpm` packages hold. The Arch package repacks the `.deb`.
const PACKAGES: &str = include_str!("../../../scripts/linux-packages.py");
const DESKTOP: &str = include_str!("../../../desktop/src/ssh.rs");
const BINDINGS: &str = include_str!("../../ffi/src/lib.rs");

/// What Locker Desktop runs over OpenSSH before the operands. The phone must
/// send the same text.
const LAUNCHER: &str = r#"unset LOCKER_FLEET_IDENTITY; bin="$HOME/.locker/engine/current/locker"; if [ ! -x "$bin" ]; then bin="$HOME/.local/bin/locker"; fi; if [ ! -x "$bin" ]; then bin=/usr/bin/locker; fi; LOCKER_NO_UPDATE=1 exec "$bin""#;

fn squeeze(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Layout may change. The words may not.
fn pinned(file: &str, source: &str, fragments: &[&str]) {
    let flat = squeeze(source);
    for fragment in fragments {
        assert!(
            flat.contains(&squeeze(fragment)),
            "{file} no longer contains `{fragment}`. The phone core depends on it: \
             compare mobile/core/src/host.rs and mobile/core/src/ssh.rs with {file}, \
             then update mobile/core/tests/contract.rs"
        );
    }
}

#[test]
fn sources_still_print_what_the_phone_reads() {
    // The three command lines: `local list`, `service ACTION INSTANCE -p PROJECT`
    // and `inspect -p PROJECT --logs`.
    pinned(
        "src/main.rs",
        CLI,
        &[
            "#[arg(short = 'p', long)] project: Option<String>,",
            "Local { #[command(subcommand)] command: local::Command, }",
            "Inspect { #[command(flatten)] target: Target, #[arg(long)] logs: bool, }",
            "Service { action: ServiceAction, instance: String, #[command(flatten)] target: Target, }",
            "enum ServiceAction { Start, Stop, Restart, }",
            r#"if logs { "inspect-logs" } else { "inspect" }"#,
            r#"ServiceAction::Start => "start", ServiceAction::Stop => "stop", ServiceAction::Restart => "restart","#,
            // Every failure of the command itself is exit 125 with one line on stderr.
            r#"eprintln!("locker: {error:#}"); 125.into()"#,
        ],
    );
    pinned(
        "src/local.rs",
        CLI_LOCAL,
        &[
            r#"List { #[arg(short = 'f', long = "file")] files: Vec<PathBuf>, }"#,
            r#".args(["local", "list"])"#,
            r#"ensure!(inventory["version"] == 1,"#,
            r#"inventory["files"] = Value::Array("#,
            r#"println!("{inventory}");"#,
        ],
    );
    pinned(
        "crates/runtime/src/project/mod.rs",
        PROJECT,
        &[
            r#"if op == "local" { return local::run(args.collect()); }"#,
            r#""inspect" | "inspect-logs" | "start" | "stop" | "restart""#,
            "return inspect::run(&dir, &name, &op, args.next());",
            // A refusal from the supervisor becomes the command's error.
            r#"if let Some(error) = reply.strip_prefix("ERROR ") { bail!("{}", error.trim()) } print!("{reply}");"#,
        ],
    );
    pinned(
        "crates/runtime/src/bin/locker-project.rs",
        PROJECT_MAIN,
        &[r#"eprintln!("locker: {error:#}"); 125.into()"#],
    );
    // The inventory: one row per project with a supervisor, and the volumes.
    pinned(
        "crates/runtime/src/project/local.rs",
        INVENTORY,
        &[
            r#"["list"] => println!("{}", inventory()?),"#,
            r#"json!({"version":1,"projects":projects,"volumes":volumes,"images":images})"#,
            r#"json!({"project":project,"name":name,"id":id})"#,
            // A project that was taken down has no row at all.
            "io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused ) => { return Ok(None); }",
            // `legacy` and `unavailable` are only ever printed as true.
            r#"json!({"project":name, "active":true, "legacy":true, "instances":[]})"#,
            r#""project":name, "unavailable":true, "instances":[]"#,
        ],
    );
    // One instance, as the supervisor describes it.
    let (_, row) = SUPERVISOR
        .split_once("fn inspect(&self, d: &Desired)")
        .expect("the supervisor's inspect reply");
    let (row, _) = row.split_once("fn command(").unwrap();
    pinned(
        "crates/runtime/src/project/services.rs (fn inspect)",
        row,
        &[
            r#""name": name,"#,
            r#""image": spec.image,"#,
            r#""state": slot.state,"#,
            r#""pid": slot.child.as_ref().map(Child::id),"#,
            r#""restarts": slot.restarts,"#,
            r#""tools": slot.tools.as_ref().and_then(|dir| dir.path().file_name()?.to_str()),"#,
            // Bytes, straight from the cgroup. Null when it cannot be read.
            r#""memory_bytes": slot.group.read("memory.current").parse::<u64>().ok(),"#,
            r#""tasks": slot.group.read("pids.current").parse::<u32>().ok()"#,
            r#""version": 1, "project": d.project.name(), "active": true,"#,
            r#""instances": rows"#,
        ],
    );
    pinned(
        "crates/runtime/src/project/services.rs",
        SUPERVISOR,
        &[
            r#"matches!(action, "start" | "stop" | "restart")"#,
            r#"return Ok(format!("{name}: {}\n", slot.state));"#,
            // The states a started instance reports.
            r#"b'S' if spec.healthcheck.is_none() => "running", b'S' => "checking", b'H' => "healthy", b'U' => "unhealthy","#,
        ],
    );
    pinned(
        "crates/runtime/src/project/inspect.rs",
        INSPECT,
        &[
            r#"json!({"version":1,"project":name,"active":false,"instances":[]})"#,
            r#"row["log_end"] = end.into(); row["log"] = text.into();"#,
            r#"Err(error) => row["log_error"] = error.to_string().into(),"#,
        ],
    );
    // Where the launcher looks is where the installer puts the command, and the
    // installer refuses root. Its last place is where a system package puts it.
    pinned(
        "scripts/linux-packages.py",
        PACKAGES,
        &["Entry('usr/bin/locker', 0o777, link='../lib/locker/locker'),"],
    );
    assert!(
        LAUNCHER.contains(r#"if [ ! -x "$bin" ]; then bin=/usr/bin/locker; fi; "#),
        "the launcher no longer looks where the packages put the command"
    );
    pinned(
        "packaging/install.sh",
        INSTALLER,
        &[
            r#"bin="$HOME/.local/bin" cli="$bin/locker""#,
            r#"[ "$(id -u)" != 0 ] || fail "Run as a regular user."#,
        ],
    );
    // Desktop sends the same launcher and the same three commands.
    assert!(
        DESKTOP.contains(LAUNCHER),
        "desktop/src/ssh.rs changed its launcher"
    );
    pinned(
        "desktop/src/ssh.rs",
        DESKTOP,
        &[
            r#"run(alias, &["local", "list"])"#,
            r#"run(alias, &["service", action, name, "-p", project])"#,
            r#"run(alias, &["inspect", "-p", project, "--logs"])"#,
        ],
    );
    // The records the apps receive, mirrored by `Inventory` below.
    pinned(
        "mobile/ffi/src/lib.rs",
        BINDINGS,
        &[
            "pub struct Service { pub project: String, pub name: String, pub image: Option<String>, \
             pub state: String, pub memory_bytes: Option<u64>, pub tasks: Option<u64>, pub restarts: Option<u64>, }",
            "struct Raw { revision_id: u64, projects: Vec<Project>, instances: Vec<Service>, \
             images: Option<u64>, volumes: Option<u64>, }",
            "struct Project { name: String, legacy: Option<bool>, unavailable: Option<bool>, }",
            ".filter(|p| p.legacy == Some(true) || p.unavailable == Some(true))",
        ],
    );
}

/// One instance inside the stand-in supervisor.
struct Slot {
    name: &'static str,
    service: &'static str,
    image: &'static str,
    healthcheck: bool,
    egress: bool,
    state: &'static str,
    pid: Option<u32>,
    tools: Option<String>,
    restarts: u32,
    /// None stands for a log file that cannot be opened.
    log: Option<&'static str>,
}

impl Slot {
    /// `Slot::halt` in services.rs.
    fn halt(&mut self) {
        self.tools = None;
        self.state = "stopped";
        self.pid = None;
    }

    /// `Slot::launch` in services.rs, for a start or restart: a new process, a
    /// new tools folder, and one more restart counted.
    fn launch(&mut self, serial: u32) {
        self.tools = Some(format!("desk-{serial:024}"));
        self.pid = Some(4100 + serial);
        self.state = "starting";
        self.restarts += 1;
    }
}

/// A Linux account with Locker 0.2.17 and four projects: `busy` and `old`
/// whose supervisors cannot be read, `parked` which was taken down, and `shop`.
struct World {
    installed: bool,
    /// Nothing was ever started here.
    fresh: bool,
    /// `locker down -p shop` ran.
    down: bool,
    uplink: bool,
    slots: Vec<Slot>,
    launches: u32,
    commands: Vec<String>,
}

impl World {
    fn new() -> Self {
        let slot = |name, service, image, healthcheck, state: &'static str, serial: u32| {
            let live = state != "exited";
            Slot {
                name,
                service,
                image,
                healthcheck,
                egress: name == "db",
                state,
                pid: live.then_some(4100 + serial),
                tools: live.then(|| format!("desk-{serial:024}")),
                restarts: 0,
                log: None,
            }
        };
        // The supervisor keeps its instances in name order.
        let mut slots = vec![
            slot("db", "db", "postgres:17", false, "running", 1),
            slot("job", "job", "alpine:3.22", false, "exited", 2),
            // Two replicas of `web`, which has a health check.
            slot("web-1", "web", "nginx:1.29", true, "healthy", 3),
            slot("web-2", "web", "nginx:1.29", true, "healthy", 4),
        ];
        slots[0].log = Some("database system is ready to accept connections\n");
        slots[2].log = Some("ready on :8080\n");
        slots[3].log = Some("ready on :8080\n");
        Self {
            installed: true,
            fresh: false,
            down: false,
            uplink: true,
            slots,
            launches: 4,
            commands: vec![],
        }
    }

    /// Time passes: each started instance reports in (`S`, then `H` when it
    /// has a health check).
    fn settle(&mut self) {
        for slot in &mut self.slots {
            if slot.state == "starting" {
                slot.state = if slot.healthcheck {
                    "healthy"
                } else {
                    "running"
                };
            }
        }
    }

    fn slot(&self, name: &str) -> &Slot {
        self.slots.iter().find(|slot| slot.name == name).unwrap()
    }

    /// `Supervisor::inspect` in services.rs, key for key.
    fn inspect7(&self) -> Value {
        let rows: Vec<Value> = self
            .slots
            .iter()
            .map(|slot| {
                json!({
                    "name": slot.name, "service": slot.service, "image": slot.image,
                    "manifest": format!("sha256:{}", "ab".repeat(32)),
                    "addresses": {"default": "10.89.0.2"}, "aliases": {"default": []},
                    "isolated": false, "egress": slot.egress,
                    "ports": [{"host": 8080, "container": 80}], "volumes": [], "memory_mb": null,
                    "cpus": null, "pids": null, "state": slot.state,
                    "pid": slot.pid, "restarts": slot.restarts,
                    "tools": slot.tools,
                    "cpu_us": 1250000,
                    // The cgroup outlives a stop. An unreadable counter is null.
                    "memory_bytes": match slot.state {
                        "exited" => Value::Null,
                        "stopped" => 0.into(),
                        _ => 7340032.into(),
                    },
                    "tasks": if slot.pid.is_some() { 5 } else { 0 }
                })
            })
            .collect();
        json!({
            "version": 1, "project": "shop", "active": true,
            "network_revision": "1766700000000000001", "paused": [],
            "sample_ms": 1766700000000u64,
            "instances": rows
        })
    }

    /// `locker local list`: `inventory` in the runtime's local.rs, then
    /// src/local.rs adds `files` and prints one line.
    fn local_list(&self) -> String {
        let (mut projects, mut volumes, mut images) = (vec![], vec![], vec![]);
        if !self.fresh {
            projects.push(json!({"project":"busy", "unavailable":true, "instances":[]}));
            projects.push(json!({"project":"old", "active":true, "legacy":true, "instances":[]}));
            if !self.down {
                projects.push(self.inspect7());
            }
            // Volumes are listed for every project that was ever started.
            volumes.push(json!({"project":"parked","name":"cache","id":"64769-131-1766700000-0"}));
            volumes.push(json!({"project":"shop","name":"data","id":"64769-132-1766700000-0"}));
            // Only the count is read.
            for name in [
                "docker.io/library/nginx:1.29",
                "docker.io/library/postgres:17",
            ] {
                images.push(
                    json!({"name":name,"manifest":format!("sha256:{}", "cd".repeat(32)),
                    "source":null,"busy":true,"local":false}),
                );
            }
        }
        let mut inventory =
            json!({"version":1,"projects":projects,"volumes":volumes,"images":images});
        inventory["files"] = Value::Array(vec![]);
        format!("{inventory}\n")
    }

    /// `locker inspect -p PROJECT --logs`: `run` in inspect.rs.
    fn inspect_logs(&self, project: &str) -> String {
        if self.fresh || self.down || project != "shop" {
            let idle = json!({"version":1,"project":project,"active":false,"instances":[]});
            return format!("{idle}\n");
        }
        let mut data = self.inspect7();
        let rows = data["instances"].as_array_mut().unwrap();
        for (row, slot) in rows.iter_mut().zip(&self.slots) {
            match slot.log {
                Some(text) => {
                    row["log_end"] = text.len().into();
                    row["log"] = text.into();
                }
                None => row["log_error"] = "No such file or directory (os error 2)".into(),
            }
        }
        format!("{data}\n")
    }

    /// The `service7` request in services.rs.
    fn service7(&mut self, action: &str, name: &str) -> Result<String, &'static str> {
        let serial = self.launches + 1;
        let uplink = self.uplink;
        let slot = self
            .slots
            .iter_mut()
            .find(|slot| slot.name == name)
            .ok_or("unknown local instance")?;
        if action == "start" && slot.pid.is_some() {
            return Err("instance is already running");
        }
        if action != "stop" && slot.egress && !uplink {
            return Err("uplink unavailable, run locker up to recreate the service");
        }
        slot.halt();
        if action != "stop" {
            slot.launch(serial);
            self.launches = serial;
        }
        Ok(format!("{name}: {}\n", slot.state))
    }

    /// Returns stdout, stderr and the exit code for one remote command.
    fn answer(&mut self, command: &str) -> (String, String, u32) {
        self.commands.push(command.to_owned());
        let Some(args) = command
            .strip_prefix(LAUNCHER)
            .and_then(|rest| rest.strip_prefix(' '))
        else {
            return (String::new(), "not the Desktop launcher".into(), 1);
        };
        if !self.installed {
            // What dash says when `exec` finds no file. Bash also exits 127.
            let none = "sh: 1: exec: /usr/bin/locker: not found\n";
            return (String::new(), none.into(), 127);
        }
        let refused = |error: &str| (String::new(), format!("locker: {error}\n"), 125);
        match args.split(' ').collect::<Vec<_>>().as_slice() {
            ["local", "list"] => (self.local_list(), String::new(), 0),
            ["inspect", "-p", project, "--logs"] => (self.inspect_logs(project), String::new(), 0),
            [
                "service",
                action @ ("start" | "stop" | "restart"),
                instance,
                "-p",
                project,
            ] => {
                if self.fresh || self.down || *project != "shop" {
                    return refused("no local supervisor: No such file or directory (os error 2)");
                }
                match self.service7(action, instance) {
                    Ok(told) => (told, String::new(), 0),
                    Err(error) => refused(error),
                }
            }
            // The argument parser's own exit code.
            _ => (String::new(), "error: unrecognized subcommand\n".into(), 2),
        }
    }
}

#[derive(Clone)]
struct Host {
    world: Arc<Mutex<World>>,
    pending: HashMap<ChannelId, String>,
}

impl server::Server for Host {
    type Handler = Self;
    fn new_client(&mut self, _: Option<SocketAddr>) -> Self {
        self.clone()
    }
}

impl server::Handler for Host {
    type Error = russh::Error;

    /// Trusting a device is covered in machine.rs. Every key signs in here.
    async fn auth_publickey(
        &mut self,
        _: &str,
        _: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        _: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.pending
            .insert(channel, String::from_utf8_lossy(data).into_owned());
        session.channel_success(channel)
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Some(command) = self.pending.remove(&channel) else {
            return Ok(());
        };
        let (out, err, code) = self.world.lock().unwrap().answer(&command);
        session.data(channel, out.into_bytes())?;
        if !err.is_empty() {
            session.extended_data(channel, 1, err.into_bytes())?;
        }
        session.exit_status_request(channel, code)?;
        session.eof(channel)?;
        session.close(channel)
    }
}

async fn machine() -> (u16, Arc<Mutex<World>>) {
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let mut config = server::Config::default();
    config.keys = vec![key];
    config.auth_rejection_time = std::time::Duration::ZERO;
    let world = Arc::new(Mutex::new(World::new()));
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut host = Host {
        world: world.clone(),
        pending: HashMap::new(),
    };
    tokio::spawn(async move {
        let _ = host.run_on_socket(Arc::new(config), &listener).await;
    });
    (port, world)
}

/// The app with that machine saved, and the list revision to read it with.
async fn phone(port: u16, dir: &Path) -> Result<(Remote, u64)> {
    let mut app = Remote::load(dir)?;
    let key = Remote::probe("127.0.0.1", port).await?["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let listed = app.add("Shop server", "127.0.0.1", port, "deploy", &key)?;
    Ok((app, listed["revision"].as_u64().unwrap()))
}

/// The same records `mobile/ffi/src/lib.rs` decodes a view into.
#[derive(Deserialize)]
struct Service {
    project: String,
    name: String,
    image: Option<String>,
    state: String,
    memory_bytes: Option<u64>,
    tasks: Option<u64>,
    restarts: Option<u64>,
}

#[derive(Deserialize)]
struct Project {
    name: String,
    legacy: Option<bool>,
    unavailable: Option<bool>,
}

#[derive(Deserialize)]
struct Inventory {
    revision_id: u64,
    projects: Vec<Project>,
    instances: Vec<Service>,
    images: Option<u64>,
    volumes: Option<u64>,
}

fn instance<'a>(view: &'a Value, name: &str) -> &'a Value {
    view["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .unwrap()
}

fn last(world: &Mutex<World>) -> String {
    world.lock().unwrap().commands.last().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_the_inventory_the_real_command_prints() -> Result<()> {
    let (port, world) = machine().await;
    let dir = tempfile::tempdir()?;
    let (mut app, list) = phone(port, dir.path()).await?;

    let view = app.view(0, list).await?;
    assert_eq!(
        world.lock().unwrap().commands,
        [format!("{LAUNCHER} local list")]
    );

    let typed: Inventory = serde_json::from_value(view.clone())?;
    assert!(typed.revision_id > 0);
    let projects: Vec<_> = typed.projects.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(projects, ["busy", "old", "shop"]);
    // The apps say these two could not be read instead of leaving them out.
    let unread: Vec<_> = typed
        .projects
        .iter()
        .filter(|p| p.legacy == Some(true) || p.unavailable == Some(true))
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(unread, ["busy", "old"]);
    // One volume belongs to a project that is down, so it has no project row.
    assert_eq!((typed.images, typed.volumes), (Some(2), Some(2)));
    let rows: Vec<_> = typed
        .instances
        .iter()
        .map(|s| (s.project.as_str(), s.name.as_str(), s.state.as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            ("shop", "db", "running"),
            ("shop", "job", "exited"),
            // A service with a health check never reports `running`.
            ("shop", "web-1", "healthy"),
            ("shop", "web-2", "healthy"),
        ]
    );
    let db = &typed.instances[0];
    assert_eq!(db.image.as_deref(), Some("postgres:17"));
    assert_eq!(
        (db.memory_bytes, db.tasks, db.restarts),
        (Some(7340032), Some(5), Some(0))
    );
    assert_eq!(typed.instances[1].memory_bytes, None);

    // The real command prints these two only when true. Otherwise they are absent.
    assert_eq!(view["projects"][0]["unavailable"], true);
    assert_eq!(view["projects"][1]["legacy"], true);
    assert!(
        view["projects"][2]["legacy"].is_null() && view["projects"][2]["unavailable"].is_null()
    );
    assert!(instance(&view, "db")["pid"].is_u64() && instance(&view, "job")["pid"].is_null());
    assert!(
        view["instances"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["tools"].is_null()),
        "launch tokens never reach the app shell"
    );

    // `locker down -p shop`: the project leaves the list, its volume stays.
    world.lock().unwrap().down = true;
    let typed: Inventory = serde_json::from_value(app.view(0, list).await?)?;
    assert_eq!(
        (typed.projects.len(), typed.instances.len(), typed.volumes),
        (2, 0, Some(2))
    );

    // An account that never started anything.
    world.lock().unwrap().fresh = true;
    let typed: Inventory = serde_json::from_value(app.view(0, list).await?)?;
    assert!(typed.projects.is_empty() && typed.instances.is_empty());
    assert_eq!((typed.images, typed.volumes), (Some(0), Some(0)));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn stops_starts_and_restarts_one_replica() -> Result<()> {
    let (port, world) = machine().await;
    let dir = tempfile::tempdir()?;
    let (mut app, list) = phone(port, dir.path()).await?;
    let revision = |view: &Value| view["revision_id"].as_u64().unwrap();

    let view = app.view(0, list).await?;
    app.service(0, revision(&view), "shop", "web-2", "stop")
        .await?;
    assert_eq!(
        last(&world),
        format!("{LAUNCHER} service stop web-2 -p shop")
    );
    let view = app.view(0, list).await?;
    let row = instance(&view, "web-2");
    assert_eq!(
        (&row["state"], &row["pid"], &row["memory_bytes"]),
        (&json!("stopped"), &Value::Null, &json!(0))
    );
    assert_eq!(instance(&view, "web-1")["state"], "healthy");

    // The real command answers `web-2: starting`, and the next list still says
    // so until the container reports in. A start counts as a restart.
    app.service(0, revision(&view), "shop", "web-2", "start")
        .await?;
    assert_eq!(
        last(&world),
        format!("{LAUNCHER} service start web-2 -p shop")
    );
    let view = app.view(0, list).await?;
    let row = instance(&view, "web-2");
    assert_eq!(
        (&row["state"], &row["restarts"]),
        (&json!("starting"), &json!(1))
    );
    assert!(row["pid"].is_u64());

    // Reporting in moves the state, which spends the view taken before it.
    world.lock().unwrap().settle();
    let error = app
        .service(0, revision(&view), "shop", "web-2", "restart")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("changed"), "{error}");
    assert_eq!(last(&world), format!("{LAUNCHER} local list"));

    let view = app.view(0, list).await?;
    assert_eq!(instance(&view, "web-2")["state"], "healthy");
    let before = world.lock().unwrap().slot("web-2").tools.clone();
    app.service(0, revision(&view), "shop", "web-2", "restart")
        .await?;
    assert_eq!(
        last(&world),
        format!("{LAUNCHER} service restart web-2 -p shop")
    );
    let world = world.lock().unwrap();
    let slot = world.slot("web-2");
    assert_eq!((slot.state, slot.restarts), ("starting", 2));
    assert_ne!(slot.tools, before);
    assert_eq!(
        world
            .commands
            .iter()
            .filter(|c| c.contains(" service "))
            .count(),
        3
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_logs_and_names_what_went_wrong() -> Result<()> {
    let (port, world) = machine().await;
    let dir = tempfile::tempdir()?;
    let (mut app, list) = phone(port, dir.path()).await?;
    let seen = app.view(0, list).await?["revision_id"].as_u64().unwrap();

    let log = app.logs(0, seen, "shop", "db").await?;
    assert_eq!(last(&world), format!("{LAUNCHER} inspect -p shop --logs"));
    assert_eq!(
        log["log"],
        "database system is ready to accept connections\n"
    );
    assert_eq!(log["log_end"], 47);
    // Absent in the real reply, not null. Both read the same.
    assert!(log["log_error"].is_null());

    // A log that cannot be opened comes back as an error with no text.
    let log = app.logs(0, seen, "shop", "job").await?;
    assert!(log["log"].is_null() && log["log_end"].is_null());
    assert_eq!(log["log_error"], "No such file or directory (os error 2)");

    // The project was taken down after it was listed: an empty, successful reply.
    world.lock().unwrap().down = true;
    let error = app.logs(0, seen, "shop", "db").await.unwrap_err();
    assert!(
        error.to_string().contains("Instance unavailable"),
        "{error}"
    );
    world.lock().unwrap().down = false;

    // A refusal from the supervisor is exit 125 with `locker: ...` on stderr.
    world.lock().unwrap().uplink = false;
    let error = app
        .service(0, seen, "shop", "db", "restart")
        .await
        .unwrap_err();
    let told = explain(&error);
    assert_eq!(told["code"], "error");
    assert!(
        told["message"]
            .as_str()
            .unwrap()
            .contains("locker: uplink unavailable, run locker up"),
        "{told}"
    );
    assert_eq!(world.lock().unwrap().slot("db").state, "running");

    // Only exit 127 from the shell means there is no command to run.
    world.lock().unwrap().installed = false;
    let error = app.view(0, list).await.unwrap_err();
    assert_eq!(explain(&error)["code"], "missing");
    Ok(())
}

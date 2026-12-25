//! Remote connections only remember SSH aliases or paths to operator files.
//! All control arguments and review tokens stay on the Rust side of the bridge.
use super::*;
use serde::Serialize;
use std::{collections::BTreeMap, ffi::OsString};

#[path = "operations.rs"]
mod operations;
#[cfg(test)]
#[path = "remote_test.rs"]
mod remote_test;
#[path = "runtime.rs"]
mod runtime;
#[path = "ssh.rs"]
mod ssh;
#[path = "storage.rs"]
mod storage;
#[path = "traffic.rs"]
mod traffic;

#[derive(Serialize, Deserialize, Clone, PartialEq)]
enum Profile {
    Fleet {
        project: String,
        identity: PathBuf,
        pin: String,
        #[serde(default)]
        managed: BTreeMap<String, (String, u64)>,
    },
    Host {
        alias: String,
    },
}

impl Profile {
    fn summary(&self) -> Value {
        match self {
            Self::Fleet { project, pin, .. } => {
                json!({"name":project,"kind":"fleet","fingerprint":pin.chars().take(10).collect::<String>()})
            }
            Self::Host { alias } => json!({"name":alias,"kind":"host"}),
        }
    }
    fn bind(&self, cli: &mut Command) -> Result<()> {
        let Self::Fleet { identity, pin, .. } = self else {
            bail!("Choose a native cluster")
        };
        ensure!(
            operator_path(identity) && !pin.is_empty(),
            "Reconnect this operator file"
        );
        cli.env("LOCKER_FLEET_IDENTITY", identity)
            .args(["--pin", pin]);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Connections {
    next_check: Option<std::time::Instant>,
    engine: runtime::Manager,
    storage: storage::Manager,
    gateways: BTreeMap<String, traffic::Listener>,
    path: PathBuf,
    profiles: Vec<Profile>,
    list_id: u64,
    current: Option<Snapshot>,
    review: Option<Pending>,
    setup: Option<(u64, PathBuf, String)>,
    upload: Option<operations::Upload>,
    delivery: Option<(u64, usize, Value)>,
    tool: Option<operations::Tool>,
    retry_cleanup: Option<std::time::Instant>,
}
struct Snapshot {
    index: usize,
    revision: u64,
    data: Value,
}
struct Pending {
    index: usize,
    revision: u64,
    args: Vec<OsString>,
    token: String,
}

pub(super) fn operator_path(path: &Path) -> bool {
    path.is_absolute()
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("locker-id"))
}

fn query(cli: &mut Command) -> Result<Value> {
    let out = cli.output().context("Starting the fleet operator")?;
    if !out.status.success() {
        bail!(
            "{}",
            String::from_utf8_lossy(&out.stderr)
                .trim()
                .chars()
                .take(1400)
                .collect::<String>()
        );
    }
    let result: Value = serde_json::from_slice(&out.stdout).context("Unexpected fleet response")?;
    ensure!(
        result["version"] == 1 && result["project"].is_string(),
        "Incompatible fleet response"
    );
    Ok(result)
}

impl Connections {
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join("connections.json");
        let profiles = if path.try_exists()? {
            serde_json::from_slice::<Vec<Profile>>(&fs::read(&path)?)
                .context("Reading saved connections")?
        } else {
            vec![]
        };
        Ok(Self {
            profiles,
            path,
            ..Default::default()
        })
    }

    fn save(&mut self, profiles: Vec<Profile>) -> Result<()> {
        ensure!(profiles.len() <= 32, "Save up to 32 connections");
        fs::write(&self.path, serde_json::to_vec(&profiles)?)?;
        self.next_check = None;
        self.profiles = profiles;
        Ok(())
    }

    fn list(&mut self, id: u64) -> Value {
        self.engine.clear_review();
        self.storage.clear();
        self.current = None;
        self.review = None;
        self.setup = None;
        self.upload = None;
        self.delivery = None;
        self.tool = None;
        self.retry_cleanup = None;
        self.list_id = id;
        let profiles: Vec<_> = self
            .profiles
            .iter()
            .map(|p| {
                let mut v = p.summary();
                if let Profile::Fleet { pin, .. } = p
                    && let Some(g) = self.gateways.get_mut(pin)
                {
                    v["listening"] = g
                        .status()
                        .map(|s| s["live"].clone())
                        .unwrap_or(Value::Bool(true));
                }
                v
            })
            .collect();
        json!({"revision":id,"profiles":profiles})
    }

    fn register(&mut self, profile: Profile, id: u64) -> Result<Value> {
        let mut next = self.profiles.clone();
        next.retain(|p| p != &profile);
        next.insert(0, profile);
        self.save(next)?;
        Ok(self.list(id))
    }

    pub(super) fn enroll(&mut self, path: PathBuf, mut cli: Command, id: u64) -> Result<Value> {
        ensure!(
            operator_path(&path) && path.is_file(),
            "Choose operator.locker-id"
        );
        let data = query(
            cli.env("LOCKER_NO_UPDATE", "1")
                .env("LOCKER_FLEET_IDENTITY", &path)
                .arg("--identity-info"),
        )?;
        let project = data["project"].as_str().unwrap().to_owned();
        let pin = data["pin"]
            .as_str()
            .context("Missing operator fingerprint")?
            .to_owned();
        let managed = self
            .profiles
            .iter()
            .find_map(|p| match p {
                Profile::Fleet {
                    identity,
                    managed,
                    pin: old,
                    ..
                } if identity == &path && old == &pin => Some(managed.clone()),
                _ => None,
            })
            .unwrap_or_default();
        self.register(
            Profile::Fleet {
                managed,
                project,
                identity: path,
                pin,
            },
            id,
        )
    }

    pub fn dispatch(&mut self, req: Request, mut cli: Command) -> Result<Value> {
        use Op::*;
        cli.env("LOCKER_NO_UPDATE", "1");
        if matches!(req.op, Runtimeapply | Storageapply) {
            self.next_check = None;
        }
        if matches!(req.op, Storageopen | Storageapply | Storageprogress) {
            return self.storage_command(req, cli);
        }
        if self.storage.busy()
            && !matches!(
                req.op,
                Remotes | Remoteview | Remotelogs | Runtimeprogress | Stopgateway
            )
        {
            bail!("Wait for the storage operation to finish")
        }
        if matches!(req.op, Runtimeplan | Runtimeapply | Runtimeprogress) {
            return self.runtime(req, cli);
        }
        if self.engine.busy() && !matches!(req.op, Remotes | Remoteview | Remotelogs | Stopgateway)
        {
            bail!("Wait for remote runtime maintenance to finish")
        }
        match req.op {
            Remotes => return Ok(self.list(req.id)),
            Setupfleet => {
                self.setup = None;
                let Some(file) = rfd::FileDialog::new()
                    .set_title("Create a native Locker cluster")
                    .add_filter("Locker project", &["toml"])
                    .pick_file()
                else {
                    return Ok(Value::Null);
                };
                return self.setup(cli, file, req.id);
            }
            Createfleet => return self.create(cli, req),
            Nodelist | Provision => return self.delivery(cli, req),
            Addfleet => {
                let Some(file) = rfd::FileDialog::new()
                    .set_title("Connect a native Locker cluster")
                    .add_filter("Operator identity", &["locker-id"])
                    .pick_file()
                else {
                    return Ok(Value::Null);
                };
                return self.enroll(file, cli, req.id);
            }
            Addhost => {
                let alias = req.value.context("Enter an SSH alias")?;
                ssh::validate_alias(&alias)?;
                return self.register(Profile::Host { alias }, req.id);
            }
            _ => (),
        }
        let index = req.index.context("Select a saved connection")?;
        let profile = self.profiles.get(index).context("Unknown connection")?;
        if matches!(req.op, Stopgateway) {
            let Profile::Fleet { pin, project, .. } = profile else {
                bail!("Choose a cluster")
            };
            ensure!(
                req.revision == Some(self.list_id) && req.confirm.as_ref() == Some(project),
                "Confirm the project and connection"
            );
            self.gateways
                .remove(pin)
                .context("No Desktop gateway for this cluster")?;
            return Ok(json!({"stopped":true}));
        }
        if matches!(req.op, Forgetremote | Remoteview) {
            ensure!(
                req.revision == Some(self.list_id),
                "Connections changed. Reopen Remotes."
            );
            self.review = None;
            self.current = None;
            self.upload = None;
            if matches!(req.op, Forgetremote) {
                if let Profile::Fleet { pin, .. } = profile
                    && let Some(g) = self.gateways.get_mut(pin)
                {
                    ensure!(
                        g.status()?["live"] != true,
                        "Stop the local gateway before forgetting this cluster"
                    );
                    self.gateways.remove(pin);
                }
                runtime::forget(&self.path, profile)?;
                storage::forget(&self.path, profile)?;
                let mut next = self.profiles.clone();
                next.remove(index);
                self.save(next)?;
                return Ok(self.list(req.id));
            }
            let mut data = match profile {
                Profile::Fleet { project, .. } => {
                    profile.bind(&mut cli)?;
                    if req.value.as_deref() == Some("storage") {
                        cli.arg("--storage");
                    } else if req.value.as_deref() == Some("traffic") {
                        cli.arg("--traffic");
                    }
                    let view = query(&mut cli)?;
                    ensure!(
                        view["project"] == *project
                            && view["nodes"].is_array()
                            && view["services"].is_array()
                            && view["tasks"].is_array(),
                        "Invalid cluster view"
                    );
                    view
                }
                Profile::Host { alias } => ssh::inventory(alias)?,
            };
            if let Profile::Fleet { pin, .. } = profile {
                if let Some(g) = self.gateways.get_mut(pin) {
                    data["local_gateway"] = g.status()?;
                }
                self.cleanup(index, &mut data)?;
            }
            self.current = Some(Snapshot {
                index,
                revision: req.id,
                data: data.clone(),
            });
            if let Some(t) = data.get_mut("traffic") {
                t["fingerprint"].take();
            }
            if let Some(instances) = data["instances"].as_array_mut() {
                for item in instances {
                    item["tools"].take();
                }
            }
            if let Some(tasks) = data["tasks"].as_array_mut() {
                for task in tasks {
                    task["key"].take();
                }
            }
            data["revision_id"] = req.id.into();
            data["cancel"] = data["cancel"].is_string().into();
            return Ok(data);
        }
        if matches!(req.op, Submithost) {
            return self.submit_host(cli, req);
        }
        if matches!(req.op, Submitfleet) {
            let pending = self.review.take().context("Review the change first")?;
            ensure!(
                pending.index == index && req.revision == Some(pending.revision),
                "Stale cluster review"
            );
            profile.bind(&mut cli)?;
            self.current = None;
            return query(cli.args(pending.args).arg("--expect").arg(pending.token));
        }
        let current = self
            .current
            .as_ref()
            .filter(|s| s.index == index && req.revision == Some(s.revision))
            .context("Remote state changed. Refresh before continuing.")?;
        if matches!(req.op, Remotelogs) {
            return self.logs(cli, req);
        }
        if let Profile::Host { alias } = profile {
            if matches!(req.op, Reviewhost) {
                let Some(file) = rfd::FileDialog::new()
                    .set_title("Preview a standalone deployment")
                    .add_filter("Locker or Compose project", &["toml", "yml", "yaml"])
                    .pick_file()
                else {
                    return Ok(Value::Null);
                };
                return self.host_preview(cli, index, file, req.id);
            }
            ensure!(matches!(req.op, Hostservice), "Select a native cluster");
            let view = &self.current.take().unwrap().data;
            return ssh::control(alias, view, &req);
        }
        profile.bind(&mut cli)?;
        self.review = None;
        let args: Vec<OsString> = match req.op {
            Reviewnode => {
                ensure!(
                    current.data["pending"] == false && current.data["phase"] != "idle",
                    "Deploy the project and wait for any changes to finish first."
                );
                let name = req.instance.context("Choose a node")?;
                ensure!(
                    name.len() <= 63
                        && !name.is_empty()
                        && !name.starts_with(['-', '_'])
                        && name.bytes().all(|c| c.is_ascii_lowercase()
                            || c.is_ascii_digit()
                            || b"_-".contains(&c)),
                    "Enter a valid node name"
                );
                let nodes = current.data["nodes"].as_array().context("Missing roster")?;
                let exists = nodes.iter().any(|n| n["name"] == name);
                if let Some(address) = req.value {
                    let addr: std::net::SocketAddr =
                        address.parse().context("Use an IP address and port")?;
                    let slots = req.replicas.context("Enter slots")?;
                    ensure!(
                        !exists && (1..=64).contains(&slots),
                        "Use a new name and 1–64 slots"
                    );
                    vec![
                        "--add-node".into(),
                        name.into(),
                        "--address".into(),
                        addr.to_string().into(),
                        "--slots".into(),
                        slots.to_string().into(),
                    ]
                } else {
                    ensure!(exists && nodes.len() > 3, "Keep at least three voters");
                    vec!["--remove-node".into(), name.into()]
                }
            }
            Startgateway => {
                let Profile::Fleet { pin, .. } = profile else {
                    bail!("Choose a cluster")
                };
                if let Some(g) = self.gateways.get_mut(pin) {
                    ensure!(
                        g.status()?["live"] != true,
                        "A gateway is running here already"
                    );
                }
                self.gateways.insert(
                    pin.clone(),
                    traffic::Listener::start(cli, &current.data, &req)?,
                );
                return Ok(json!({"starting":true}));
            }
            Reviewtraffic => vec![
                "--traffic-change".into(),
                traffic::change(&current.data, &req)?,
            ],
            Reviewscale => {
                let service = req.instance.context("Choose a service")?;
                let count = req.replicas.context("Enter a replica count")?;
                ensure!(
                    !current.data["pending"].as_bool().unwrap_or(true)
                        && (1..=64).contains(&count)
                        && current.data["services"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|s| s["name"] == service
                                && s["stateful"] == false
                                && s["autoscale"].is_null()
                                && s["replicas"] != count),
                    "Choose a stateless service and a new count from 1 to 64. Edit automatic bounds in locker.toml."
                );
                vec![
                    "--scale".into(),
                    service.into(),
                    "--replicas".into(),
                    count.to_string().into(),
                ]
            }
            Reviewfleet => {
                let Some(file) = rfd::FileDialog::new()
                    .set_title("Preview a native fleet deployment")
                    .add_filter("Locker project", &["toml"])
                    .pick_file()
                else {
                    return Ok(Value::Null);
                };
                ensure!(
                    file.is_absolute() && file.is_file(),
                    "Select a project file"
                );
                vec!["--file".into(), file.into_os_string()]
            }
            Cancelrollout => {
                let token = current.data["cancel"]
                    .as_str()
                    .context("No rollback available")?
                    .to_owned();
                self.current = None;
                return query(cli.arg("--cancel").arg(token));
            }
            _ => bail!("Unsupported remote action"),
        };
        self.preview(cli, index, req.id, args)
    }

    fn preview(
        &mut self,
        mut cli: Command,
        index: usize,
        id: u64,
        args: Vec<OsString>,
    ) -> Result<Value> {
        let mut data = query(cli.args(&args))?;
        let token = data["review"]
            .take()
            .as_str()
            .context("Missing review token")?
            .to_owned();
        if data["changed"] == true {
            self.review = Some(Pending {
                index,
                revision: id,
                args,
                token,
            });
        }
        data["revision_id"] = id.into();
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn send(c: &mut Connections, cli: &Path, args: Value) -> Result<Value> {
        let mut cmd = Command::new(cli);
        cmd.args(["fleet", "console"]);
        c.dispatch(serde_json::from_value(args)?, cmd)
    }
    #[test]
    fn no_cross_target_or_stale_writes() {
        let mut c = Connections {
            profiles: vec![
                Profile::Host {
                    alias: "test".into(),
                },
                Profile::Host {
                    alias: "other".into(),
                },
            ],
            current: Some(Snapshot {
                index: 0,
                revision: 13,
                data: json!({"instances":[]}),
            }),
            ..Default::default()
        };
        for msg in [
            json!({"id":14,"op":"hostservice","index":1,"revision":13}),
            json!({"id":14,"op":"hostservice","index":0,"revision":12}),
            json!({"id":14,"op":"hostservice","index":0,"revision":13,"instance":"web","project":"missing","value":"stop"}),
            json!({"id":14,"op":"submitfleet","index":0,"revision":13}),
            json!({"id":14,"op":"cancelrollout","index":1,"revision":13}),
            json!({"id":14,"op":"forgetremote","index":1,"revision":12}),
            json!({"id":14,"op":"addfleet","path":"/tmp/key.locker-id"}),
            json!({"id":14,"op":"remotelogs","index":1,"revision":13}),
            json!({"id":14,"op":"remotelogs","index":0,"revision":12}),
            json!({"id":14,"op":"createfleet","revision":13}),
            json!({"id":14,"op":"provision","index":0,"value":"host","instance":"other","revision":13}),
            json!({"id":14,"op":"reviewnode","index":1,"revision":13}),
            json!({"id":14,"op":"submithost","index":0,"revision":13}),
            json!({"id":14,"op":"reviewhost","index":1,"revision":13}),
        ] {
            assert!(send(&mut c, Path::new(""), msg).is_err())
        }
        c.review = Some(Pending {
            index: 0,
            revision: 25,
            args: vec![],
            token: "secret".into(),
        });
        assert!(
            send(
                &mut c,
                Path::new(""),
                json!({"id":26,"op":"submitfleet","index":1,"revision":25})
            )
            .is_err()
        );
        assert!(c.review.is_none());
    }

    #[test]
    #[ignore = "Read-only. Set LOCKER_TEST_CLI and LOCKER_TEST_OPERATOR for an enrolled fleet"]
    fn connected_fleet() -> Result<()> {
        let cli = PathBuf::from(env::var_os("LOCKER_TEST_CLI").context("Set LOCKER_TEST_CLI")?);
        let Some(operator) = env::var_os("LOCKER_TEST_OPERATOR") else {
            return Ok(());
        };
        let file = PathBuf::from(operator);
        let dir = env::temp_dir().join(format!("locker-operator-test-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let mut c = Connections::load(&dir)?;
        let mut cmd = Command::new(&cli);
        cmd.args(["fleet", "console"]);
        let added = c.enroll(file.clone(), cmd, 1)?;
        assert!(!added.to_string().contains("locker-id"));
        assert!(!added.to_string().contains("private"));
        let mut c = Connections::load(&dir)?;
        fs::remove_file(&c.path)?;
        fs::remove_dir(&dir)?;
        assert_eq!(c.list(1), added);
        let live = send(
            &mut c,
            &cli,
            json!({"id":2,"op":"remoteview","index":0,"revision":1,"value":"storage"}),
        )?;
        assert!(live["nodes"].as_array().unwrap().len() >= 3);
        assert_eq!(live["project"], added["profiles"][0]["name"]);
        assert!(live["storage"]["health"].is_string());
        assert!(live["cancel"].is_boolean());
        if let Some(file) = env::var_os("LOCKER_TEST_FLEET_FILE") {
            let mut cmd = cmd_for_preview(&cli);
            c.profiles[0].bind(&mut cmd)?;
            let review = c.preview(cmd, 0, 3, vec!["--file".into(), file])?;
            assert!(review["review"].is_null());
            assert!(review["replicas"].is_array());
            assert!(review["removed"].is_array());
        }
        Ok(())
    }

    fn cmd_for_preview(path: &Path) -> Command {
        let mut cmd = Command::new(path);
        cmd.args(["fleet", "console"]);
        cmd
    }

    #[test]
    #[ignore = "Requires a disposable deskhost75 project on LOCKER_TEST_SSH"]
    fn standalone_service_controls() -> Result<()> {
        let Ok(alias) = env::var("LOCKER_TEST_SSH") else {
            return Ok(());
        };
        let mut c = Connections {
            profiles: vec![Profile::Host { alias }],
            ..Default::default()
        };
        c.list(1);
        let cli = Path::new("unused");
        let snapshot = |c: &mut Connections, id: u64| -> Result<Value> {
            let d = send(
                c,
                cli,
                json!({"op":"remoteview","id":id,"index":0,"revision":1}),
            )?;
            let row = d["instances"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["project"] == "deskhost75" && s["name"] == "worker")
                .context("Missing test worker")?;
            ensure!(
                row["tools"].is_null() && row["image"] == "alpine:3.22",
                "Unexpected worker"
            );
            Ok(row.clone())
        };
        let initial = snapshot(&mut c, 2)?;
        ensure!(initial["state"] == "running", "Expected a running worker");
        for (rev, action) in [(2, "restart"), (4, "stop"), (6, "start")] {
            send(
                &mut c,
                cli,
                json!({"op":"hostservice","id":rev+1,"index":0,"revision":rev,"project":"deskhost75","instance":"worker","value":action}),
            )?;
            let next = snapshot(&mut c, rev + 2)?;
            ensure!(
                next["state"]
                    == if action == "stop" {
                        "stopped"
                    } else {
                        "running"
                    },
                "Unexpected state after {action}"
            );
            if action == "restart" {
                ensure!(
                    next["pid"] != initial["pid"],
                    "Restart did not replace the worker"
                );
            }
        }
        Ok(())
    }
}

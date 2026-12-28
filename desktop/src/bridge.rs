//! Only the OS picker and launch arguments add host paths. Terminal input
//! and file paths are scoped to a specific inspected guest launch.
#[path = "remote.rs"]
mod remote;
#[path = "setup.rs"]
mod setup;
#[path = "terminal.rs"]
mod terminal;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};
use terminal::Terminal;

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Op {
    Remotes,
    Runtimeplan,
    Runtimeapply,
    Runtimeprogress,
    Storageopen,
    Storageapply,
    Storageprogress,
    Addfleet,
    Setupfleet,
    Createfleet,
    Nodelist,
    Provision,
    Reviewnode,
    Reviewhost,
    Submithost,
    Remotelogs,
    Remoteterm,
    Addhost,
    Forgetremote,
    Remoteview,
    Reviewscale,
    Reviewtraffic,
    Startgateway,
    Stopgateway,
    Reviewfleet,
    Submitfleet,
    Cancelrollout,
    Hostservice,
    Init,
    Finishsetup,
    Pick,
    Select,
    Forget,
    Catalog,
    Attach,
    Pull,
    Verify,
    Untag,
    Createvolume,
    Removevolume,
    Pausebridge,
    Resumebridge,
    Refresh,
    Inspect,
    Files,
    Terminal,
    Termwrite,
    Termread,
    Termclose,
    Review,
    Apply,
    Down,
    Start,
    Stop,
    Restart,
    Reveal,
    Visit,
    Updates,
    Upgrade,
    Automatic,
    Manual,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: u64,
    op: Op,
    index: Option<usize>,
    revision: Option<u64>,
    value: Option<String>,
    project: Option<String>,
    instance: Option<String>,
    launch: Option<String>,
    change: Option<Value>,
    point: Option<String>,
    confirm: Option<String>,
    seconds: Option<u64>,
    rows: Option<u16>,
    replicas: Option<u16>,
    cols: Option<u16>,
    port: Option<u16>,
    #[serde(default)]
    logs: bool,
    #[serde(default)]
    install: bool,
}

#[derive(PartialEq)]
struct Review {
    manifest: Vec<u8>,
    revision: Value,
    plan: Value,
    preview: Value,
}

pub struct Bridge {
    remote: remote::Connections,
    cli: PathBuf,
    history: PathBuf,
    paths: Vec<PathBuf>,
    catalog: Value,
    selected: Option<(String, String)>,
    review: Option<Review>,
    live: Value,
    terminal: Option<Terminal>,
}

impl Bridge {
    pub fn maintenance_delay(&mut self) -> std::time::Duration {
        if let Some(delay) = self.remote.remaining() {
            return delay;
        }
        let cli = self.command(&["fleet", "console"]);
        self.remote.maintain(cli)
    }
    pub fn new(data: &Path) -> Result<Self> {
        let exe = env::current_exe()?;
        let cli = exe.with_file_name(format!("locker{}", env::consts::EXE_SUFFIX));
        // An installed app is away from its command: the Linux one sits in its
        // release, the Mac one is a copy in the user's Applications folder.
        // Resolve the installed Unix entry so an open window follows a
        // subsequent atomic upgrade.
        #[cfg(unix)]
        let cli = {
            let home = PathBuf::from(env::var_os("HOME").context("Missing HOME")?);
            let installed = [
                ".local/share/locker/releases",
                #[cfg(target_os = "macos")]
                "Applications/Locker Desktop.app",
            ];
            let real = exe.canonicalize().unwrap_or_else(|_| exe.clone());
            if installed.iter().any(|dir| {
                home.join(dir)
                    .canonicalize()
                    .is_ok_and(|dir| real.starts_with(dir))
            }) {
                home.join(".local/bin/locker")
            } else {
                cli
            }
        };
        ensure!(
            cli.is_file(),
            "Place the Locker CLI alongside Locker Desktop."
        );
        let history = data.join("projects.json");
        let mut paths: Vec<PathBuf> = fs::read(&history)
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or_default();
        paths.retain(|p| supported(p));
        paths.truncate(16);
        let mut bridge = Self {
            remote: remote::Connections::load(data)?,
            cli,
            history,
            paths,
            catalog: Value::Null,
            selected: None,
            review: None,
            live: Value::Null,
            terminal: None,
        };
        let cwd = env::current_dir()?;
        let files = env::args_os()
            .skip(1)
            .filter(|a| !a.to_string_lossy().starts_with("-psn_"))
            .map(|arg| cwd.join(arg))
            .collect::<Vec<_>>();
        if let [file] = files.as_slice()
            && remote::operator_path(file)
        {
            let cli = bridge.command(&["fleet", "console"]);
            bridge.remote.enroll(file.clone(), cli, 0)?;
        } else if !files.is_empty() {
            bridge.remember(files)?;
        }
        Ok(bridge)
    }

    fn remember(&mut self, files: Vec<PathBuf>) -> Result<()> {
        ensure!(files.len() <= 16, "Select up to 16 projects at once");
        ensure!(
            files.iter().all(|path| supported(path) && path.is_file()),
            "Choose a local locker.toml or Compose YAML file"
        );
        let mut paths = self.paths.clone();
        for path in files.into_iter().rev() {
            paths.retain(|p| p != &path);
            paths.insert(0, path);
        }
        paths.truncate(16);
        self.save(paths)
    }

    fn save(&mut self, paths: Vec<PathBuf>) -> Result<()> {
        fs::write(&self.history, serde_json::to_vec(&paths)?)?;
        self.paths = paths;
        self.catalog = Value::Null;
        self.selected = None;
        self.review = None;
        self.live = Value::Null;
        self.terminal = None;
        Ok(())
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.cli);
        // Ambient operator credentials must never redirect a local project.
        command.env_remove("LOCKER_FLEET_IDENTITY");
        command.current_dir(self.cli.parent().unwrap()).args(args);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        command
    }

    fn cli(&self, args: &[&str]) -> Result<Vec<u8>> {
        let output = self
            .command(args)
            .output()
            .context("Could not launch the Locker CLI")?;
        if !output.status.success() {
            let text = if output.stderr.is_empty() {
                &output.stdout
            } else {
                &output.stderr
            };
            let error = String::from_utf8_lossy(text);
            ensure!(
                !error.trim().is_empty(),
                "Locker exited with {}",
                output.status
            );
            bail!("{}", error.trim().chars().take(3000).collect::<String>())
        }
        Ok(output.stdout)
    }

    fn read(&self, args: &[&str]) -> Result<Value> {
        let data: Value =
            serde_json::from_slice(&self.cli(args)?).context("Unexpected Locker CLI output")?;
        ensure!(data["version"] == 1, "Incompatible Locker CLI version");
        Ok(data)
    }

    fn inspect(&self, name: &str, logs: bool) -> Result<Value> {
        let mut args = vec!["inspect", "-p", name];
        if logs {
            args.push("--logs")
        }
        let data = match self.read(&args) {
            Err(err) if legacy(&err, name) => {
                // A pre-Desktop supervisor can be stopped with explicit
                // confirmation. Its service state cannot be inferred from disk.
                json!({"project":name, "active":true, "legacy":true, "instances":[]})
            }
            result => result?,
        };
        ensure!(
            data["project"] == name && data["instances"].is_array(),
            "Unexpected inspection result"
        );
        Ok(data)
    }

    fn refresh(&mut self) -> Result<Review> {
        ensure!(
            !self.selected.as_ref().is_some_and(|(p, _)| p.is_empty()),
            "Open the project file to review changes"
        );
        let path = self
            .paths
            .first()
            .and_then(|p| p.to_str())
            .context("Open a project first")?;
        let mut review = self.read(&["local", "review", path])?;
        let plan = review["plan"].take();
        ensure!(
            plan["steps"].is_array() && review["revision"].is_array(),
            "Invalid project plan"
        );
        let name = plan["project"].as_str().context("Missing project name")?;
        if let Some((_, prior)) = &self.selected {
            ensure!(name == prior, "Project name changed. Reopen this file.");
        }
        self.selected = Some((path.into(), name.into()));
        let manifest = fs::read(path)?;
        let preview = match self.read(&["preview", "-f", path, "--json"]) {
            Err(err) if legacy(&err, name) && self.inspect(name, false)?["legacy"] == true => {
                json!({"project":name, "changes":[], "blockers":["Older supervisor"], "legacy":true})
            }
            result => result?,
        };
        ensure!(
            preview["project"] == name
                && preview["changes"].is_array()
                && fs::read(path)? == manifest,
            "Project changed. Review it again."
        );
        Ok(Review {
            manifest,
            revision: review["revision"].take(),
            plan,
            preview,
        })
    }

    pub fn handle(&mut self, input: &str) -> String {
        let Ok(req) = serde_json::from_str::<Request>(input) else {
            return json!({"id":0,"error":"Invalid request"}).to_string();
        };
        let id = req.id;
        match self.dispatch(req) {
            Ok(result) => json!({"id":id, "result":result}),
            Err(e) => json!({"id":id, "error":format!("{e:#}")}),
        }
        .to_string()
    }

    fn dispatch(&mut self, req: Request) -> Result<Value> {
        use Op::*;
        match req.op {
            Termread | Termwrite | Termclose => {
                let session = self
                    .terminal
                    .as_ref()
                    .filter(|t| Some(t.id) == req.revision)
                    .context("Terminal disconnected")?;
                if matches!(req.op, Termread) {
                    let output = session.read();
                    if output["done"] == true {
                        self.terminal = None;
                    }
                    return Ok(output);
                }
                if matches!(req.op, Termclose) {
                    self.terminal = None;
                } else if let Some(data) = req.value {
                    session.send(json!(data))?;
                } else {
                    session.send(json!({"rows":req.rows.context("Missing rows")?,"cols":req.cols.context("Missing columns")?}))?;
                }
                return Ok(Value::Null);
            }
            Remoteterm => {
                let (command, launch) = self
                    .remote
                    .shell(&req, self.command(&["fleet", "console"]))?;
                self.terminal = Some(terminal::Terminal::start(command, req.id, launch)?);
                return Ok(json!(req.id));
            }
            Storageopen | Storageapply | Storageprogress | Runtimeplan | Runtimeapply
            | Runtimeprogress | Setupfleet | Createfleet | Nodelist | Provision | Reviewnode
            | Reviewhost | Submithost | Remotelogs | Remotes | Addfleet | Addhost
            | Forgetremote | Remoteview | Reviewscale | Reviewtraffic | Startgateway
            | Stopgateway | Reviewfleet | Submitfleet | Cancelrollout | Hostservice => {
                if matches!(
                    req.op,
                    Remotes | Forgetremote | Addfleet | Addhost | Setupfleet | Nodelist
                ) {
                    self.terminal = None;
                }
                let remote_cli = self.command(&["fleet", "console"]);
                return self.remote.dispatch(req, remote_cli);
            }
            Updates | Upgrade | Automatic | Manual => {
                let status = || -> Result<Value> {
                    let data: Value =
                        serde_json::from_slice(&self.cli(&["update", "--status", "--json"])?)?;
                    ensure!(
                        data["desktop"] == true || packaged(&data).is_some(),
                        "Not a managed Desktop installation"
                    );
                    Ok(data)
                };
                let running = env!("CARGO_PKG_VERSION");
                let current = match status() {
                    Ok(data) => data,
                    Err(error) if matches!(req.op, Updates) => {
                        return Ok(json!({"running":running,"error":error.to_string()}));
                    }
                    Err(error) => return Err(error),
                };
                // A system package: its package manager updates Locker. This
                // app shows that and starts no check, download or schedule.
                if let Some(kind) = packaged(&current) {
                    ensure!(
                        matches!(req.op, Updates),
                        "Your package manager updates Locker"
                    );
                    return Ok(json!({"running":running, "package":kind}));
                }
                let info = match req.op {
                    Updates => current,
                    _ => {
                        let args: &[&str] = match req.op {
                            Automatic => &["update", "--auto", "on"],
                            Manual => &["update", "--auto", "off"],
                            _ => &["update"],
                        };
                        self.cli(args)?;
                        status()?
                    }
                };
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_secs();
                if info["automatic"] == true
                    && info["next"].as_u64().is_some_and(|next| next <= now)
                    && env::var_os("LOCKER_NO_UPDATE").is_none()
                {
                    use std::process::Stdio;
                    let mut child = Command::new(&self.cli);
                    child
                        .arg("__locker_update")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    #[cfg(windows)]
                    {
                        use std::os::windows::process::CommandExt;
                        child.creation_flags(0x08000000);
                    }
                    std::thread::spawn(move || {
                        let _ = child.status();
                    });
                }
                return Ok(
                    json!({"running":running, "managed":true,"installed":info["version"],
                    "automatic":info["automatic"],"result":info["result"]}),
                );
            }
            Init => {
                let args = env::args_os()
                    .skip(1)
                    .filter(|arg| !arg.to_string_lossy().starts_with("-psn_"))
                    .collect::<Vec<_>>();
                let remote = matches!(args.as_slice(),[file] if remote::operator_path(&env::current_dir()?.join(file)));
                return Ok(
                    json!({"paths":self.paths, "overview":args.len()!=1 && self.paths.len()!=1,"remote":remote,
                    "setup":setup::waiting(&self.cli)}),
                );
            }
            Finishsetup => return Ok(json!({"setup":setup::finish(&self.cli)?})),
            Catalog => {
                let mut args = vec!["local", "list"];
                for path in &self.paths {
                    args.extend(["-f", path.to_str().context("Invalid project path")?]);
                }
                let mut data = self.read(&args)?;
                ensure!(
                    ["projects", "volumes", "images", "files"]
                        .iter()
                        .all(|key| data[key].is_array()),
                    "Invalid local inventory"
                );
                data["revision"] = req.id.into();
                self.catalog = data.clone();
                return Ok(data);
            }
            Attach | Pull | Verify | Untag | Createvolume | Removevolume | Pausebridge
            | Resumebridge => return self.resource(req),
            Pick => {
                let Some(files) = rfd::FileDialog::new()
                    .set_title("Open Locker or Compose projects")
                    .add_filter("Locker and Compose", &["toml", "yaml", "yml"])
                    .add_filter("Compose", &["yaml", "yml"])
                    .add_filter("Locker", &["toml"])
                    .pick_files()
                else {
                    return Ok(Value::Null);
                };
                let overview = files.len() > 1;
                self.remember(files)?;
                return Ok(json!({"paths":self.paths,"overview":overview}));
            }
            Select | Forget => {
                let index = req.index.context("Missing project")?;
                ensure!(index < self.paths.len(), "Unknown project");
                let mut paths = self.paths.clone();
                let path = paths.remove(index);
                if matches!(req.op, Select) {
                    paths.insert(0, path)
                }
                self.save(paths)?;
                return Ok(json!({"paths":self.paths, "overview":matches!(req.op, Forget)}));
            }
            Refresh | Review => {
                let data = self.refresh()?;
                let result = json!({"plan":data.plan, "preview":data.preview});
                if matches!(req.op, Review) {
                    ensure!(
                        data.preview["legacy"] != true,
                        "A supervisor restart is required"
                    );
                    self.review = Some(data)
                }
                return Ok(result);
            }
            _ => (),
        }

        let (path, name) = self.selected.clone().context("Open a project first")?;
        match req.op {
            Terminal | Files => {
                let instance = req.instance.context("Select a container")?;
                let launch = req.launch.context("Refresh the running container")?;
                ensure!(
                    self.instances()
                        .any(|s| s["name"] == instance && s["tools"] == launch),
                    "Container changed. Refresh and reconnect."
                );
                let mut args = vec!["local", "tools", &name, &instance, &launch];
                if matches!(req.op, Files) {
                    let path = req.value.context("Missing container path")?;
                    ensure!(
                        path.starts_with('/') && path.len() <= 4096 && !path.contains('\0'),
                        "Use an absolute container path"
                    );
                    args.push(&path);
                    return self.read(&args);
                }
                self.terminal = Some(terminal::Terminal::start(
                    self.command(&args),
                    req.id,
                    launch,
                )?);
                return Ok(json!(req.id));
            }
            Inspect => {
                let data = self.inspect(&name, req.logs)?;
                // Keep only the fields needed for validating service and port actions.
                let targets = data["instances"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| json!({"name":s["name"], "ports":s["ports"],"tools":s["tools"]}))
                    .collect::<Vec<_>>();
                if self
                    .terminal
                    .as_ref()
                    .is_some_and(|t| !targets.iter().any(|s| s["tools"] == t.launch))
                {
                    self.terminal = None;
                }
                self.live = json!({"instances":targets, "legacy":data["legacy"]});
                return Ok(data);
            }
            Apply => {
                let prior = self
                    .review
                    .take()
                    .context("Review changes before applying")?;
                let next = self.refresh()?;
                ensure!(
                    prior == next,
                    "Project changed since review. Review changes again."
                );
                ensure!(
                    next.preview["blockers"]
                        .as_array()
                        .is_some_and(Vec::is_empty),
                    "Resolve blocked changes before applying"
                );
                self.cli(&["up", "-f", &path])?;
            }
            Down => {
                let live = self.inspect(&name, false)?;
                ensure!(live["active"] == true, "Project is already stopped");
                ensure!(
                    self.live["legacy"] == live["legacy"],
                    "Project changed. Refresh before stopping."
                );
                self.cli(&["down", "-p", &name])?;
                self.terminal = None;
                self.live = Value::Null;
            }
            Start | Restart | Stop => {
                let instance = req.instance.context("Missing service")?;
                ensure!(
                    self.instances().any(|s| s["name"] == instance),
                    "Unknown service"
                );
                let action = match req.op {
                    Start => "start",
                    Restart => "restart",
                    _ => "stop",
                };
                self.cli(&["service", action, &instance, "-p", &name])?;
                if self.terminal.as_ref().is_some_and(|t| {
                    self.instances()
                        .any(|s| s["name"] == instance && s["tools"] == t.launch)
                }) {
                    self.terminal = None;
                }
            }
            Reveal => open::that_detached(
                Path::new(&path)
                    .parent()
                    .context("Missing project folder")?,
            )?,
            Visit => {
                let port = req.port.context("Missing port")?;
                ensure!(
                    self.instances().any(|s| s["ports"]
                        .as_array()
                        .is_some_and(|ports| ports.iter().any(|p| p["host"] == port))),
                    "Unknown port"
                );
                open::that_detached(format!("http://127.0.0.1:{port}/"))?;
            }
            _ => unreachable!(),
        }
        Ok(Value::Null)
    }

    fn resource(&mut self, req: Request) -> Result<Value> {
        use Op::*;
        ensure!(
            req.revision.is_some() && self.catalog["revision"].as_u64() == req.revision,
            "Inventory changed. Refresh and try again."
        );
        let value = req.value.as_deref().unwrap_or("").trim();
        let item = |key: &str| -> Result<&Value> {
            self.catalog[key]
                .get(req.index.context("Missing selection")?)
                .context("Unknown selection")
        };
        let field = |key: &str, name: &str| -> Result<&str> {
            item(key)?[name].as_str().context("Invalid inventory entry")
        };
        let valid = |s: &str| {
            (1..=63).contains(&s.len())
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_')
                })
        };
        match req.op {
            Attach => {
                let name = field("projects", "project")?;
                ensure!(
                    valid(name) && item("projects")?["active"] == true,
                    "Unknown project"
                );
                self.selected = Some((String::new(), name.into()));
                self.terminal = None;
                self.review = None;
                self.live = Value::Null;
                return Ok(json!(name));
            }
            Pull => {
                ensure!(
                    (1..=360).contains(&value.len())
                        && !value.starts_with('-')
                        && value
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"-_./:@".contains(&c)),
                    "Enter a public image reference such as alpine:3.22"
                );
                self.cli(&["pull", value])?;
            }
            Verify | Untag => {
                let image = field("images", "name")?;
                ensure!(!image.starts_with('-'), "Invalid image");
                if matches!(req.op, Verify) {
                    self.cli(&["verify", image])?;
                } else {
                    ensure!(
                        item("images")?["busy"] == false,
                        "Image is busy or unavailable"
                    );
                    self.cli(&[
                        "local",
                        "untag",
                        image,
                        "--expect",
                        field("images", "manifest")?,
                    ])?;
                }
            }
            Createvolume => {
                let project = req.project.as_deref().context("Missing project name")?;
                ensure!(
                    valid(project) && valid(value),
                    "Use lowercase project and volume names without paths"
                );
                self.cli(&["local", "create-volume", project, value])?;
            }
            Removevolume => {
                let project = field("volumes", "project")?;
                let name = field("volumes", "name")?;
                ensure!(
                    valid(project) && valid(name) && value == format!("{project}/{name}"),
                    "Type the complete project/volume name to confirm"
                );
                self.cli(&[
                    "local",
                    "remove-volume",
                    project,
                    name,
                    "--expect",
                    field("volumes", "id")?,
                ])?;
            }
            Pausebridge | Resumebridge => {
                let project = field("projects", "project")?;
                let row = item("projects")?;
                ensure!(
                    valid(project)
                        && valid(value)
                        && row["instances"]
                            .as_array()
                            .is_some_and(|ss| ss.iter().any(|s| s["addresses"][value].is_string())),
                    "Unknown project bridge"
                );
                let action = if matches!(req.op, Pausebridge) {
                    "pause"
                } else {
                    "resume"
                };
                self.cli(&[
                    "local",
                    "network",
                    project,
                    value,
                    action,
                    "--expect",
                    field("projects", "network_revision")?,
                ])?;
            }
            _ => unreachable!(),
        }
        self.catalog = Value::Null;
        self.review = None;
        Ok(Value::Null)
    }

    fn instances(&self) -> impl Iterator<Item = &Value> {
        self.live["instances"].as_array().into_iter().flatten()
    }
}

fn supported(path: &Path) -> bool {
    path.is_absolute()
        && path.extension().is_some_and(|ext| {
            ["toml", "yaml", "yml"]
                .iter()
                .any(|v| ext.eq_ignore_ascii_case(v))
        })
}

/// The kind of system package the CLI says it belongs to, from the status
/// that `locker update --status --json` prints.
fn packaged(status: &Value) -> Option<&str> {
    status["package"].as_str().filter(|kind| !kind.is_empty())
}

fn legacy(error: &anyhow::Error, name: &str) -> bool {
    error
        .to_string()
        .starts_with(&format!("locker: older supervisor for {name}."))
}

#[cfg(test)]
#[path = "runtime_test.rs"]
mod runtime_test;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_recognizes_explicit_supervisor_version_errors() {
        let error =
            anyhow::anyhow!("locker: older supervisor for lab. Stop and start this project");
        assert!(legacy(&error, "lab"));
        assert!(!legacy(&error, "other"));
        assert!(!legacy(
            &anyhow::anyhow!("locker: project unavailable"),
            "lab"
        ));
    }
    #[test]
    fn only_a_named_package_turns_updates_off() {
        let status = json!({"package":"deb","version":"1.2.3","automatic":false});
        assert_eq!(packaged(&status), Some("deb"));
        for own in [
            json!({"desktop":true,"version":"1.2.3","automatic":true,"next":0}),
            json!({"package":""}),
            json!({"package":true}),
            json!({"package":null}),
        ] {
            assert_eq!(packaged(&own), None, "{own}");
        }
    }
    fn blank() -> Bridge {
        Bridge {
            remote: Default::default(),
            cli: PathBuf::new(),
            history: PathBuf::new(),
            paths: vec![],
            catalog: Value::Null,
            selected: Some(("file".into(), "test".into())),
            review: None,
            live: json!({"instances":[{"name":"web","ports":[{"host":8080}]}]}),
            terminal: None,
        }
    }

    #[test]
    fn project_picker_accepts_both_formats_and_requires_absolute_paths() {
        let root = std::env::temp_dir();
        for file in [
            "locker.toml",
            "compose.yaml",
            "docker-compose.yml",
            "lab.YML",
        ] {
            assert!(supported(&root.join(file)));
        }
        assert!(!supported(Path::new("relative/compose.yaml")));
        assert!(!supported(&root.join("compose.yaml.exe")));
    }

    #[test]
    fn resource_actions_are_scoped_to_the_displayed_inventory() {
        let mut bridge = blank();
        bridge.catalog = json!({"revision":42,"volumes":[{"name":"db","project":"a","id":"123"}],
            "images":[{"name":"redis","busy":true}],"projects":[{"project":"a","instances":[]}]});
        for (op, revision, value, expected) in [
            ("untag", 41, "", "Inventory changed"),
            ("untag", 42, "", "Image is busy"),
            ("removevolume", 42, "b/db", "Type the complete"),
            ("createvolume", 42, "../db", "without paths"),
            ("pausebridge", 42, "public", "Unknown project bridge"),
            ("pull", 42, "--help", "public image"),
        ] {
            let response = bridge.handle(
                &json!({"op":op,"id":1,"revision":revision,
                "project":"a","index":0,"value":value})
                .to_string(),
            );
            assert!(response.contains(expected), "{response}");
        }
    }

    #[test]
    fn refuses_unknown_targets_and_unreviewed_writes() {
        let mut bridge = blank();
        for (request, error) in [
            (r#"{"id":1,"op":"apply"}"#, "Review changes"),
            (
                r#"{"id":2,"op":"stop","instance":"other"}"#,
                "Unknown service",
            ),
            (r#"{"id":3,"op":"visit","port":9999}"#, "Unknown port"),
            (
                r#"{"id":4,"op":"pick","path":"another.toml"}"#,
                "Invalid request",
            ),
            (r#"{"id":5,"op":"exec"}"#, "Invalid request"),
        ] {
            assert!(bridge.handle(request).contains(error))
        }
    }
}

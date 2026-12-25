//! Fixed, local operations. The webview cannot send paths, executable names,
//! command lines or URLs. Only the OS picker and launch arguments add paths.
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Op {
    Init,
    Pick,
    Select,
    Forget,
    Refresh,
    Inspect,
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
    instance: Option<String>,
    port: Option<u16>,
    #[serde(default)]
    logs: bool,
}

#[derive(PartialEq)]
struct Review {
    manifest: Vec<u8>,
    plan: Value,
    preview: Value,
}

pub struct Bridge {
    cli: PathBuf,
    history: PathBuf,
    paths: Vec<PathBuf>,
    selected: Option<(String, String)>,
    review: Option<Review>,
    live: Value,
}

impl Bridge {
    pub fn new(data: &Path) -> Result<Self> {
        let exe = env::current_exe()?;
        let cli = exe.with_file_name(format!("locker{}", env::consts::EXE_SUFFIX));
        // The Mac app bundle is nested in the release. Resolve the installed
        // Unix entry so an open window follows a subsequent atomic upgrade.
        #[cfg(unix)]
        let cli = {
            let home = PathBuf::from(env::var_os("HOME").context("Missing HOME")?);
            let releases = home.join(".local/share/locker/releases");
            if releases
                .canonicalize()
                .is_ok_and(|dir| exe.starts_with(dir))
            {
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
        paths.retain(|p| p.is_absolute() && p.extension().is_some_and(|s| s == "toml"));
        let mut bridge = Self {
            cli,
            history,
            paths,
            selected: None,
            review: None,
            live: Value::Null,
        };
        if let Some(arg) = env::args_os()
            .nth(1)
            .filter(|a| !a.to_string_lossy().starts_with("-psn_"))
        {
            bridge.remember(env::current_dir()?.join(arg))?;
        }
        Ok(bridge)
    }

    fn remember(&mut self, path: PathBuf) -> Result<()> {
        ensure!(
            path.is_file() && path.extension().is_some_and(|s| s == "toml"),
            "Choose a local locker.toml file"
        );
        self.paths.retain(|p| p != &path);
        self.paths.insert(0, path);
        self.paths.truncate(16);
        self.save()
    }

    fn save(&mut self) -> Result<()> {
        self.selected = None;
        self.review = None;
        self.live = Value::Null;
        fs::write(&self.history, serde_json::to_vec(&self.paths)?)?;
        Ok(())
    }

    fn cli(&self, args: &[&str]) -> Result<Vec<u8>> {
        let mut command = Command::new(&self.cli);
        command.current_dir(self.cli.parent().unwrap()).args(args);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let output = command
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
        if args[0] == "plan" {
            ensure!(
                data["steps"].is_array(),
                "Use the CLI to manage cluster projects"
            );
        }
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
        let path = self
            .paths
            .first()
            .and_then(|p| p.to_str())
            .context("Open a project first")?;
        let plan = self.read(&["plan", "-f", path, "--json"])?;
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
            Updates | Upgrade | Automatic | Manual => {
                let status = || -> Result<Value> {
                    let data: Value =
                        serde_json::from_slice(&self.cli(&["update", "--status", "--json"])?)?;
                    ensure!(
                        data["desktop"] == true,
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
            Init => return Ok(json!(self.paths)),
            Pick => {
                let Some(path) = rfd::FileDialog::new()
                    .set_title("Open locker.toml")
                    .add_filter("Locker", &["toml"])
                    .pick_file()
                else {
                    return Ok(Value::Null);
                };
                self.remember(path)?;
                return Ok(json!(self.paths));
            }
            Select | Forget => {
                let index = req.index.context("Missing project")?;
                ensure!(index < self.paths.len(), "Unknown project");
                let path = self.paths.remove(index);
                if matches!(req.op, Select) {
                    self.paths.insert(0, path)
                }
                self.save()?;
                return Ok(json!(self.paths));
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
            Inspect => {
                let data = self.inspect(&name, req.logs)?;
                // Keep only the fields needed for validating service and port actions.
                let targets = data["instances"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| json!({"name":s["name"], "ports":s["ports"]}))
                    .collect::<Vec<_>>();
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

    fn instances(&self) -> impl Iterator<Item = &Value> {
        self.live["instances"].as_array().into_iter().flatten()
    }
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
    fn blank() -> Bridge {
        Bridge {
            cli: PathBuf::new(),
            history: PathBuf::new(),
            paths: vec![],
            selected: Some(("file".into(), "test".into())),
            review: None,
            live: json!({"instances":[{"name":"web","ports":[{"host":8080}]}]}),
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

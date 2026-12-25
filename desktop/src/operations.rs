//! Connection-scoped deployment and inspection. The webview receives opaque
//! revision numbers. Paths, credentials and shell selectors stay native.
use super::*;

pub(super) fn base(command: &Command) -> Command {
    let mut cli = Command::new(command.get_program());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cli.creation_flags(0x08000000);
    }
    cli.env("LOCKER_NO_UPDATE", "1")
        .env_remove("LOCKER_FLEET_IDENTITY");
    cli
}

pub(super) fn payload(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd.output()?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
            .chars()
            .take(700)
            .collect::<String>()
    );
    Ok(out.stdout)
}

pub(super) struct Upload {
    rev: u64,
    index: usize,
    pub(super) file: PathBuf,
    review: String,
    payload: Vec<u8>,
}

pub(super) struct Tool {
    index: usize,
    revision: u64,
    project: String,
    name: String,
    node: Option<String>,
    key: Option<String>,
    launch: String,
}

impl Connections {
    pub(super) fn setup(&mut self, mut cli: Command, file: PathBuf, id: u64) -> Result<Value> {
        self.setup = None;
        ensure!(
            self.profiles.len() < 32 && file.is_absolute() && file.is_file(),
            "Select a project and keep fewer than 32 connections"
        );
        let mut info = query(cli.arg("--setup").arg(&file))?;
        let token = info["review"]
            .take()
            .as_str()
            .context("Missing creation review")?
            .to_owned();
        ensure!(
            token.len() == 43
                && token
                    .bytes()
                    .all(|v| v.is_ascii_alphanumeric() || b"-_".contains(&v)),
            "Invalid review"
        );
        self.setup = Some((id, file, token));
        info["revision_id"] = id.into();
        Ok(info)
    }

    pub(super) fn create(&mut self, mut cli: Command, req: Request) -> Result<Value> {
        let (rev, file, token) = self.setup.take().context("Review the cluster first")?;
        ensure!(Some(rev) == req.revision, "Cluster setup changed");
        let dir = self.path.parent().unwrap().join(format!("fleet-{token}"));
        ensure!(
            !dir.try_exists()?,
            "Credentials for this project already exist. Import the existing operator file."
        );
        query(
            cli.args(["--setup"])
                .arg(&file)
                .arg("--out")
                .arg(&dir)
                .arg("--expect")
                .arg(token),
        )?;
        let mut check = base(&cli);
        check.args(["fleet", "console"]);
        let mut list = self.enroll(dir.join("operator.locker-id"), check, req.id)?;
        list["directory"] = dir.display().to_string().into();
        Ok(list)
    }

    pub(super) fn delivery(&mut self, mut cli: Command, req: Request) -> Result<Value> {
        let index = req.index.context("Select a cluster")?;
        let profile = self.profiles.get(index).context("Unknown connection")?;
        profile.bind(&mut cli)?;
        if matches!(req.op, Op::Nodelist) {
            ensure!(req.revision == Some(self.list_id), "Reopen Remotes");
            self.delivery = None;
            let info = query(cli.arg("--identity-info"))?;
            let peers = info["peers"].clone();
            ensure!(peers.is_object(), "Update the operator CLI");
            self.delivery = Some((req.id, index, info));
            return Ok(json!({"peers":peers,"revision_id":req.id}));
        }
        let (_, _, preview) = self
            .delivery
            .as_mut()
            .filter(|(rev, i, _)| *i == index && Some(*rev) == req.revision)
            .context("Review the destinations again")?;
        let node = req.instance.context("Select a node")?;
        let serial = preview["serials"][&node]
            .as_u64()
            .context("Missing node identity. Update the operator CLI.")?;
        let address = preview["peers"]
            .as_object_mut()
            .unwrap()
            .remove(&node)
            .context("Node not listed or already submitted")?;
        let alias = req.value.context("Choose a trusted SSH alias")?;
        ssh::validate_alias(&alias)?;
        let mut check = base(&cli);
        check.args(["fleet", "console", "--identity-info"]);
        profile.bind(&mut check)?;
        let info = query(&mut check)?;
        ensure!(
            info["peers"][&node] == address && info["serials"][&node] == serial,
            "Address changed. Review again."
        );
        let pin = info["pin"].as_str().context("Missing operator pin")?;
        let ticket = payload(
            cli.arg("--ticket")
                .arg(&node)
                .arg("--serial")
                .arg(serial.to_string()),
        )?;
        let mut profiles = self.profiles.clone();
        let Profile::Fleet { managed, .. } = &mut profiles[index] else {
            bail!("Choose a cluster")
        };
        if let Some((original, prior)) = managed.get(&node) {
            ensure!(
                original == &alias && serial == *prior,
                "This ticket was assigned to {original}. Reopen the cluster to finish retirement or use the original alias."
            );
        } else {
            ensure!(
                !managed.values().any(|(a, _)| a == &alias),
                "This SSH alias already has a ticket in this cluster"
            );
            // Bind before sending. A lost reply must not allow the same
            // private key to be delivered to a second machine.
            managed.insert(node.clone(), (alias.clone(), serial));
            self.save(profiles)?;
        }
        if req.install {
            runtime::bootstrap(&alias, &cli)?;
        }
        ssh::provision(
            &alias,
            ticket,
            pin,
            &node,
            address.as_str().context("Invalid peer")?,
            serial,
        )?;
        Ok(Value::Null)
    }

    // Only a fresh majority-backed dashboard can authorize cleanup. A
    // disappearance from the list of *online* peers is never sufficient.
    pub(super) fn cleanup(&mut self, index: usize, data: &mut Value) -> Result<()> {
        let nodes = data["nodes"].as_array().context("Invalid roster")?;
        if nodes.len() < 3
            || data["pending"] != false
            || data["live_voters"].as_u64().unwrap_or(0) <= nodes.len() as u64 / 2
            || nodes.iter().any(|n| !n["serial"].is_u64())
        {
            return Ok(());
        }
        let mut next = self.profiles.clone();
        let Profile::Fleet { pin, managed, .. } = &mut next[index] else {
            return Ok(());
        };
        let Some((name, (alias, id))) = managed
            .iter()
            .find(|(_, (_, id))| !nodes.iter().any(|n| n["serial"] == *id))
        else {
            return Ok(());
        };
        if self
            .retry_cleanup
            .is_none_or(|at| at.elapsed().as_secs() >= 60)
        {
            match ssh::retire(alias, pin, name, *id) {
                Ok(()) => {
                    let name = name.clone();
                    managed.remove(&name);
                    self.save(next)?;
                    self.retry_cleanup = None;
                    return Ok(());
                }
                Err(_) => self.retry_cleanup = Some(std::time::Instant::now()),
            }
        }
        data["cleanup"]=format!("{name} was removed. Waiting for SSH to {alias} to release its listener. Keep this connection open to retry.").into();
        Ok(())
    }

    pub(super) fn host_preview(
        &mut self,
        cli: Command,
        index: usize,
        file: PathBuf,
        id: u64,
    ) -> Result<Value> {
        self.upload = None;
        let Profile::Host { alias } = &self.profiles[index] else {
            bail!("Choose a standalone machine")
        };
        let bytes = payload(base(&cli).args(["local", "pack"]).arg(&file))?;
        let mut result = ssh::deploy(alias, bytes.clone(), None)?;
        let plan = &mut result["plan"];
        ensure!(
            plan["changes"].is_array() && plan["blockers"].is_array(),
            "Invalid remote plan"
        );
        plan["revision_id"] = id.into();
        if plan["blockers"].as_array().unwrap().is_empty() {
            self.upload = Some(Upload {
                rev: id,
                index,
                file,
                payload: bytes,
                review: result["review"]
                    .as_str()
                    .context("Missing deployment review")?
                    .into(),
            });
        }
        Ok(result["plan"].take())
    }

    pub(super) fn submit_host(&mut self, cli: Command, req: Request) -> Result<Value> {
        let Upload {
            rev,
            index,
            file,
            review,
            payload: reviewed,
        } = self.upload.take().context("Review this deployment first")?;
        ensure!(
            req.revision == Some(rev) && req.index == Some(index),
            "Stale machine review"
        );
        let Profile::Host { alias } = &self.profiles[index] else {
            bail!("Choose a standalone machine")
        };
        self.current = None;
        let bytes = payload(base(&cli).args(["local", "pack"]).arg(&file))?;
        ensure!(
            bytes == reviewed,
            "Project inputs changed. Preview again before sending updated files."
        );
        let reply = ssh::deploy(alias, bytes, Some(&review))?;
        ensure!(
            reply["applied"] == true,
            "Deployment unconfirmed. Refresh the machine."
        );
        Ok(reply)
    }

    pub(super) fn logs(&mut self, mut cli: Command, req: Request) -> Result<Value> {
        let previous = self.tool.take();
        let s = self.current.as_ref().context("Refresh the connection")?;
        let name = req.instance.context("Choose a replica")?;
        let mut tool = Tool {
            index: s.index,
            revision: req.id,
            project: req.project.unwrap_or_default(),
            name,
            node: None,
            key: None,
            launch: String::new(),
        };
        let data = match &self.profiles[s.index] {
            Profile::Host { alias } => ssh::logs(alias, &s.data, &tool.project, &tool.name)?,
            p @ Profile::Fleet { .. } => {
                let number = req.replicas.context("Missing replica number")?;
                let node = req.value.context("Choose a node")?;
                let task = s.data["tasks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|t| {
                        t["service"] == tool.name
                            && t["number"] == number
                            && t["node"] == node
                            && t["ready"] == true
                    })
                    .context("Replica changed. Refresh and select it again.")?;
                let key = task["key"]
                    .as_str()
                    .context("Upgrade cluster nodes to support tools")?
                    .to_owned();
                p.bind(&mut cli)?;
                let reply = query(cli.args(["--node", &node, "--task", &key]))?;
                tool.node = Some(node);
                tool.key = Some(key);
                reply["tools"].clone()
            }
        };
        ensure!(
            data["log"].is_string() || data["log_error"].is_string(),
            "No log response"
        );
        let can_open = data["launch"].is_string();
        if let Some(launch) = data["launch"].as_str() {
            tool.launch = launch.to_owned();
            if let Some(old) = previous
                && old.index == tool.index
                && old.project == tool.project
                && old.name == tool.name
                && old.node == tool.node
                && old.key == tool.key
                && old.launch == tool.launch
            {
                tool.revision = old.revision;
            }
            self.tool = Some(tool);
        }
        Ok(
            json!({"revision_id":self.tool.as_ref().map(|t|t.revision),"shell":can_open,"log":data["log"],"log_error":data["log_error"],"log_end":data["log_end"]}),
        )
    }

    pub(in crate::bridge) fn shell(
        &self,
        req: &Request,
        mut cli: Command,
    ) -> Result<(Command, String)> {
        let tool = self
            .tool
            .as_ref()
            .filter(|t| Some(t.revision) == req.revision && Some(t.index) == req.index)
            .context("Reopen the replica first")?;
        let current = self
            .current
            .as_ref()
            .filter(|s| s.index == tool.index)
            .context("Remote disconnected")?;
        let cmd = match &self.profiles[tool.index] {
            Profile::Host { alias } => ssh::terminal(
                alias,
                &current.data,
                &tool.project,
                &tool.name,
                &tool.launch,
            )?,
            p @ Profile::Fleet { .. } => {
                let key = tool.key.as_deref().context("Missing task")?;
                let node = tool.node.as_deref().context("Missing node")?;
                ensure!(
                    current.data["tasks"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|t| t["node"] == node && t["key"] == key && t["ready"] == true),
                    "Placement changed. Refresh and reconnect."
                );
                p.bind(&mut cli)?;
                cli.env("LOCKER_NO_UPDATE", "1").args([
                    "--node",
                    node,
                    "--task",
                    key,
                    "--shell",
                    &tool.launch,
                ]);
                cli
            }
        };
        Ok((cmd, tool.launch.clone()))
    }
}

//! Single Linux host. Use existing OpenSSH trust and a fixed Locker command.
//! No shell snippets, ports, host-key prompts or key paths from the renderer.
use super::*;
use std::{
    io::Read,
    process::Stdio,
    thread,
    time::{Duration, Instant},
};

pub(super) fn validate_alias(name: &str) -> Result<()> {
    ensure!(
        (1..=128).contains(&name.len())
            && name.as_bytes()[0].is_ascii_alphanumeric()
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "Use a configured SSH alias, without a user, port or options."
    );
    Ok(())
}

fn identifier(name: &str) -> bool {
    (1..=80).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
}

fn command(alias: &str) -> Result<Command> {
    validate_alias(alias)?;
    let mut ssh = Command::new("ssh");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        ssh.creation_flags(0x08000000);
    }
    if let Some(config) = env::var_os("LOCKER_SSH_CONFIG") {
        ensure!(
            Path::new(&config).is_absolute(),
            "Use an absolute LOCKER_SSH_CONFIG path"
        );
        ssh.arg("-F").arg(config);
    }
    ssh.args([
        "-T",
        "-a",
        "-x",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oConnectTimeout=5",
        "-oServerAliveInterval=5",
        "-oServerAliveCountMax=2",
        "-oClearAllForwardings=yes",
        "-oControlPath=none",
        "-oPermitLocalCommand=no",
        "-oRemoteCommand=none",
        "-oUpdateHostKeys=no",
        "--",
        alias,
        r#"unset LOCKER_FLEET_IDENTITY; LOCKER_NO_UPDATE=1 exec "$HOME/.local/bin/locker""#,
    ]);
    Ok(ssh)
}

fn run(alias: &str, args: &[&str]) -> Result<Vec<u8>> {
    exchange(alias, args, vec![], 12)
}

fn exchange(alias: &str, args: &[&str], body: Vec<u8>, seconds: u64) -> Result<Vec<u8>> {
    let mut child = command(alias)?
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Install the OpenSSH client to connect a remote host")?;
    let mut stdin = child.stdin.take().unwrap();
    let writer = thread::spawn(move || std::io::Write::write_all(&mut stdin, &body));
    let reader = |stream: Box<dyn Read + Send>, limit: u64| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            stream.take(limit + 1).read_to_end(&mut buf)?;
            ensure!(buf.len() <= limit as usize, "Remote response too large");
            Ok::<_, anyhow::Error>(buf)
        })
    };
    let stdout = reader(Box::new(child.stdout.take().unwrap()), 8 * 1024 * 1024);
    let stderr = reader(Box::new(child.stderr.take().unwrap()), 64 * 1024);
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(seconds) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("SSH timed out. Check the remote state before retrying.")
        }
        thread::sleep(Duration::from_millis(25));
    };
    let err = stderr
        .join()
        .map_err(|_| anyhow::anyhow!("SSH error stream failed"))??;
    ensure!(
        status.success(),
        "SSH to {alias} failed. {}",
        String::from_utf8_lossy(&err)
            .trim()
            .chars()
            .take(700)
            .collect::<String>()
    );
    writer
        .join()
        .map_err(|_| anyhow::anyhow!("SSH request failed"))??;
    stdout
        .join()
        .map_err(|_| anyhow::anyhow!("SSH response stream failed"))?
}

pub(super) fn inventory(alias: &str) -> Result<Value> {
    let data: Value = serde_json::from_slice(&run(alias, &["local", "list"])?)
        .context("Expected a Locker inventory over SSH")?;
    ensure!(data["version"] == 1, "Unsupported remote Locker version");
    let mut instances = vec![];
    let mut projects = vec![];
    for p in data["projects"]
        .as_array()
        .context("Missing remote projects")?
    {
        let name = p["project"]
            .as_str()
            .filter(|p| identifier(p))
            .context("Invalid remote project")?;
        projects.push(json!({"name":name,"legacy":p["legacy"],"unavailable":p["unavailable"]}));
        for s in p["instances"]
            .as_array()
            .context("Missing remote instances")?
        {
            ensure!(
                s["name"].as_str().is_some_and(identifier) && s["state"].is_string(),
                "Invalid remote instance"
            );
            instances.push(json!({"name":s["name"],"project":name,"image":s["image"],"state":s["state"],
                "pid":s["pid"],"memory_bytes":s["memory_bytes"],"tasks":s["tasks"],"restarts":s["restarts"],"tools":s["tools"]}));
        }
    }
    Ok(
        json!({"projects":projects,"instances":instances,"images":data["images"].as_array().map(Vec::len),
        "volumes":data["volumes"].as_array().map(Vec::len)}),
    )
}

fn selected<'a>(view: &'a Value, project: &str, name: &str) -> Result<&'a Value> {
    ensure!(
        identifier(project) && identifier(name),
        "Invalid remote target"
    );
    view["instances"]
        .as_array()
        .and_then(|list| {
            list.iter()
                .find(|v| v["project"] == project && v["name"] == name)
        })
        .context("Service no longer listed. Refresh the machine.")
}

pub(super) fn control(alias: &str, view: &Value, req: &Request) -> Result<Value> {
    let project = req.project.as_deref().context("Select a project")?;
    let name = req.instance.as_deref().context("Select a service")?;
    let action = req.value.as_deref().context("Select an operation")?;
    let old = selected(view, project, name)?;
    ensure!(
        match action {
            "start" => old["state"] == "stopped",
            "restart" | "stop" => old["state"] != "stopped",
            _ => false,
        },
        "Invalid service action"
    );
    let fresh = inventory(alias)?;
    let now = selected(&fresh, project, name)?;
    ensure!(
        ["pid", "tools", "image", "state", "restarts"]
            .iter()
            .all(|&key| old[key] == now[key]),
        "Remote service changed. Review the new state."
    );
    run(alias, &["service", action, name, "-p", project])?;
    Ok(Value::Null)
}

pub(super) fn retire(alias: &str, pin: &str, name: &str, id: u64) -> Result<()> {
    let data: Value = serde_json::from_slice(&exchange(
        alias,
        &["node", "retire"],
        serde_json::to_vec(&(pin, name, id))?,
        12,
    )?)?;
    ensure!(
        data["retired"] == name && data["serial"] == id,
        "Unexpected retirement reply"
    );
    Ok(())
}

pub(super) fn provision(
    alias: &str,
    ticket: Vec<u8>,
    name: &str,
    address: &str,
    serial: u64,
) -> Result<()> {
    let data: Value =
        serde_json::from_slice(&exchange(alias, &["node", "provision"], ticket, 20)?)?;
    ensure!(
        data["started"] == name && data["address"] == address && data["serial"] == serial,
        "Unexpected node response"
    );
    Ok(())
}

pub(super) fn deploy(alias: &str, bytes: Vec<u8>, review: Option<&str>) -> Result<Value> {
    let mut args = vec!["local", "receive"];
    let expect;
    if let Some(token) = review {
        ensure!(
            token.len() == 43
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
            "Invalid remote review"
        );
        expect = format!("--expect={token}");
        args.push(&expect);
    }
    Ok(serde_json::from_slice(&exchange(
        alias,
        &args,
        bytes,
        if review.is_some() { 240 } else { 30 },
    )?)?)
}

pub(super) fn logs(alias: &str, view: &Value, project: &str, name: &str) -> Result<Value> {
    let old = selected(view, project, name)?;
    let data: Value = serde_json::from_slice(&run(alias, &["inspect", "-p", project, "--logs"])?)?;
    ensure!(data["project"] == project, "Wrong project");
    let row = data["instances"]
        .as_array()
        .and_then(|v| v.iter().find(|s| s["name"] == name))
        .context("Instance unavailable")?;
    ensure!(
        row["tools"] == old["tools"] && row["pid"] == old["pid"],
        "Instance changed. Refresh and reopen."
    );
    Ok(
        json!({"launch":row["tools"],"log":row["log"],"log_end":row["log_end"],"log_error":row["log_error"]}),
    )
}

pub(super) fn terminal(
    alias: &str,
    view: &Value,
    project: &str,
    name: &str,
    launch: &str,
) -> Result<Command> {
    let item = selected(view, project, name)?;
    ensure!(
        item["tools"] == launch
            && launch
                .strip_prefix("desk-")
                .is_some_and(|id| id.len() == 24 && id.bytes().all(|b| b.is_ascii_alphanumeric())),
        "Refresh the running instance first"
    );
    let mut cmd = command(alias)?;
    cmd.args(["local", "tools", project, name, launch]);
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_untrusted_operands_before_spawning_ssh() {
        let v = json!({"instances":[{"project":"ok","name":"web","tools":"desk-not valid"}]});
        assert!(terminal("demo", &v, "ok", "web", "desk-not valid").is_err());
        assert!(terminal("demo", &v, "bad", "web", "desk-not valid").is_err());
        assert!(deploy("demo", vec![], Some("-bad")).is_err());
    }

    #[test]
    fn accepts_only_single_aliases_and_scoped_targets() {
        assert!(validate_alias("qa-node.1").is_ok());
        for invalid in ["", "-Fetc", "joe@host", "a b", "a;id", "a/../b", "x\n"] {
            assert!(validate_alias(invalid).is_err());
            assert!(!identifier(invalid));
        }
        let v = json!({"instances":[{"project":"first","name":"api-1"}]});
        assert!(selected(&v, "second", "api-1").is_err());
        assert!(selected(&v, "first", "api-1").is_ok());
    }
}

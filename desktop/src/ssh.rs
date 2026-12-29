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

fn transport(alias: &str) -> Result<Command> {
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
    ]);
    Ok(ssh)
}

// The first `locker` of three places: the one Desktop installed in the
// account, the one the `.run` installer put on the account's PATH, then the
// one a system package installed for everyone. Locker Remote sends the same text.
pub(super) fn command(alias: &str) -> Result<Command> {
    let mut ssh = transport(alias)?;
    ssh.arg(r#"unset LOCKER_FLEET_IDENTITY; bin="$HOME/.locker/engine/current/locker"; if [ ! -x "$bin" ]; then bin="$HOME/.local/bin/locker"; fi; if [ ! -x "$bin" ]; then bin=/usr/bin/locker; fi; LOCKER_NO_UPDATE=1 exec "$bin""#);
    Ok(ssh)
}

// Only the embedded program is shell syntax. All operands are single
// validated tokens. Packages, tickets and manifests travel on stdin.
pub(super) fn engine(alias: &str, args: &[&str], body: Vec<u8>) -> Result<String> {
    for token in args {
        ensure!(
            !token.is_empty()
                && token.len() <= 160
                && *token != "."
                && *token != ".."
                && token
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
            "Invalid runtime selector"
        );
    }
    let script = include_str!("runtime.sh")
        .replace('\r', "")
        .replace('\'', r#"'"'"'"#);
    let mut ssh = transport(alias)?;
    ssh.arg(format!("sh -c '{script}' locker")).args(args);
    Ok(String::from_utf8(communicate(alias, ssh, body, 240)?)?
        .trim()
        .to_owned())
}

pub(super) fn run(alias: &str, args: &[&str]) -> Result<Vec<u8>> {
    exchange(alias, args, vec![], 12)
}

// Hold the same account lock across staging, health checks and rollback.
// The SSH session owns the descriptor, so a crashed Desktop cannot strand it.
pub(super) struct MaintenanceLock(std::process::Child);
impl MaintenanceLock {
    pub(super) fn check(&mut self) -> Result<()> {
        ensure!(
            self.0.try_wait()?.is_none(),
            "Lost the remote maintenance lock"
        );
        Ok(())
    }
}
impl Drop for MaintenanceLock {
    fn drop(&mut self) {
        self.0.stdin.take();
        let _ = self.0.wait();
    }
}
pub(super) fn maintenance_lock(alias: &str) -> Result<MaintenanceLock> {
    let mut lock=MaintenanceLock(transport(alias)?
        .arg(r#"umask 077; mkdir -p "$HOME/.locker/engine" && exec 9>"$HOME/.locker/engine/roll.lock" && flock -n 9 && printf L && cat >/dev/null"#)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?);
    let mut byte = [0];
    ensure!(
        lock.0.stdout.take().unwrap().read_exact(&mut byte).is_ok() && byte == *b"L",
        "Another upgrade is running or {alias} cannot take the maintenance lock"
    );
    Ok(lock)
}

fn exchange(alias: &str, args: &[&str], body: Vec<u8>, seconds: u64) -> Result<Vec<u8>> {
    let mut cmd = command(alias)?;
    cmd.args(args);
    communicate(alias, cmd, body, seconds)
}

fn communicate(alias: &str, mut cmd: Command, body: Vec<u8>, seconds: u64) -> Result<Vec<u8>> {
    let mut child = cmd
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
    let volumes = data["volumes"]
        .as_array()
        .context("Missing volume inventory")?;
    ensure!(
        volumes
            .iter()
            .all(|v| v["project"].as_str().is_some_and(identifier)
                && v["name"].as_str().is_some_and(identifier)),
        "Unexpected volume identity"
    );
    Ok(
        json!({"volume_rows":volumes,"projects":projects,"instances":instances,"images":data["images"].as_array().map(Vec::len),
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
    pin: &str,
    name: &str,
    address: &str,
    serial: u64,
) -> Result<()> {
    let data: Value = serde_json::from_str(&engine(
        alias,
        &["provision", pin, &format!("{name}-{serial}")],
        ticket,
    )?)?;
    ensure!(
        data["started"] == name && data["address"] == address && data["serial"] == serial,
        "Unexpected node response"
    );
    Ok(())
}

pub(super) fn deploy(alias: &str, bytes: Vec<u8>, review: Option<&str>) -> Result<Value> {
    if let Some(token) = review {
        ensure!(
            token.len() == 43
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
            "Invalid remote review"
        );
        let bundle: Value = serde_json::from_slice(&bytes)?;
        let name = bundle["workload"]["name"]
            .as_str()
            .filter(|name| identifier(name))
            .context("Invalid project name")?;
        let name = name.to_owned();
        return Ok(serde_json::from_str(&engine(
            alias,
            &["deploy", "host", "host", token, &name],
            bytes,
        )?)?);
    }
    Ok(serde_json::from_slice(&exchange(
        alias,
        &["local", "receive"],
        bytes,
        30,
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
    fn the_launcher_names_a_packaged_locker_last() {
        let cmd = command("demo").unwrap();
        let launcher = cmd.get_args().last().unwrap().to_str().unwrap();
        let places = [
            r#"bin="$HOME/.locker/engine/current/locker";"#,
            r#"bin="$HOME/.local/bin/locker";"#,
            "bin=/usr/bin/locker;",
            r#"exec "$bin""#,
        ];
        let found: Vec<_> = places.iter().map(|place| launcher.find(place)).collect();
        assert!(found.iter().all(Option::is_some), "{found:?}");
        assert!(found.is_sorted(), "{found:?}");
        // Operands follow as separate arguments, so it must end ready for them.
        assert!(launcher.ends_with(r#"exec "$bin""#));
        // The install script looks in the same three places, in the same order.
        let script = include_str!("runtime.sh");
        let places = [
            "bin=$HOME/.local/bin/locker",
            r#"[ ! -x "$base/current/locker" ] || bin=$base/current/locker"#,
            r#"[ -x "$bin" ] || bin=/usr/bin/locker"#,
        ];
        let found: Vec<_> = places.iter().map(|place| script.find(place)).collect();
        assert!(found.iter().all(Option::is_some), "{found:?}");
        assert!(found.is_sorted(), "{found:?}");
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

//! A single Linux machine, read and controlled through its own Locker command
//! line. Mirrors `desktop/src/ssh.rs`: the same commands, the same checks
//! before a write, so both apps agree on what is safe.
use crate::ssh::Session;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub fn identifier(name: &str) -> bool {
    (1..=80).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
}

pub async fn inventory(session: &mut Session) -> Result<Value> {
    let reply = session.locker(&["local", "list"], b"", 12).await?;
    let data: Value =
        serde_json::from_slice(&reply).context("Expected a Locker inventory over SSH")?;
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
        "volumes":volumes.len()}),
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

/// Start, stop or restart one service. Refuses when the service changed since
/// the person last saw it.
pub async fn control(
    session: &mut Session,
    view: &Value,
    project: &str,
    name: &str,
    action: &str,
) -> Result<()> {
    let old = selected(view, project, name)?;
    ensure!(
        match action {
            "start" => old["state"] == "stopped",
            "restart" | "stop" => old["state"] != "stopped",
            _ => false,
        },
        "Invalid service action"
    );
    let fresh = inventory(session).await?;
    let now = selected(&fresh, project, name)?;
    ensure!(
        ["pid", "tools", "image", "state", "restarts"]
            .iter()
            .all(|&key| old[key] == now[key]),
        "Remote service changed. Review the new state."
    );
    session
        .locker(&["service", action, name, "-p", project], b"", 12)
        .await?;
    Ok(())
}

pub async fn logs(session: &mut Session, view: &Value, project: &str, name: &str) -> Result<Value> {
    let old = selected(view, project, name)?;
    let reply = session
        .locker(&["inspect", "-p", project, "--logs"], b"", 12)
        .await?;
    let data: Value = serde_json::from_slice(&reply)?;
    ensure!(data["project"] == project, "Wrong project");
    let row = data["instances"]
        .as_array()
        .and_then(|v| v.iter().find(|s| s["name"] == name))
        .context("Instance unavailable")?;
    ensure!(
        row["tools"] == old["tools"] && row["pid"] == old["pid"],
        "Instance changed. Refresh and reopen."
    );
    Ok(json!({"log":row["log"],"log_end":row["log_end"],"log_error":row["log_error"]}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_scoped_identifiers_select_a_service() {
        for invalid in [
            "", "-Fetc", "joe@host", "a b", "a;id", "a/../b", "x\n", "Web",
        ] {
            assert!(!identifier(invalid));
        }
        let v = json!({"instances":[{"project":"first","name":"api-1"}]});
        assert!(selected(&v, "second", "api-1").is_err());
        assert!(selected(&v, "first", "api;1").is_err());
        assert!(selected(&v, "first", "api-1").is_ok());
    }
}

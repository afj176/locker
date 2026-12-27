//! The same path against a real machine over real OpenSSH. It is skipped
//! unless asked for, because it needs a machine:
//!
//!     LOCKER_REMOTE_HOST=203.0.113.7 LOCKER_REMOTE_USER=deploy \
//!         cargo test -p locker-remote-core --test real -- --ignored --nocapture
//!
//! `LOCKER_REMOTE_PORT` defaults to 22. Each run makes a new device key. If the
//! machine does not know it, set `LOCKER_REMOTE_PASSWORD` and the test adds the
//! key to the account's `authorized_keys`: remove the `locker-remote` line
//! afterwards. The test only reads, unless `LOCKER_REMOTE_RESTART` names one
//! `project/service` to restart. `LOCKER_REMOTE_LOG` is text the first
//! service's log must hold.
use anyhow::{Context, Result};
use locker_remote_core::{Remote, explain};
use std::env;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real machine: see the top of this file"]
async fn reads_a_real_machine() -> Result<()> {
    let host = env::var("LOCKER_REMOTE_HOST").context("Set LOCKER_REMOTE_HOST")?;
    let user = env::var("LOCKER_REMOTE_USER").context("Set LOCKER_REMOTE_USER")?;
    let port: u16 = env::var("LOCKER_REMOTE_PORT").map_or(Ok(22), |port| port.parse())?;
    let dir = tempfile::tempdir()?;
    let mut app = Remote::load(dir.path())?;

    let seen = Remote::probe(&host, port).await?;
    println!("host key  {}", seen["fingerprint"]);
    let listed = app.add(
        "Real machine",
        &host,
        port,
        &user,
        seen["key"].as_str().unwrap(),
    )?;
    let list = listed["revision"].as_u64().unwrap();

    let view = match app.view(0, list).await {
        Ok(view) => view,
        Err(error) if explain(&error)["code"] == "key" => {
            let password = env::var("LOCKER_REMOTE_PASSWORD").context(
                "The machine does not know this test key. Set LOCKER_REMOTE_PASSWORD to add it",
            )?;
            app.authorize(0, list, &password).await?;
            // Adding the same key twice must leave one line.
            app.authorize(0, list, &password).await?;
            println!("trusted   {}", listed["device"]["fingerprint"]);
            app.view(0, list).await?
        }
        Err(error) => return Err(error),
    };
    let instances = view["instances"].as_array().unwrap();
    println!(
        "services  {} in {} projects, {} images, {} volumes",
        instances.len(),
        view["projects"].as_array().unwrap().len(),
        view["images"],
        view["volumes"]
    );
    for instance in instances {
        println!(
            "  {}/{} {}",
            instance["project"].as_str().unwrap(),
            instance["name"].as_str().unwrap(),
            instance["state"].as_str().unwrap()
        );
    }

    if let Some(first) = instances.first() {
        let (project, name) = (
            first["project"].as_str().unwrap(),
            first["name"].as_str().unwrap(),
        );
        let seen = view["revision_id"].as_u64().unwrap();
        let log = app.logs(0, seen, project, name).await?;
        let text = log["log"].as_str().unwrap_or_default();
        println!("log       {} bytes from {project}/{name}", text.len());
        if let Ok(expected) = env::var("LOCKER_REMOTE_LOG") {
            assert!(
                text.contains(&expected),
                "the log of {project}/{name} lacks {expected:?}"
            );
        }
    }

    if let Ok(target) = env::var("LOCKER_REMOTE_RESTART") {
        let (project, name) = target
            .split_once('/')
            .context("LOCKER_REMOTE_RESTART is project/service")?;
        let seen = app.view(0, list).await?["revision_id"].as_u64().unwrap();
        app.service(0, seen, project, name, "restart").await?;
        let after = app.view(0, list).await?;
        let state = after["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["project"] == project && i["name"] == name)
            .map(|i| i["state"].clone());
        println!("restarted {target}, now {state:?}");
        // A restart answers before the service is up: it reports "starting", then
        // "running", or "checking" and "healthy" when it has a health check.
        let state = state
            .and_then(|s| s.as_str().map(str::to_owned))
            .unwrap_or_default();
        assert!(
            matches!(
                state.as_str(),
                "starting" | "running" | "checking" | "healthy"
            ),
            "{target} is {state} after a restart"
        );
    }
    Ok(())
}

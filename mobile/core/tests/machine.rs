//! The whole phone-to-machine path against an in-process SSH server that
//! answers like a Linux host with Locker installed.
mod support;

use anyhow::Result;
use locker_remote_core::Remote;
use russh::keys::{Algorithm, HashAlg, PrivateKey};
use serde_json::{Value, json};
use support::{PASSWORD, machine};
use tokio::net::TcpListener;

fn code(result: Result<Value>) -> String {
    locker_remote_core::explain(&result.unwrap_err())["code"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn first_contact_then_service_control() -> Result<()> {
    let (port, host_key, world) = machine(0).await;
    let dir = tempfile::tempdir()?;
    let mut app = Remote::load(dir.path())?;

    // The fingerprint shown before saving is the server's real host key.
    let seen = Remote::probe("127.0.0.1", port).await?;
    assert_eq!(
        seen["fingerprint"],
        host_key
            .public_key()
            .fingerprint(HashAlg::Sha256)
            .to_string()
    );
    assert_eq!(seen["algorithm"], "ssh-ed25519");
    let listed = app.add(
        "Shop server",
        "127.0.0.1",
        port,
        "deploy",
        seen["key"].as_str().unwrap(),
    )?;
    let list = listed["revision"].as_u64().unwrap();

    // A new device is not trusted until its key is on the machine.
    assert_eq!(code(app.view(0, list).await), "key");
    assert_eq!(code(app.authorize(0, list, "wrong").await), "password");
    app.authorize(0, list, PASSWORD).await?;
    app.authorize(0, list, PASSWORD).await?;
    assert_eq!(
        world.lock().unwrap().authorized[0].to_openssh()?,
        listed["device"]["key"].as_str().unwrap()
    );

    let view = app.view(0, list).await?;
    let web = &view["instances"][0];
    assert_eq!(
        (&web["project"], &web["name"], &web["state"]),
        (&json!("shop"), &json!("web"), &json!("running"))
    );
    assert!(
        web["tools"].is_null(),
        "launch tokens never reach the app shell"
    );
    assert_eq!((&view["images"], &view["volumes"]), (&json!(2), &json!(1)));
    let seen = view["revision_id"].as_u64().unwrap();

    let log = app.logs(0, seen, "shop", "web").await?;
    assert_eq!(log["log"], "ready on :8080\n");

    // Wrong view, wrong action for the state and unknown services all stop early.
    assert!(
        app.service(0, seen + 7, "shop", "web", "stop")
            .await
            .is_err()
    );
    let view = app.view(0, list).await?;
    let seen = view["revision_id"].as_u64().unwrap();
    assert!(app.service(0, seen, "shop", "web", "start").await.is_err());
    let seen = app.view(0, list).await?["revision_id"].as_u64().unwrap();
    assert!(app.service(0, seen, "shop", "db;id", "stop").await.is_err());

    let seen = app.view(0, list).await?["revision_id"].as_u64().unwrap();
    app.service(0, seen, "shop", "web", "stop").await?;
    assert_eq!(world.lock().unwrap().state, "stopped");
    // A view authorizes one write.
    assert!(app.service(0, seen, "shop", "web", "start").await.is_err());
    let view = app.view(0, list).await?;
    assert_eq!(view["instances"][0]["state"], "stopped");
    app.service(
        0,
        view["revision_id"].as_u64().unwrap(),
        "shop",
        "web",
        "start",
    )
    .await?;
    assert_eq!(world.lock().unwrap().state, "running");

    let seen = app.view(0, list).await?["revision_id"].as_u64().unwrap();
    let before = world.lock().unwrap().pid;
    app.service(0, seen, "shop", "web", "restart").await?;
    assert_eq!(world.lock().unwrap().pid, before + 1);

    let commands = world.lock().unwrap().commands.clone();
    assert!(commands.contains(&"service stop web -p shop".to_owned()));
    assert!(
        commands
            .iter()
            .all(|c| !c.contains([';', '$', '`', '|', '&', '\n']))
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_a_service_that_changed_since_it_was_seen() -> Result<()> {
    let (port, _, world) = machine(0).await;
    let dir = tempfile::tempdir()?;
    let mut app = Remote::load(dir.path())?;
    let key = Remote::probe("127.0.0.1", port).await?["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let list = app.add("box", "127.0.0.1", port, "deploy", &key)?["revision"]
        .as_u64()
        .unwrap();
    app.authorize(0, list, PASSWORD).await?;
    let seen = app.view(0, list).await?["revision_id"].as_u64().unwrap();
    world.lock().unwrap().pid = 9000;
    let error = app
        .service(0, seen, "shop", "web", "restart")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("changed"), "{error}");
    assert!(
        !world
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c.starts_with("service"))
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn names_each_kind_of_failure() -> Result<()> {
    let (port, _, world) = machine(0).await;
    let dir = tempfile::tempdir()?;
    let mut app = Remote::load(dir.path())?;
    let real = Remote::probe("127.0.0.1", port).await?["key"]
        .as_str()
        .unwrap()
        .to_owned();

    // A machine that answers with another key is never signed in to.
    let other = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?;
    let list = app.add(
        "imposter",
        "127.0.0.1",
        port,
        "deploy",
        &other.public_key().to_openssh()?,
    )?;
    let list = list["revision"].as_u64().unwrap();
    assert_eq!(code(app.view(0, list).await), "changed");
    assert_eq!(code(app.authorize(0, list, PASSWORD).await), "changed");
    assert!(world.lock().unwrap().authorized.is_empty());

    let list = app.add("real", "127.0.0.1", port, "deploy", &real)?["revision"]
        .as_u64()
        .unwrap();
    app.authorize(0, list, PASSWORD).await?;
    world.lock().unwrap().installed = false;
    assert_eq!(code(app.view(0, list).await), "missing");

    // Nothing listens on a port that was just released.
    let free = TcpListener::bind(("127.0.0.1", 0))
        .await?
        .local_addr()?
        .port();
    assert_eq!(code(Remote::probe("127.0.0.1", free).await), "unreachable");
    Ok(())
}

//! The demo machine through the calls the apps make for a real one. Nothing
//! listens here and no socket opens: the core answers for itself. The clock
//! is paused, so the moment the demo waits before answering costs no time.
use anyhow::Result;
use locker_remote_core::{
    Remote, demo, explain,
    ssh::{self, Session},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::Path, sync::Arc};

/// The records `mobile/ffi/src/lib.rs` decodes a view into.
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

/// Save the demo machine the way the apps do: ask for its key, then add it.
fn add(app: &mut Remote, key: &Value) -> Result<Value> {
    app.add(
        demo::NAME,
        demo::ADDRESS,
        demo::PORT,
        demo::USER,
        key.as_str().unwrap(),
    )
}

/// The app with the demo machine saved, and the list revision to read it with.
async fn phone(dir: &Path) -> Result<(Remote, u64)> {
    let mut app = Remote::load(dir)?;
    let seen = Remote::probe(demo::ADDRESS, demo::PORT).await?;
    let listed = add(&mut app, &seen["key"])?;
    Ok((app, listed["revision"].as_u64().unwrap()))
}

fn revision(view: &Value) -> u64 {
    view["revision_id"].as_u64().unwrap()
}

fn row<'a>(view: &'a Value, project: &str, name: &str) -> &'a Value {
    view["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["project"] == project && row["name"] == name)
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn opens_like_a_real_machine_with_nothing_to_connect_to() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut app = Remote::load(dir.path())?;

    // The key to compare comes from the app itself, and says so.
    let seen = Remote::probe(demo::ADDRESS, demo::PORT).await?;
    assert_eq!(seen["demo"], true);
    assert_eq!(seen["key"], demo::HOST_KEY);
    assert_eq!(seen["algorithm"], "ssh-ed25519");
    assert_eq!(
        seen["fingerprint"],
        "SHA256:yvIAfcldCvbP62wWMQ8TCKo6+OC7APEjgjm00visRag"
    );
    // The address names the demo however it is typed, on any port.
    assert_eq!(Remote::probe("Demo.INVALID", 2222).await?["demo"], true);

    let listed = add(&mut app, &seen["key"])?;
    let saved = &listed["machines"][0];
    assert_eq!(
        (&saved["name"], &saved["address"], &saved["demo"]),
        (&json!(demo::NAME), &json!(demo::ADDRESS), &json!(true))
    );
    assert_eq!(saved["fingerprint"], seen["fingerprint"]);
    let list = listed["revision"].as_u64().unwrap();

    // It lets this device in at once: no key to paste, no password to type.
    let view = app.view(0, list).await?;
    let typed: Inventory = serde_json::from_value(view.clone())?;
    assert!(typed.revision_id > 0);
    let projects: Vec<_> = typed.projects.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(projects, ["blog", "reports", "shop"]);
    // Every project can be read. The real command prints these two only when true.
    assert!(
        typed
            .projects
            .iter()
            .all(|p| p.legacy.is_none() && p.unavailable.is_none())
    );
    assert_eq!((typed.images, typed.volumes), (Some(7), Some(5)));
    let rows: Vec<_> = typed
        .instances
        .iter()
        .map(|s| (s.project.as_str(), s.name.as_str(), s.state.as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            ("blog", "db", "running"),
            ("blog", "site", "running"),
            ("reports", "nightly", "stopped"),
            ("shop", "api", "healthy"),
            ("shop", "cache", "running"),
            ("shop", "db", "healthy"),
            ("shop", "web-1", "healthy"),
            ("shop", "web-2", "healthy"),
            ("shop", "worker", "unhealthy"),
        ]
    );
    for service in &typed.instances {
        let live = service.state != "stopped";
        assert!(
            service
                .image
                .as_deref()
                .is_some_and(|image| image.contains(':'))
        );
        assert_eq!(service.memory_bytes.unwrap() > 1_048_576, live);
        assert_eq!(service.tasks.unwrap() > 0, live);
        assert_eq!(service.restarts, Some(0));
    }
    assert!(
        view["instances"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["tools"].is_null()),
        "launch tokens never reach the app shell"
    );
    // The password step has nothing to do here, and does no harm.
    app.authorize(0, list, "anything").await?;

    // A real machine saved beside it is still dialed. The demo is not.
    let device = listed["device"]["key"].as_str().unwrap();
    let listed = app.add("Build box", "127.0.0.1", 9, "deploy", device)?;
    let list = listed["revision"].as_u64().unwrap();
    assert_eq!(
        (
            &listed["machines"][0]["demo"],
            &listed["machines"][1]["demo"]
        ),
        (&json!(false), &json!(true))
    );
    assert_eq!(
        explain(&app.view(0, list).await.unwrap_err())["code"],
        "unreachable"
    );
    assert_eq!(
        app.view(1, list).await?["instances"]
            .as_array()
            .unwrap()
            .len(),
        9
    );

    // Had anything tried to dial the demo's address, it would have been refused
    // before a name was looked up.
    let error = ssh::probe(demo::ADDRESS, demo::PORT).await.unwrap_err();
    let told = explain(&error);
    assert_eq!(told["code"], "unreachable");
    assert!(
        told["message"]
            .as_str()
            .unwrap()
            .contains("not on a network"),
        "{told}"
    );

    // The app's folder holds the saved machines and the device key, as before.
    // None of the sample data is written.
    let files: BTreeSet<_> = fs::read_dir(dir.path())?
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(
        files,
        BTreeSet::from(["connections.json".to_owned(), "device.key".to_owned()])
    );
    let saved = fs::read_to_string(dir.path().join("connections.json"))?;
    assert!(saved.contains(demo::ADDRESS) && !saved.contains("shop"));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn actions_change_the_sample_data() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, list) = phone(dir.path()).await?;

    let view = app.view(0, list).await?;
    let seen = revision(&view);
    app.service(0, seen, "shop", "web-2", "stop").await?;
    // A view authorizes one write, here as on a real machine.
    let error = app
        .service(0, seen, "shop", "web-1", "stop")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Refresh"), "{error}");

    let view = app.view(0, list).await?;
    let stopped = row(&view, "shop", "web-2");
    assert_eq!(
        (&stopped["state"], &stopped["pid"], &stopped["memory_bytes"]),
        (&json!("stopped"), &Value::Null, &json!(0))
    );
    assert_eq!(row(&view, "shop", "web-1")["state"], "healthy");
    // Only what its state allows.
    let error = app
        .service(0, revision(&view), "shop", "web-2", "stop")
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("Invalid service action"),
        "{error}"
    );

    let view = app.view(0, list).await?;
    app.service(0, revision(&view), "shop", "web-2", "start")
        .await?;
    let view = app.view(0, list).await?;
    let started = row(&view, "shop", "web-2");
    assert_eq!(
        (&started["state"], &started["restarts"]),
        (&json!("healthy"), &json!(1))
    );
    assert!(started["pid"].is_u64());

    // The unhealthy worker comes back healthy, as a new process.
    let before = row(&view, "shop", "worker").clone();
    assert_eq!(before["state"], "unhealthy");
    app.service(0, revision(&view), "shop", "worker", "restart")
        .await?;
    let view = app.view(0, list).await?;
    let worker = row(&view, "shop", "worker");
    assert_eq!(
        (&worker["state"], &worker["restarts"]),
        (&json!("healthy"), &json!(1))
    );
    assert_ne!(worker["pid"], before["pid"]);

    // Two projects each have a `db`. Restarting one leaves the other alone.
    let other = row(&view, "shop", "db")["pid"].clone();
    app.service(0, revision(&view), "blog", "db", "restart")
        .await?;
    let view = app.view(0, list).await?;
    assert_eq!(
        (
            &row(&view, "blog", "db")["restarts"],
            &row(&view, "blog", "db")["state"]
        ),
        (&json!(1), &json!("running"))
    );
    assert_eq!(
        (
            &row(&view, "shop", "db")["restarts"],
            &row(&view, "shop", "db")["pid"]
        ),
        (&json!(0), &other)
    );

    // The stopped one starts, and then everything is up.
    app.service(0, revision(&view), "reports", "nightly", "start")
        .await?;
    let view = app.view(0, list).await?;
    assert_eq!(row(&view, "reports", "nightly")["state"], "running");
    assert!(
        view["instances"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["state"] == "running" || row["state"] == "healthy")
    );
    let error = app
        .service(0, revision(&view), "shop", "nobody", "stop")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("no longer listed"), "{error}");

    // The log tells the same story: it was told to stop, then it started.
    let view = app.view(0, list).await?;
    let log = app.logs(0, revision(&view), "shop", "web-2").await?;
    let text = log["log"].as_str().unwrap();
    let stop = text.find("SIGTERM").unwrap();
    assert!(
        stop < text.rfind("start worker processes").unwrap(),
        "{text}"
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn every_service_has_a_log() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, list) = phone(dir.path()).await?;
    let view = app.view(0, list).await?;
    let seen = revision(&view);
    let typed: Inventory = serde_json::from_value(view)?;
    for service in &typed.instances {
        let log = app.logs(0, seen, &service.project, &service.name).await?;
        let text = log["log"].as_str().unwrap();
        assert!(text.lines().count() >= 3, "{}: {text}", service.name);
        assert!(text.ends_with('\n') && !text.contains('{'), "{text}");
        assert_eq!(log["log_end"], text.len());
        assert!(log["log_error"].is_null());
    }
    // Reading a log again finds what a running service wrote since. A stopped
    // one wrote nothing.
    let read = |log: Value| log["log"].as_str().unwrap().to_owned();
    let first = read(app.logs(0, seen, "shop", "api").await?);
    let second = read(app.logs(0, seen, "shop", "api").await?);
    assert!(second.len() > first.len() && second.starts_with(&first));
    let first = read(app.logs(0, seen, "reports", "nightly").await?);
    assert_eq!(first, read(app.logs(0, seen, "reports", "nightly").await?));
    assert!(first.trim_end().ends_with("stopping"), "{first}");
    assert!(read(app.logs(0, seen, "shop", "worker").await?).contains("health check failed"));
    // A project that is not there, and a view that was spent.
    assert!(app.logs(0, seen, "elsewhere", "api").await.is_err());
    assert!(app.logs(0, seen + 1, "shop", "api").await.is_err());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn starts_over_when_it_is_added_again_or_the_app_restarts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, list) = phone(dir.path()).await?;
    let view = app.view(0, list).await?;
    app.service(0, revision(&view), "shop", "api", "stop")
        .await?;
    assert_eq!(
        row(&app.view(0, list).await?, "shop", "api")["state"],
        "stopped"
    );

    // "Try the demo" a second time: still one demo machine, as it first was.
    let seen = Remote::probe(demo::ADDRESS, demo::PORT).await?;
    let listed = add(&mut app, &seen["key"])?;
    assert_eq!(listed["machines"].as_array().unwrap().len(), 1);
    let list = listed["revision"].as_u64().unwrap();
    let view = app.view(0, list).await?;
    let api = row(&view, "shop", "api");
    assert_eq!(
        (&api["state"], &api["restarts"]),
        (&json!("healthy"), &json!(0))
    );
    app.service(0, revision(&view), "shop", "api", "stop")
        .await?;

    // The app was closed and opened: the demo machine is still saved, and its
    // sample data is as it first was.
    let mut reopened = Remote::load(dir.path())?;
    let listed = reopened.list()?;
    assert_eq!(listed["machines"][0]["demo"], true);
    let list = listed["revision"].as_u64().unwrap();
    assert_eq!(
        row(&reopened.view(0, list).await?, "shop", "api")["state"],
        "healthy"
    );

    // Forgetting it is all it takes to leave the demo.
    let listed = reopened.forget(0, list)?;
    assert!(listed["machines"].as_array().unwrap().is_empty());
    assert_eq!(
        fs::read_to_string(dir.path().join("connections.json"))?,
        "[]"
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn fails_the_way_a_machine_does() -> Result<()> {
    let mut session = Session::demo(Arc::default()).await;
    // The same path as a real refusal: exit 125 and one line on standard error.
    let error = session
        .locker(&["service", "start", "api", "-p", "shop"], b"", 12)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "The machine reported a problem. locker: instance is already running"
    );
    assert_eq!(explain(&error)["code"], "error");
    let error = session.locker(&["down"], b"", 12).await.unwrap_err();
    assert!(
        error.to_string().contains("unrecognized subcommand"),
        "{error}"
    );
    // Operands are checked before the demo sees them, as before a real machine does.
    let error = session
        .locker(&["inspect", "-p", "shop;id", "--logs"], b"", 12)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("Invalid remote operand"),
        "{error}"
    );
    session.close().await;
    Ok(())
}

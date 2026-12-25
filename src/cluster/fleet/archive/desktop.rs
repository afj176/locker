//! Volume operations for an enrolled operator. Recovery does not depend on
//! the presence, environment, or contents of the original project file.
use super::*;
use serde_json::{Value, json};
use std::time::UNIX_EPOCH;

fn summary(tree: &Tree) -> Value {
    json!({"version":tree.version.to_string(),"bytes":tree.size(),"entries":tree.files.len().saturating_sub(1)})
}

pub fn catalog(s: &state::Data, epoch: u64, name: &str) -> Result<Value> {
    let w = &s.world;
    let tree = s.disks.get(name).context("Volume is no longer retained")?;
    let config = w.active.as_ref().map(|a| &a.deployment.cluster);
    let protection = config.and_then(|c| c.protection.get(name));
    let limits = config
        .and_then(|c| c.storage.get(name))
        .map(|k| (*k, protection.map_or(3, |p| p.keep)))
        .or_else(|| w.retained_limits.get(name).copied());
    let keep = limits.map_or(3, |v| v.1);
    let points: Vec<_> = s
        .snapshots
        .get(name)
        .into_iter()
        .flatten()
        .rev()
        .map(summary)
        .collect();
    let pending = w.next.is_some() || w.draining || w.goal.is_some();
    // A live snapshot captures the head when admitted. A restore must
    // reference the exact stopped tree reviewed by the operator.
    let guard = digest(&serde_json::to_vec(&(
        name,
        epoch,
        &w.id,
        w.active.is_some(),
        pending,
        w.active.is_none().then_some(tree.version),
        limits,
        &points,
    ))?);
    Ok(
        json!({"guard":guard,"active":w.active.is_some(),"pending":pending,
        "current":summary(tree),"snapshots":points,"keep":keep,"limit":limits.map(|v|u64::from(v.0)*1024),
        "suggested":protection.and_then(|p|p.every_seconds),"policy":w.policy,"gc":w.gc}),
    )
}

fn backups(dir: &Path, name: &str) -> Result<(Vec<Value>, usize)> {
    let mut files = vec![];
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Some(filename) = entry.file_name().into_string().ok() else {
            continue;
        };
        let Some(id) = filename.strip_suffix(".json").filter(|s| valid_id(s)) else {
            continue;
        };
        let modified = entry
            .metadata()?
            .modified()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        files.push((modified, id.to_owned()));
    }
    files.sort_unstable_by(|a, b| b.cmp(a));
    let count = files.len();
    let mut result = vec![];
    for (time, id) in files.into_iter().take(100) {
        let mut point = match load(dir, &id, name) {
            Ok(tree) if tree.validate(MAX_KIB as usize * 1024).is_ok() => summary(&tree),
            _ => json!({"damaged":true}),
        };
        point["id"] = id.into();
        point["time"] = time.into();
        result.push(point);
    }
    Ok((result, count))
}

async fn inspect(t: &Transport, name: &str, version: Option<u64>) -> Result<Tree> {
    let req = Request::Inspect {
        name: name.into(),
        version,
        list: false,
    };
    let Reply::Manifest(tree) = contact(t, &req, &mut None).await? else {
        bail!("Missing volume data")
    };
    Ok(*tree)
}

pub async fn operate(
    t: &Transport,
    base: &Path,
    name: &str,
    action: &str,
    point: Option<&str>,
    expect: Option<&str>,
) -> Result<Value> {
    ensure!(
        locker_core::valid_name(name) && base.is_absolute(),
        "Invalid volume selection"
    );
    let id = request_id()?;
    let mut leader = None;
    let request = Request::Vault {
        name: name.into(),
        expect: None,
        id: id.clone(),
        change: None,
    };
    let Reply::Dashboard { mut data, .. } = contact(t, &request, &mut leader).await? else {
        bail!("Upgrade the cluster to support Desktop storage")
    };
    let dir = directory(base, "volumes", name)?;
    data["version"] = 1.into();
    data["project"] = t.id.project.clone().into();
    data["name"] = name.into();
    if action == "list" {
        let (points, count) = backups(&dir, name)?;
        data["backups"] = points.into();
        data["total"] = count.into();
        return Ok(data);
    }
    let mut reply = json!({"version":1,"project":t.id.project,"name":name});
    let policy: locker_core::StoragePolicy = serde_json::from_value(data["policy"].clone())?;
    if action == "backup" {
        let snapshot = point
            .map(|s| {
                s.strip_prefix("s-")
                    .context("Select a snapshot")?
                    .parse::<u64>()
                    .context("Invalid snapshot")
            })
            .transpose()?;
        let tree = inspect(t, name, snapshot).await?;
        let key = export(t, &dir, name.into(), tree, policy.compression, true).await?;
        reply["message"] = format!("Backup verified · {}", &key[..12]).into();
        reply["backup"] = key.into();
        return Ok(reply);
    }
    if action == "scrub" {
        ensure!(
            matches!(
                contact(t, &Request::Scrub, &mut leader).await?,
                Reply::Text(_)
            ),
            "Integrity check unconfirmed"
        );
        reply["message"] =
            "Check requested for all storage owners. Watch replica health for repairs.".into();
        return Ok(reply);
    }
    ensure!(
        matches!(action, "verify" | "restore" | "snapshot" | "stop"),
        "Unknown storage action"
    );
    if action != "verify" {
        ensure!(
            data["pending"] == false && data["guard"] == expect.context("Review volume first")?,
            "Volume changed. Review again."
        );
    }
    let gc = data["gc"].as_u64().context("Missing storage fence")?;
    let epoch = t.directory().epoch;
    let restore = if matches!(action, "verify" | "restore") {
        let source = point.context("Select a recovery point")?;
        let (tree, db) = if let Some(key) = source.strip_prefix("b-") {
            let tree = load(&dir, key, name)?;
            (tree, Some(blocks::Depot::open(&dir)?))
        } else {
            let v = source
                .strip_prefix("s-")
                .context("Invalid recovery point")?
                .parse()?;
            (inspect(t, name, Some(v)).await?, None)
        };
        let limit = if action == "restore" {
            ensure!(data["active"] == false, "Stop the project before restoring");
            data["limit"]
                .as_u64()
                .context("Deploy the volume once to establish its limit")? as usize
        } else {
            MAX_KIB as usize * 1024
        };
        tree.validate(limit)
            .map_err(|_| anyhow::anyhow!("Invalid recovery point or insufficient quota"))?;
        if let Some(db) = &db {
            check_lengths(&tree, db)?;
        }
        if action == "verify" {
            if db.is_none() {
                for batch in pages(&tree).chunks(blocks::BATCH) {
                    ensure!(
                        blocks::fetch(t, batch).await?.len() == batch.len(),
                        "Missing snapshot data"
                    );
                }
            }
            reply["message"] = "Recovery point verified, including its data blocks.".into();
            return Ok(reply);
        }
        upload(t, &tree, db.as_deref(), gc, policy).await?;
        Some(Box::new(tree))
    } else {
        None
    };
    let change = (action != "stop").then_some(Action {
        name: name.into(),
        keep: data["keep"].as_u64().context("Missing retention")? as usize,
        restore,
        epoch,
        gc,
    });
    let request = Request::Vault {
        name: name.into(),
        id: id.clone(),
        change,
        expect: expect.map(str::to_owned),
    };
    ensure!(
        matches!(contact(t, &request, &mut leader).await?, Reply::Accepted),
        "Change was not accepted"
    );
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        if let Reply::Status {
            id: done,
            pending: false,
            error: None,
            ..
        } = contact(t, &Request::Status, &mut leader).await?
            && done == id
        {
            break;
        }
        ensure!(
            Instant::now() < until,
            "Commit unconfirmed. Refresh storage before retrying."
        );
        tokio::time::sleep(Duration::from_millis(180)).await;
    }
    reply["message"] = match action {
        "stop" => "Project stopped. Select the recovery point again to restore.",
        "restore" => {
            "Restored. The previous version was snapshotted. Deploy the project when ready."
        }
        _ => "Snapshot committed. Unchanged versions share a single snapshot.",
    }
    .into();
    Ok(reply)
}

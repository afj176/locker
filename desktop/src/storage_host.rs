//! Standalone volumes use a bounded binary SSH stream. Nothing is buffered
//! in the webview. Access paths are always derived from the reviewed target.
use super::*;
use std::{
    io::{Read, Write},
    process::Stdio,
    thread,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
const LIMIT: u64 = (8 << 30) + (128 << 20);

fn digest(reader: &mut impl Read, out: &mut impl Write) -> Result<String> {
    let mut hash = Sha256::new();
    let mut buf = vec![0; 128 * 1024];
    let mut total = 0;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= LIMIT, "Remote backup too large");
        hash.update(&buf[..n]);
        out.write_all(&buf[..n])?;
    }
    ensure!(total > 0, "Empty archive");
    Ok(hex(&hash.finalize()))
}

fn points(dir: &Path) -> Result<(Vec<Value>, usize)> {
    let mut files = vec![];
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|v| v != "tgz") || !entry.file_type()?.is_file() {
            continue;
        }
        let Some(id) = path
            .file_stem()
            .and_then(|v| v.to_str())
            .filter(|s| valid_hash(s))
        else {
            continue;
        };
        let m = entry.metadata()?;
        files.push(json!({"id":id,"bytes":m.len(),"time":m.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()}));
    }
    files.sort_by_key(|f| std::cmp::Reverse(f["time"].as_u64()));
    let count = files.len();
    files.truncate(100);
    Ok((files, count))
}
fn valid_hash(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

// A deployment or instance replacement invalidates the stop confirmation.
pub(super) fn stamp(view: &Value, project: &str) -> Value {
    Value::Array(
        view["instances"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|i| i["project"] == project)
            .map(|i| json!([i["name"], i["tools"], i["state"], i["pid"], i["restarts"]]))
            .collect(),
    )
}

pub(super) fn operation(
    t: &Target,
    alias: &str,
    action: &str,
    point: Option<&str>,
    guard: Option<&str>,
) -> Result<Value> {
    let mut result = json!({"version":1,"project":t.project,"name":t.name});
    let args = [
        "local", "protect", &t.project, &t.name, "list", "none", "none",
    ];
    let list = || -> Result<Value> {
        let bytes = ssh::run(alias, &args)
            .context("Storage requires a matching Locker runtime on the machine")?;
        Ok(serde_json::from_slice(&bytes)?)
    };
    let dir = t.dir();
    if action == "list" {
        let mut view = list()?;
        let (items, count) = points(&dir)?;
        view["backups"] = items.into();
        view["total"] = count.into();
        return Ok(view);
    }
    if action == "stop" {
        let live = ssh::inventory(alias)?;
        let fresh = list()?;
        ensure!(
            guard == fresh["guard"].as_str()
                && fresh["active"] == true
                && t.instances.as_ref() == Some(&stamp(&live, &t.project))
                && !stamp(&live, &t.project).as_array().unwrap().is_empty(),
            "Project changed. Review before stopping."
        );
        ssh::run(alias, &["down", "-p", &t.project])?;
        ensure!(
            list()?["active"] == false,
            "Waiting for the project locks to be released. Refresh storage."
        );
        result["message"] = "Project stopped. Reopen the volume to restore.".into();
        return Ok(result);
    }
    let guard = match guard {
        Some(v) => v.to_owned(),
        None => list()?["guard"]
            .as_str()
            .context("Missing volume identity")?
            .to_owned(),
    };
    ensure!(
        !guard.is_empty()
            && guard.len() <= 128
            && guard.bytes().all(|b| b.is_ascii_digit() || b == b'-')
            && !guard.starts_with('-'),
        "Invalid host volume identity"
    );
    ensure!(
        matches!(action, "verify" | "restore" | "backup" | "snapshot"),
        "Unknown volume action"
    );
    let mut input = Stdio::null();
    if let Some(p) = point {
        if let Some(id) = p.strip_prefix("b-").filter(|s| valid_hash(s)) {
            ensure!(matches!(action, "verify" | "restore"), "Unexpected upload");
            let path = dir.join(format!("{id}.tgz"));
            ensure!(path.symlink_metadata()?.is_file(), "Unsafe backup file");
            let file = fs::File::open(path)?;
            ensure!(file.metadata()?.len() <= LIMIT, "Oversized backup");
            input = file.into();
        } else {
            ensure!(
                p.strip_prefix("s-").is_some_and(valid_hash),
                "Invalid snapshot identity"
            );
        }
    }
    let mut child = ssh::command(alias)?
        .args([
            "local",
            "protect",
            &t.project,
            &t.name,
            action,
            &guard,
            point.unwrap_or("none"),
        ])
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let err = child.stderr.take().unwrap();
    let errors = thread::spawn(move || {
        let mut s = vec![];
        let _ = err.take(2048).read_to_end(&mut s);
        String::from_utf8_lossy(&s).trim().to_string()
    });
    let mut out = child.stdout.take().unwrap();
    let backup = action == "backup";
    let dest = dir.clone();
    let read = thread::spawn(
        move || -> Result<(Value, Option<(NamedTempFile, String)>)> {
            if backup {
                let mut header = [0; 65];
                out.read_exact(&mut header)?;
                let hash = std::str::from_utf8(&header[..64])?;
                ensure!(
                    header[64] == b'\n' && valid_hash(hash),
                    "Invalid archive receipt"
                );
                let mut file = NamedTempFile::new_in(dest)?;
                ensure!(
                    digest(&mut out, &mut file)? == hash,
                    "Backup transfer failed verification"
                );
                file.as_file().sync_all()?;
                Ok((Value::Null, Some((file, hash.into()))))
            } else {
                let mut bytes = vec![];
                out.take(65536).read_to_end(&mut bytes)?;
                Ok((serde_json::from_slice(&bytes)?, None))
            }
        },
    );
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(1800) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("SSH timed out. Check the remote volume before retrying.")
        }
        thread::sleep(Duration::from_millis(60));
    };
    let error = errors.join().unwrap_or_default();
    ensure!(
        status.success(),
        "Storage operation on {alias} failed. {error}"
    );
    let (value, download) = read
        .join()
        .map_err(|_| anyhow::anyhow!("Backup stream interrupted"))??;
    if let Some((file, hash)) = download {
        if let Some(p) = point {
            ensure!(p.strip_prefix("s-") == Some(&hash), "Snapshot changed")
        }
        file.persist(dir.join(format!("{hash}.tgz")))?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        result["message"] = format!("Backup verified · {}", &hash[..12]).into();
        return Ok(result);
    }
    Ok(value)
}

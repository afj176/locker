//! Operator-only stream, separate from Raft and health reports. The selector
//! is a committed placement key. The worker chooses every filesystem path.
use super::*;
use serde_json::Value;

#[cfg(target_os = "linux")]
fn live(s: &state::Data, t: &Transport, key: &str) -> Result<std::path::PathBuf> {
    let roster = t.directory();
    ensure!(
        roster.majority(s)
            && roster
                .members
                .get(&t.id.name)
                .is_some_and(|p| p.id == t.local_id && p.voter)
            && s.world.wanted(&t.id.name).contains_key(key),
        "Replica moved or quorum lost"
    );
    let dir = s
        .local
        .get(key)
        .and_then(|l| l.console.as_ref())
        .context("Replica unavailable")?;
    Ok(dir.path().to_owned())
}

#[cfg(target_os = "linux")]
fn inspect(dir: &Path, logs: bool) -> Result<(Value, PathBuf)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut sockets = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .filter(|e| e.file_name().as_encoded_bytes().starts_with(b"desk-"));
    let entry = sockets.next().context("Replica restarting")?;
    ensure!(
        sockets.next().is_none() && entry.file_type()?.is_dir(),
        "Replica restarting"
    );
    let socket = entry.path().join("io");
    let mut data = serde_json::json!({"launch":digest(socket.as_os_str().as_encoded_bytes())});
    if logs {
        let mut file = fs::File::open(dir.join("output.log"))?;
        let start = file.metadata()?.len().saturating_sub(65536);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = vec![];
        file.take(65536).read_to_end(&mut bytes)?;
        data["log"] = String::from_utf8_lossy(&bytes).into_owned().into();
        data["log_end"] = (start + bytes.len() as u64).into();
    }
    Ok((data, socket))
}

#[cfg(target_os = "linux")]
pub(super) async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    t: &Transport,
    shared: &Shared,
    mut stream: S,
    request: &[u8],
) -> Result<()> {
    let (key, launch): (String, Option<String>) = serde_json::from_slice(request)?;
    let dir = live(&shared.read().unwrap(), t, &key)?;
    let path = dir.clone();
    let logs = launch.is_none();
    let (data, socket) = tokio::task::spawn_blocking(move || inspect(&path, logs)).await??;
    ensure!(
        live(&shared.read().unwrap(), t, &key)? == dir,
        "Replica changed"
    );
    let Some(launch) = launch else {
        return send(&mut stream, TOOLS, &serde_json::to_vec(&data)?).await;
    };
    ensure!(data["launch"] == launch, "Launch changed");
    let mut guest = tokio::net::UnixStream::connect(socket).await?;
    // Only a container PTY is available on this connection. The operator
    // cannot supply the helper's initial operation or a path.
    guest.write_all(b"null\n").await?;
    send(&mut stream, TOOLS, b"{}").await?;
    let relay = copy_bidirectional(&mut stream, &mut guest);
    tokio::pin!(relay);
    loop {
        if let Ok(result) = timeout(Duration::from_secs(1), &mut relay).await {
            result?;
            return Ok(());
        }
        ensure!(
            live(&shared.read().unwrap(), t, &key)? == dir,
            "Session revoked"
        );
    }
}

pub(in crate::cluster::fleet) async fn operator(
    t: &Transport,
    node: &str,
    key: &str,
    launch: Option<String>,
) -> Result<Option<Value>> {
    use std::io::{Read, Write};
    let shell = launch.is_some();
    let (stream, data) = timeout(DEADLINE, async {
        let mut stream = t.connect(node).await?;
        send(&mut stream, TOOLS, &serde_json::to_vec(&(key, launch))?).await?;
        let (kind, data) = read(&mut stream)
            .await
            .context("Replica unavailable or changed. Refresh and check the node version.")?;
        ensure!(
            kind == TOOLS && data.len() <= 512 * 1024,
            "Invalid tools reply"
        );
        Ok::<_, anyhow::Error>((stream, data))
    })
    .await??;
    if !shell {
        return Ok(Some(serde_json::from_slice(&data)?));
    }
    // A blocking stdin handle must never hold the async runtime open when
    // the remote process exits. A bounded channel applies backpressure.
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(8);
    std::thread::spawn(move || {
        let mut buf = [0; 8192];
        let mut stdin = std::io::stdin().lock();
        while let Ok(n) = stdin.read(&mut buf) {
            if n == 0 || tx.blocking_send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    tokio::spawn(async move {
        while let Some(bytes) = rx.recv().await {
            if writer.write_all(&bytes).await.is_err() {
                return;
            }
        }
        let _ = writer.shutdown().await;
    });
    let mut out = std::io::stdout().lock();
    let mut buf = [0; 8192];
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        out.flush()?;
    }
    Ok(None)
}

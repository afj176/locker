//! Local observer. Read bounded tails outside the supervisor's control loop.
use super::*;
use serde_json::{Value, json};
use std::os::unix::fs::OpenOptionsExt;

pub(super) fn run(dir: &Path, name: &str, op: &str, instance: Option<String>) -> Result<()> {
    let inspect = matches!(op, "inspect" | "inspect-logs");
    let mut socket = match env::set_current_dir(dir).and_then(|_| UnixStream::connect("control")) {
        Ok(s) => s,
        Err(e)
            if inspect
                && matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
        {
            println!(
                "{}",
                json!({"version":1,"project":name,"active":false,"instances":[]})
            );
            return Ok(());
        }
        Err(e) => return Err(e).context("no local supervisor"),
    };
    if !inspect {
        let id = instance.context("missing instance")?;
        ensure!(valid_name(&id), "invalid instance");
        socket.write_all(format!("service7\n{op}\n{id}").as_bytes())?;
        socket.shutdown(Shutdown::Write)?;
        return response(socket);
    }
    socket.set_read_timeout(Some(Duration::from_secs(8)))?;
    socket.write_all(b"inspect7")?;
    socket.shutdown(Shutdown::Write)?;
    let mut reply = String::new();
    socket.take(8 * 1024 * 1024).read_to_string(&mut reply)?;
    if reply.starts_with("ERROR unknown request") {
        // Never auto-restart a project just to upgrade its supervisor.
        bail!("older supervisor for {name}. Stop and start this project to enable live stats");
    }
    if let Some(error) = reply.strip_prefix("ERROR ") {
        bail!("{}", error.trim())
    }
    if op == "inspect" {
        println!("{reply}");
        return Ok(());
    }
    let mut data: Value = serde_json::from_str(&reply)?;
    let rows = data["instances"]
        .as_array_mut()
        .context("invalid inspection response")?;
    let limit = (256 * 1024 / rows.len().max(1)).min(64 * 1024) as u64;
    for row in rows {
        let id = row["name"].as_str().context("invalid instance")?;
        ensure!(valid_name(id), "invalid instance");
        match log_tail(&format!("{id}.log"), limit) {
            Ok((end, text)) => {
                row["log_end"] = end.into();
                row["log"] = text.into();
            }
            Err(error) => row["log_error"] = error.to_string().into(),
        }
    }
    println!("{data}");
    Ok(())
}

fn log_tail(path: &str, limit: u64) -> io::Result<(u64, String)> {
    let mut file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let start = file.metadata()?.len().saturating_sub(limit);
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    file.take(limit).read_to_end(&mut buf)?;
    Ok((
        start + buf.len() as u64,
        String::from_utf8_lossy(&buf).into_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tails_keep_byte_offsets_and_tolerate_non_utf8() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(b"ignore\n\xffOK\n").unwrap();
        let path = f.path().to_str().unwrap();
        assert_eq!(log_tail(path, 4).unwrap(), (11, "�OK\n".into()));
        assert_eq!(log_tail(path, 0).unwrap(), (11, String::new()));
    }
}

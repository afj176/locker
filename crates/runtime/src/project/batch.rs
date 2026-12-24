//! The host sends project metadata once, followed by individual bounded
//! contexts in canonical service order. Only the unprivileged coordinator
//! handles this stream. Small requests may be retained by the supervisor
//! for an authenticated, read-only cache check.
use super::{Bundle, state};
use anyhow::{Context, Result, ensure};
use locker_core::{BUNDLE_LIMIT, CONTEXT_LIMIT};
use std::{
    env,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    process::{Command, Stdio},
    time::Duration,
};

fn number(reader: &mut impl Read) -> Result<u32> {
    let mut bytes = [0; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn size(reader: &mut impl Read, limit: u64) -> Result<u64> {
    let n = u64::from(number(reader)?);
    ensure!(n > 0 && n <= limit, "invalid request length");
    Ok(n)
}

fn owned(name: &str, busy: &[u16]) -> Result<bool> {
    if busy.is_empty() {
        return Ok(true);
    }
    let dir = state(name)?;
    let mut stream = match env::set_current_dir(dir).and_then(|_| UnixStream::connect("control")) {
        Ok(s) => s,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(false);
        }
        Err(e) => return Err(e.into()),
    };
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
    stream.write_all(b"ports")?;
    stream.shutdown(Shutdown::Write)?;
    let mut result = String::new();
    stream.take(500_000).read_to_string(&mut result)?;
    let ports: std::collections::BTreeSet<u16> =
        result.lines().map(str::parse).collect::<Result<_, _>>()?;
    Ok(busy.iter().all(|p| ports.contains(p)))
}

pub(super) fn read(policy: &str) -> Result<(Vec<u8>, Vec<u8>)> {
    ensure!(
        matches!(policy, "always" | "missing" | "never"),
        "invalid pull policy"
    );
    let mut input = io::stdin().lock();
    let budget = number(&mut input)?;
    let count = number(&mut input)?;
    ensure!(count <= 65535, "too many host ports");
    let mut busy = Vec::new();
    for _ in 0..count {
        let mut port = [0; 2];
        input.read_exact(&mut port)?;
        busy.push(u16::from_le_bytes(port));
    }
    let mut wire = vec![0; size(&mut input, BUNDLE_LIMIT)? as usize];
    input.read_exact(&mut wire)?;
    let bundle: Bundle = serde_json::from_slice(&wire)?;
    bundle.validate()?;
    bundle.project.validate_execution()?;
    if !owned(bundle.project.name(), &busy)? {
        // The host will wait for a stale relay to release its port or fail.
        std::process::exit(75);
    }
    let mut saved = budget.to_le_bytes().to_vec();
    saved.extend_from_slice(&(wire.len() as u32).to_le_bytes());
    saved.extend_from_slice(&wire);
    if saved.len() > locker_core::LIVE_CHECK_LIMIT
        || bundle.bind_root.is_some()
        || bundle
            .project
            .workload()
            .services
            .values()
            .all(|s| s.ports.is_empty())
    {
        saved = Vec::new();
    }
    for spec in bundle
        .project
        .workload()
        .services
        .values()
        .filter(|s| s.build.is_some())
    {
        let n = size(&mut input, CONTEXT_LIMIT * 2)?;
        let mut child = Command::new(locker_images::sibling("locker-project")?)
            .args(["build", policy, &budget.to_string()])
            .current_dir("/")
            .stdin(Stdio::piped())
            .spawn()
            .context("starting build worker")?;
        let sent = (|| -> io::Result<u64> {
            let mut pipe = child.stdin.take().unwrap();
            if !saved.is_empty() && saved.len() + 4 + n as usize <= locker_core::LIVE_CHECK_LIMIT {
                saved.extend_from_slice(&(n as u32).to_le_bytes());
                let start = saved.len();
                saved.resize(start + n as usize, 0);
                input.read_exact(&mut saved[start..])?;
                pipe.write_all(&saved[start..])?;
                Ok(n)
            } else {
                saved.clear();
                io::copy(&mut input.by_ref().take(n), &mut pipe)
            }
        })();
        let status = child.wait()?;
        ensure!(sent? == n, "truncated build request");
        ensure!(status.success(), "build failed for {}", spec.image);
    }
    ensure!(input.read(&mut [0])? == 0, "unexpected batch data");
    Ok((wire, saved))
}
pub(super) fn remember(saved: &[u8]) -> Result<()> {
    let mut socket = UnixStream::connect("control")?;
    socket.set_write_timeout(Some(Duration::from_secs(1)))?;
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    socket.write_all(b"remember10\n")?;
    socket.write_all(saved)?;
    socket.shutdown(Shutdown::Write)?;
    socket.read_exact(&mut [0])?;
    Ok(())
}

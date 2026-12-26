//! Frames on a pinned connection, and the loop an operator uses to reach the
//! leader. Nodes speak more frame kinds than this. They are defined beside the
//! code that serves them.
use crate::{Roster, Transport};
use anyhow::{Result, bail, ensure};
use serde::{Serialize, de::DeserializeOwned};
use std::time::{Duration, Instant};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

/// One operator request and its one reply.
pub const API: u8 = 3;
pub const LIMIT: usize = 24 * 1024 * 1024;
pub const DEADLINE: Duration = Duration::from_secs(6);

pub async fn send<W: AsyncWrite + Unpin>(w: &mut W, kind: u8, data: &[u8]) -> Result<()> {
    ensure!(data.len() <= LIMIT, "oversized fleet frame");
    let mut header = [0; 5];
    header[0] = kind;
    header[1..].copy_from_slice(&(data.len() as u32).to_be_bytes());
    if data.len() <= 16 * 1024 - 5 {
        let mut frame = Vec::with_capacity(5 + data.len());
        frame.extend(header);
        frame.extend(data);
        w.write_all(&frame).await?;
    } else {
        w.write_all(&header).await?;
        w.write_all(data).await?;
    }
    w.flush().await?;
    Ok(())
}
pub async fn read<R: AsyncRead + Unpin>(r: &mut R) -> Result<(u8, Vec<u8>)> {
    let kind = r.read_u8().await?;
    let n = r.read_u32().await? as usize;
    ensure!(n <= LIMIT, "oversized fleet frame");
    let mut bytes = vec![0; n];
    r.read_exact(&mut bytes).await?;
    Ok((kind, bytes))
}

/// What the loop has to know about a reply to find the leader.
pub enum Outcome {
    /// This node is not the leader. It may name the one it follows.
    Redirect(Option<String>),
    /// The cluster refused. Only "no live majority" is worth asking again.
    Refused(String),
    /// The leader answered. Its reply may carry the current membership.
    Done(Option<Roster>),
}

pub trait Answer: DeserializeOwned {
    fn outcome(&self) -> Outcome;
}

pub trait Ask: Serialize {
    type Reply: Answer;
    /// A request that must never be sent twice says what to conclude when its
    /// reply is lost. The lost reply may hide a change that was committed.
    fn lost(&self) -> Option<Self::Reply> {
        None
    }
}

pub async fn admin<Q: Ask>(t: &Transport, node: &str, req: &Q) -> Result<Q::Reply> {
    timeout(DEADLINE, async {
        let mut tls = timeout(Duration::from_millis(1200), t.connect(node)).await??;
        send(&mut tls, API, &serde_json::to_vec(req)?).await?;
        let (kind, data) = match read(&mut tls).await {
            Ok(frame) => frame,
            // Never resubmit such a request through a new leader, even if the
            // first connection failed.
            Err(e) => {
                return match req.lost() {
                    Some(reply) => Ok(reply),
                    None => Err(e),
                };
            }
        };
        ensure!(kind == API, "invalid admin reply");
        Ok(serde_json::from_slice(&data)?)
    })
    .await?
}

/// Ask the voters in turn until the leader answers, for up to 15 seconds.
/// `preferred` remembers the leader between requests.
pub async fn contact<Q: Ask>(
    t: &Transport,
    req: &Q,
    preferred: &mut Option<String>,
) -> Result<Q::Reply> {
    let start = Instant::now();
    let mut last = "no elected leader".to_string();
    while start.elapsed() < Duration::from_secs(15) {
        let roster = t.directory();
        let mut names: Vec<_> = roster.voters().collect();
        names.sort_by_key(|n| Some(*n) != preferred.as_ref());
        for n in names {
            match admin(t, n, req).await {
                Ok(reply) => match reply.outcome() {
                    Outcome::Redirect(leader) => *preferred = leader,
                    Outcome::Refused(s) if s == "no live majority" => last = s,
                    Outcome::Refused(s) => return Err(anyhow::Error::msg(s)),
                    Outcome::Done(roster) => {
                        if let Some(roster) = roster {
                            t.install(roster)?;
                        }
                        *preferred = Some(n.clone());
                        return Ok(reply);
                    }
                },
                Err(e) => last = format!("{n}: {e:#}"),
            }
        }
        tokio::time::sleep(Duration::from_millis(220)).await;
    }
    bail!("cluster unavailable. {last}")
}

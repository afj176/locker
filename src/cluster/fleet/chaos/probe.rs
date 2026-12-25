//! Optional application evidence. Timestamp comparisons are local to one
//! Linux monotonic clock. Never compare these values across real machines.
use super::*;
use ring::digest::{SHA256, digest};

pub(super) fn now() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

#[derive(Serialize)]
pub(super) struct Pulse {
    pub sequence: u64,
    pub last_ns: u64,
    pub first_ns: u64,
    pub first_sequence: u64,
    pub prior_ns: u64,
}

impl Pulse {
    fn parse(page: &[u8]) -> Result<Self> {
        ensure!(
            page.len() == 4096
                && &page[..8] == b"LKPULSE1"
                && digest(&SHA256, &page[..4064]).as_ref() == &page[4064..],
            "invalid pulse page or checksum"
        );
        let field = |at: usize| u64::from_le_bytes(page[at..at + 8].try_into().unwrap());
        let sample = Self {
            sequence: field(8),
            last_ns: field(16),
            first_ns: field(24),
            first_sequence: field(32),
            prior_ns: field(40),
        };
        ensure!(
            sample.first_sequence > 0
                && sample.first_sequence < sample.sequence
                && sample.first_ns > sample.prior_ns
                && sample.first_ns <= sample.last_ns
                && sample.last_ns <= now(),
            "missing or invalid pulse timing"
        );
        Ok(sample)
    }

    pub fn gap_ms(&self) -> f64 {
        (self.first_ns - self.prior_ns) as f64 / 1e6
    }
}

pub(super) async fn read(lab: &mut Lab, volume: &str, file: Option<&str>) -> Result<Option<Pulse>> {
    let Some(file) = file else { return Ok(None) };
    let request = Request::Inspect {
        name: volume.to_owned(),
        version: None,
        list: false,
    };
    let Reply::Manifest(tree) = contact(&lab.operator, &request, &mut lab.leader).await? else {
        bail!("no live volume manifest");
    };
    let f = tree
        .files
        .values()
        .find(|f| f.parent == 1 && f.name == file)
        .context("missing pulse file")?;
    ensure!(
        f.length == 4096 && f.blocks.len() == 1,
        "expected one 4096-byte pulse"
    );
    let id = &f.blocks.get(&0).context("missing pulse block")?.0;
    let pages = blocks::fetch(&lab.operator, std::slice::from_ref(id)).await?;
    Ok(Some(Pulse::parse(
        pages[id].get(..4096).context("short pulse block")?,
    )?))
}

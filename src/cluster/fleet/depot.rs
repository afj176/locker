//! Garbage collection is ordered by a Raft fence. A sender cannot commit a
//! preparation from an earlier sweep. Followers reject pushes from the future
//! until their own fence is installed. Saves during a scan pin the ID, even
//! when an identical immutable file already exists.
use super::*;
use flate2::read::DeflateDecoder;
use locker_core::storage::{LARGE_PAGE, valid_id};
use std::{
    io::{Read, Write},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

pub(super) const CONTEXT: &[u8] = b"block-sweep-v1";
const FAST: &[u8] = b"LK66L";
pub(super) struct Encoded<'a> {
    pub id: String,
    pub bytes: &'a [u8],
    pub compressed: bool,
    pub raw: usize,
}
const MAGIC: &[u8] = b"LK65Z";
// Avoid paying the compression cost on already compressed or random payloads.
// This is only a heuristic. It never changes the bytes addressed by the hash.
fn compressible(data: &[u8]) -> bool {
    if data.len() < 512 {
        return true;
    }
    let mut seen = [false; 256];
    let mut count = 0;
    for &b in &data[..512] {
        if !seen[b as usize] {
            seen[b as usize] = true;
            count += 1;
        }
    }
    count < 200
}
pub(super) fn encode(data: &[u8], compress: bool) -> Result<std::borrow::Cow<'_, [u8]>> {
    if compress && data.len() >= 128 && compressible(data) {
        let mut encoded = FAST.to_vec();
        encoded.extend(lz4_flex::block::compress_prepend_size(data));
        if encoded.len() + 16 < data.len() {
            return Ok(encoded.into());
        }
    }
    Ok(data.into())
}
pub(super) fn decode(data: &[u8]) -> Result<Vec<u8>> {
    if let Some(src) = data.strip_prefix(FAST) {
        ensure!(src.len() > 4, "short LZ4 block");
        let len = u32::from_le_bytes(src[..4].try_into().unwrap()) as usize;
        ensure!((1..=LARGE_PAGE).contains(&len), "invalid LZ4 length");
        let raw = lz4_flex::block::decompress(&src[4..], len)?;
        ensure!(raw.len() == len, "incomplete LZ4 block");
        return Ok(raw);
    }
    let mut decoder =
        DeflateDecoder::new(data.strip_prefix(MAGIC).context("missing block header")?);
    let mut out = Vec::new();
    decoder
        .by_ref()
        .take(LARGE_PAGE as u64 + 1)
        .read_to_end(&mut out)?;
    ensure!(
        !out.is_empty()
            && out.len() <= LARGE_PAGE
            && decoder.total_in() as usize + MAGIC.len() == data.len(),
        "invalid compressed block"
    );
    Ok(out)
}

#[derive(Default)]
struct Index {
    packs: Option<packs::Packs>,
    loose_blocks: u64,
    loose_bytes: u64,
    generation: u64,
    damaged: BTreeSet<String>,
    pins: Option<BTreeSet<String>>,
}
pub(super) struct Depot {
    path: PathBuf,
    // Applying Raft entries must not wait for a pack sync. The index lock
    // may nest this short memory-only lock, never the other way round.
    verified: std::sync::RwLock<std::collections::HashSet<String>>,
    pub writes: AtomicU64,
    pub sent: AtomicU64,
    pub encoded: AtomicU64,
    pub reclaimed: AtomicU64,
    pub removed: AtomicU64,
    pub sweeps: AtomicU64,
    pub faults: AtomicU64,
    pub sweep_errors: AtomicU64,
    pub sweep_failed: AtomicBool,
    pub compress: AtomicBool,
    index: std::sync::Mutex<Index>,
}
pub(super) fn sync_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}
impl Depot {
    #[cfg(test)]
    pub fn with_blocked_index(&self, wait: impl FnOnce()) {
        let _guard = self.index.lock().unwrap();
        wait();
    }
    pub fn open(root: &Path) -> Result<Arc<Self>> {
        let path = root.join("blocks");
        fs::create_dir_all(&path)?;
        ensure!(path.symlink_metadata()?.is_dir(), "unsafe block directory");
        sync_dir(root)?;
        Ok(Arc::new(Self {
            path,
            verified: Default::default(),
            writes: 0.into(),
            sent: 0.into(),
            encoded: 0.into(),
            reclaimed: 0.into(),
            removed: 0.into(),
            sweeps: 0.into(),
            faults: 0.into(),
            sweep_errors: 0.into(),
            sweep_failed: false.into(),
            compress: true.into(),
            index: Default::default(),
        }))
    }
    // Operator backups retain the portable, independently verifiable loose layout.
    pub fn node(root: &Path) -> Result<Arc<Self>> {
        let db = Self::open(root)?;
        // Older voters can still have individual blocks alongside the packs.
        let mut i = db.index.lock().unwrap();
        i.packs = Some(packs::Packs::open(&db.path)?);
        for entry in fs::read_dir(&db.path)? {
            let entry = entry?;
            if entry.file_name().to_str().is_some_and(valid_id) && entry.file_type()?.is_file() {
                i.loose_blocks += 1;
                i.loose_bytes += entry.metadata()?.len();
            }
        }
        drop(i);
        Ok(db)
    }
    #[cfg(target_os = "linux")]
    pub fn available_mib(&self) -> Option<u64> {
        let stats = rustix::fs::statvfs(&self.path).ok()?;
        Some(stats.f_bavail.saturating_mul(stats.f_frsize) / (1024 * 1024))
    }
    pub fn usage(&self) -> (u64, u64, u64) {
        let i = self.index.lock().unwrap();
        let (packs, blocks, bytes) = i.packs.as_ref().map_or((0, 0, 0), packs::Packs::totals);
        (packs, blocks + i.loose_blocks, bytes + i.loose_bytes)
    }
    pub fn check_files(&self) -> Result<()> {
        let mut i = self.index.lock().unwrap();
        if let Some(p) = &mut i.packs {
            for id in p.check_files()? {
                self.invalidate(&mut i, &id);
            }
        }
        Ok(())
    }
    fn invalidate(&self, index: &mut Index, id: &str) {
        self.verified.write().unwrap().remove(id);
        if index.damaged.insert(id.to_owned()) {
            self.faults.fetch_add(1, Ordering::Release);
        }
    }
    pub fn read(&self, id: &str) -> Result<Vec<u8>> {
        ensure!(valid_id(id), "invalid block ID");
        let mut i = self.index.lock().unwrap();
        let packed = i.packs.as_ref().is_some_and(|p| p.contains(id));
        let result = if packed {
            i.packs.as_mut().unwrap().read(id)
        } else {
            self.loose(id)
        };
        if result.is_err() && (packed || self.known(id) || self.path.join(id).is_file()) {
            self.invalidate(&mut i, id);
        }
        result
    }
    fn loose(&self, id: &str) -> Result<Vec<u8>> {
        let path = self.path.join(id);
        let m = path.symlink_metadata()?;
        ensure!(m.is_file() && m.len() <= LARGE_PAGE as u64, "invalid block");
        let data = fs::read(path)?;
        // Original uncompressed files are valid even when they start with MAGIC.
        if digest(&data) == id {
            return Ok(data);
        }
        let raw = decode(&data)?;
        ensure!(digest(&raw) == id, "corrupt block {id}");
        Ok(raw)
    }
    pub fn damaged(&self, id: &str) -> bool {
        self.index.lock().unwrap().damaged.contains(id)
    }
    pub fn known(&self, id: &str) -> bool {
        self.verified.read().unwrap().contains(id)
    }
    pub fn remember(&self, ids: impl Iterator<Item = String>) {
        let mut index = self.index.lock().unwrap();
        for id in ids {
            if index.pins.is_some()
                && !index.packs.as_ref().is_some_and(|p| p.contains(&id))
                && !self.path.join(&id).is_file()
            {
                continue;
            }
            if let Some(pins) = &mut index.pins {
                pins.insert(id.clone());
            }
            index.damaged.remove(&id);
            self.verified.write().unwrap().insert(id);
        }
    }
    pub fn receive(&self, bytes: &[u8], generation: Option<u64>) -> Result<()> {
        let blocks = blocks::parse(bytes)?;
        let mut index = self.index.lock().unwrap();
        ensure!(
            generation.is_none_or(|g| g == index.generation),
            "storage fence changed"
        );
        let packs = index.packs.as_mut().context("expected node store")?;
        let (raw, encoded) = packs.append(&blocks)?;
        let mut verified = self.verified.write().unwrap();
        for b in blocks {
            if let Some(pins) = &mut index.pins {
                pins.insert(b.id.clone());
            }
            if !index.damaged.contains(&b.id) {
                verified.insert(b.id);
            }
        }
        self.writes.fetch_add(raw, Ordering::Relaxed);
        self.encoded.fetch_add(encoded, Ordering::Relaxed);
        Ok(())
    }
    pub fn save(&self, batch: &blocks::Batch) -> Result<()> {
        self.store(batch, None)
    }
    pub fn store(&self, batch: &blocks::Batch, generation: Option<u64>) -> Result<()> {
        if self.index.lock().unwrap().packs.is_some() {
            for (id, bytes) in batch {
                ensure!(digest(bytes) == *id, "invalid block payload");
            }
            for chunk in batch.iter().collect::<Vec<_>>().chunks(blocks::BATCH) {
                let mut data = Vec::new();
                for (_, bytes) in chunk {
                    blocks::put_frame(&mut data, bytes, self.compress.load(Ordering::Relaxed))?;
                }
                self.receive(&data, generation)?;
            }
            return Ok(());
        }
        let mut wrote = false;
        for (id, data) in batch {
            ensure!(
                !data.is_empty() && data.len() <= LARGE_PAGE && digest(data) == *id,
                "invalid block payload"
            );
            {
                let mut i = self.index.lock().unwrap();
                ensure!(
                    generation.is_none_or(|g| g == i.generation),
                    "storage fence changed"
                );
                if let Some(pins) = &mut i.pins {
                    pins.insert(id.clone());
                }
            }
            if self.read(id).is_ok() {
                continue;
            }
            let bytes = encode(data, self.compress.load(Ordering::Relaxed))?;
            let mut tmp = tempfile::NamedTempFile::new_in(&self.path)?;
            tmp.write_all(&bytes)?;
            tmp.as_file().sync_all()?;
            tmp.persist(self.path.join(id))?;
            self.writes.fetch_add(data.len() as u64, Ordering::Relaxed);
            self.encoded
                .fetch_add(bytes.len() as u64, Ordering::Relaxed);
            wrote = true;
        }
        if wrote {
            sync_dir(&self.path)?;
        }
        self.remember(batch.keys().cloned());
        ensure!(
            generation.is_none_or(|g| g == self.index.lock().unwrap().generation),
            "storage fence changed"
        );
        Ok(())
    }
    pub fn reset(&self, generation: u64) {
        let mut index = self.index.lock().unwrap();
        index.generation = generation;
        index.pins = None;
    }
    pub fn start(&self, generation: u64) {
        let mut index = self.index.lock().unwrap();
        index.generation = generation;
        index.pins = Some(BTreeSet::new());
    }
    pub fn sweep(&self, generation: u64, live: BTreeSet<String>) -> Result<()> {
        let segments = self
            .index
            .lock()
            .unwrap()
            .packs
            .as_ref()
            .map(|p| p.candidates(&live))
            .unwrap_or_default();
        for segment in segments {
            let mut index = self.index.lock().unwrap();
            if index.generation != generation {
                return Ok(());
            }
            let Index {
                pins,
                packs,
                damaged,
                ..
            } = &mut *index;
            let Some(pins) = pins.as_ref() else {
                return Ok(());
            };
            let (removed, len) = packs.as_mut().unwrap().collect(segment, &live, pins)?;
            for id in &removed {
                self.verified.write().unwrap().remove(id);
                damaged.remove(id);
            }
            self.reclaimed.fetch_add(len, Ordering::Relaxed);
            self.removed
                .fetch_add(removed.len() as u64, Ordering::Relaxed);
        }
        for file in fs::read_dir(&self.path)? {
            let file = file?;
            let Some(id) = file.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !valid_id(&id) || live.contains(&id) || !file.file_type()?.is_file() {
                continue;
            }
            let mut index = self.index.lock().unwrap();
            if index.generation != generation || index.pins.is_none() {
                return Ok(());
            }
            if index.pins.as_ref().unwrap().contains(&id) {
                continue;
            }
            let len = file.metadata()?.len();
            fs::remove_file(file.path())?;
            index.loose_blocks = index.loose_blocks.saturating_sub(1);
            index.loose_bytes = index.loose_bytes.saturating_sub(len);
            self.verified.write().unwrap().remove(&id);
            index.damaged.remove(&id);
            self.removed.fetch_add(1, Ordering::Relaxed);
            self.reclaimed.fetch_add(len, Ordering::Relaxed);
        }
        sync_dir(&self.path)?;
        let mut index = self.index.lock().unwrap();
        if index.generation == generation {
            index.pins = None;
        }
        self.sweep_failed.store(false, Ordering::Relaxed);
        self.sweeps.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

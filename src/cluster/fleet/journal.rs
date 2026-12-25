//! Durable Raft suffix and immutable content-addressed checkpoints.
use super::*;
use protobuf::Message as _;
use raft::{
    Storage,
    eraftpb::{Entry, HardState, Snapshot},
    storage::MemStorage,
};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
pub(super) struct Journal {
    pub snapshot: Snapshot,
    saved: String,
    pub legacy: bool,
    pub path: PathBuf,
    pub hard: HardState,
    pub entries: Vec<Entry>,
    file: Option<fs::File>,
    persisted: usize,
    end: u64,
}

impl Journal {
    pub fn empty(path: PathBuf) -> Self {
        Self {
            path,
            saved: String::new(),
            legacy: false,
            snapshot: Snapshot::default(),
            hard: HardState::default(),
            entries: vec![],
            file: None,
            persisted: 0,
            end: 0,
        }
    }
    pub fn open(path: PathBuf) -> Result<Self> {
        let mut journal = Self::empty(path);
        if journal.path.try_exists()? {
            let mut input = std::io::BufReader::new(fs::File::open(&journal.path)?);
            let mut header = [0; 8];
            input.read_exact(&mut header)?;
            ensure!(
                &header == b"LOCKER66"
                    || &header == b"LOCKER65"
                    || &header == b"LOCKER64"
                    || &header == b"LOCKER63"
                    || &header == b"LOCKER61",
                "unknown Raft storage format"
            );
            journal.legacy = matches!(&header, b"LOCKER61" | b"LOCKER63");
            let mut count = [0; 8];
            input.read_exact(&mut count)?;
            let mut frame = || -> Result<Vec<u8>> {
                let mut n = [0; 4];
                input.read_exact(&mut n)?;
                let n = u32::from_le_bytes(n) as usize;
                ensure!(n <= 8 * 1024 * 1024, "oversized log entry");
                let mut bytes = vec![0; n];
                input.read_exact(&mut bytes)?;
                Ok(bytes)
            };
            journal.hard = HardState::parse_from_bytes(&frame()?)?;
            if &header != b"LOCKER61" {
                journal.saved = String::from_utf8(frame()?)?;
                if !journal.saved.is_empty() {
                    ensure!(
                        journal.saved.len() == 43
                            && journal
                                .saved
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
                        "invalid snapshot id"
                    );
                    let file = journal.checkpoint(&journal.saved);
                    ensure!(
                        file.metadata()?.len() <= 23 * 1024 * 1024,
                        "oversized checkpoint"
                    );
                    let bytes = fs::read(file)?;
                    ensure!(
                        digest(&bytes) == journal.saved,
                        "snapshot checksum mismatch"
                    );
                    journal.snapshot = Snapshot::parse_from_bytes(&bytes)?;
                }
            }
            for i in 1..=u64::from_le_bytes(count) {
                let index = journal.base() + i;
                let entry = Entry::parse_from_bytes(&frame()?)?;
                ensure!(entry.index == index, "log sequence mismatch");
                journal.entries.push(entry);
            }
            if &header == b"LOCKER66" {
                journal.recover(&mut input)?;
            }
            ensure!(
                journal.hard.commit >= journal.base()
                    && journal.hard.commit - journal.base() <= journal.entries.len() as u64
                    && (&header == b"LOCKER66" || input.read(&mut header)? == 0),
                "inconsistent Raft journal"
            );
        }
        Ok(journal)
    }

    pub fn base(&self) -> u64 {
        self.snapshot.get_metadata().index
    }
    pub fn committed(&self) -> &[Entry] {
        &self.entries[..(self.hard.commit - self.base()) as usize]
    }
    fn checkpoint(&self, id: &str) -> PathBuf {
        self.path
            .with_file_name(format!("snapshot-{id}.locker-raft"))
    }
    // Write and fsync the checkpoint first, then atomically publish its
    // digest with the new log suffix. Never unlink the prior copy early.
    pub fn replace(&mut self, snapshot: Snapshot) -> Result<()> {
        let bytes = snapshot.write_to_bytes()?;
        ensure!(
            bytes.len() <= 23 * 1024 * 1024,
            "snapshot exceeds transport budget"
        );
        let id = digest(&bytes);
        let dir = self.path.parent().unwrap();
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.checkpoint(&id))?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        let old = std::mem::replace(&mut self.saved, id);
        self.snapshot = snapshot;
        self.file = None;
        self.end = 0;
        self.persist()?;
        if !old.is_empty() && old != self.saved {
            let _ = fs::remove_file(self.checkpoint(&old));
        }
        Ok(())
    }
    // The staging journal is already synced at the cut. Only a small
    // catch-up delta and the atomic publication remain on the Raft thread.
    pub fn discard(&self, staged: &Journal) {
        if staged.saved != self.saved {
            let _ = fs::remove_file(staged.checkpoint(&staged.saved));
        }
    }

    pub fn publish(&mut self, mut next: Journal, path: tempfile::TempPath) -> Result<()> {
        let count = next
            .base()
            .checked_sub(self.base())
            .context("invalid checkpoint base")? as usize;
        ensure!(
            count > 0 && count <= self.committed().len(),
            "uncommitted checkpoint"
        );
        next.entries.extend_from_slice(&self.entries[count..]);
        if !next.entries.is_empty() || next.hard != self.hard {
            next.hard = self.hard.clone();
            next.persist()?;
        }
        let dir = self.path.parent().context("state directory")?;

        // Windows cannot replace an open destination. No proposal can
        // interleave between the final suffix sync and the journal rename.
        self.file = None;
        path.persist(&self.path)?;
        depot::sync_dir(dir)?;
        next.path.clone_from(&self.path);
        if !self.saved.is_empty() && self.saved != next.saved {
            let old = self.checkpoint(&self.saved);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(move || {
                    let _ = fs::remove_file(old);
                });
            } else {
                let _ = fs::remove_file(old);
            }
        }
        *self = next;
        Ok(())
    }
    pub fn truncate(&mut self, n: usize) {
        self.entries.truncate(n);
        self.persisted = self.persisted.min(n);
    }
    // A delta is a checksummed hard state plus the replacement suffix.
    // An incomplete final write has never been acknowledged. A complete
    // frame with a damaged checksum is an error, never an empty journal.
    fn recover(&mut self, input: &mut std::io::BufReader<fs::File>) -> Result<()> {
        self.end = input.stream_position()?;
        loop {
            let mut head = [0; 12];
            if let Err(e) = input.read_exact(&mut head) {
                if e.kind() == ErrorKind::UnexpectedEof {
                    break;
                }
                return Err(e.into());
            }
            let len = u32::from_le_bytes(head[..4].try_into().unwrap());
            ensure!(
                len == !u32::from_le_bytes(head[4..8].try_into().unwrap())
                    && (8..=24 * 1024 * 1024).contains(&len),
                "invalid journal length"
            );
            let mut data = vec![0; len as usize];
            if let Err(e) = input.read_exact(&mut data) {
                if e.kind() == ErrorKind::UnexpectedEof {
                    break;
                }
                return Err(e.into());
            }
            ensure!(
                crc32fast::hash(&data) == u32::from_le_bytes(head[8..].try_into().unwrap()),
                "journal checksum mismatch"
            );
            let keep = u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
            ensure!(
                keep <= self.entries.len() && self.base() + keep as u64 >= self.hard.commit,
                "invalid persisted suffix"
            );
            self.entries.truncate(keep);
            let mut bytes = &data[4..];
            let next = |src: &mut &[u8]| -> Result<Vec<u8>> {
                ensure!(src.len() >= 4, "missing journal frame");
                let n = u32::from_le_bytes(src[..4].try_into().unwrap()) as usize;
                ensure!(src.len() >= n + 4, "truncated journal frame");
                let msg = src[4..n + 4].to_vec();
                *src = &src[n + 4..];
                Ok(msg)
            };
            let hard = HardState::parse_from_bytes(&next(&mut bytes)?)?;
            ensure!(
                hard.term >= self.hard.term && hard.commit >= self.hard.commit,
                "backwards hard state"
            );
            self.hard = hard;
            while !bytes.is_empty() {
                let entry = Entry::parse_from_bytes(&next(&mut bytes)?)?;
                ensure!(
                    entry.index == self.base() + self.entries.len() as u64 + 1,
                    "log sequence mismatch"
                );
                self.entries.push(entry);
            }
            ensure!(
                self.hard.commit <= self.base() + self.entries.len() as u64,
                "missing committed entries"
            );
            self.end += 12 + len as u64;
        }
        self.persisted = self.entries.len();
        Ok(())
    }
    pub fn persist(&mut self) -> Result<()> {
        // Read-only replay and inspection must not pin the journal path.
        // Windows cannot replace a checkpoint over an open destination.
        if self.file.is_none() && self.end != 0 {
            let mut file = fs::OpenOptions::new().write(true).open(&self.path)?;
            // Discard an incomplete tail once when reopening for writes.
            file.set_len(self.end)?;
            file.seek(SeekFrom::Start(self.end))?;
            self.file = Some(file);
        }
        if let Some(file) = &mut self.file {
            let mut buf = vec![0; 12];
            buf.extend((self.persisted as u32).to_le_bytes());
            let mut add = |data: Vec<u8>| {
                buf.extend((data.len() as u32).to_le_bytes());
                buf.extend(data);
            };
            add(self.hard.write_to_bytes()?);
            for entry in &self.entries[self.persisted..] {
                add(entry.write_to_bytes()?);
            }
            let n = (buf.len() - 12) as u32;
            ensure!(n <= 24 * 1024 * 1024, "journal delta too large");
            let crc = crc32fast::hash(&buf[12..]);
            buf[..4].copy_from_slice(&n.to_le_bytes());
            buf[4..8].copy_from_slice(&(!n).to_le_bytes());
            buf[8..12].copy_from_slice(&crc.to_le_bytes());
            file.write_all(&buf)?;
            file.sync_data()?;
            self.end += buf.len() as u64;
            self.persisted = self.entries.len();
            return Ok(());
        }
        let dir = self.path.parent().context("state directory")?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(b"LOCKER66")?;
        tmp.write_all(&(self.entries.len() as u64).to_le_bytes())?;
        let mut frame = |bytes: Vec<u8>| -> Result<()> {
            tmp.write_all(&(bytes.len() as u32).to_le_bytes())?;
            tmp.write_all(&bytes)?;
            Ok(())
        };
        frame(self.hard.write_to_bytes()?)?;
        frame(self.saved.as_bytes().to_vec())?;
        for entry in &self.entries {
            frame(entry.write_to_bytes()?)?;
        }
        tmp.as_file().sync_all()?;
        self.end = tmp.stream_position()?;
        self.file = Some(tmp.persist(&self.path)?);
        self.persisted = self.entries.len();
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    }
}

// MemStorage generates metadata-only snapshots. Serve the exact checkpoint
// whose bytes we have durably published, including its original term.
#[derive(Clone, Default)]
pub(super) struct Store {
    pub mem: MemStorage,
    image: Arc<std::sync::RwLock<Snapshot>>,
}
impl Store {
    pub fn install(&self, snap: &Snapshot) -> Result<()> {
        self.mem.wl().apply_snapshot(snap.clone())?;
        *self.image.write().unwrap() = snap.clone();
        Ok(())
    }
}
impl Storage for Store {
    fn initial_state(&self) -> raft::Result<raft::RaftState> {
        self.mem.initial_state()
    }
    fn entries(
        &self,
        l: u64,
        h: u64,
        m: impl Into<Option<u64>>,
        c: raft::GetEntriesContext,
    ) -> raft::Result<Vec<Entry>> {
        self.mem.entries(l, h, m, c)
    }
    fn term(&self, i: u64) -> raft::Result<u64> {
        self.mem.term(i)
    }
    fn first_index(&self) -> raft::Result<u64> {
        self.mem.first_index()
    }
    fn last_index(&self) -> raft::Result<u64> {
        self.mem.last_index()
    }
    fn snapshot(&self, index: u64, _: u64) -> raft::Result<Snapshot> {
        let image = self.image.read().unwrap();
        if image.is_empty() || image.get_metadata().index < index {
            return Err(raft::Error::Store(
                raft::StorageError::SnapshotTemporarilyUnavailable,
            ));
        }
        Ok(image.clone())
    }
}
pub(super) fn encode(s: &state::Data, roster: &membership::Roster, term: u64) -> Result<Snapshot> {
    let mut snap = Snapshot::default();
    let meta = snap.mut_metadata();
    meta.index = s.world.applied;
    meta.term = term;
    let (v, l) = roster.config();
    meta.mut_conf_state().voters = v;
    meta.mut_conf_state().learners = l;
    snap.data = serde_json::to_vec(&(&s.world, &s.disks, roster, &s.snapshots))?.into();
    Ok(snap)
}
pub(super) fn restore(snap: &Snapshot, s: &mut state::Data) -> Result<membership::Roster> {
    type Old = (state::World, disk::Pool, membership::Roster);
    type New = (
        state::World,
        disk::Pool,
        membership::Roster,
        BTreeMap<String, Vec<locker_core::storage::Tree>>,
    );
    let (world, disks, roster, snapshots): New =
        serde_json::from_slice(&snap.data).or_else(|_| {
            serde_json::from_slice::<Old>(&snap.data).map(|(w, d, r)| (w, d, r, BTreeMap::new()))
        })?;
    let meta = snap.get_metadata();
    let conf = meta.get_conf_state();
    let (v, l) = roster.config();
    ensure!(
        world.applied == meta.index
            && world.index <= world.applied
            && meta.term > 0
            && v == conf.voters
            && l == conf.learners,
        "inconsistent checkpoint"
    );
    s.world = world;
    s.disks = disks;
    s.snapshots = snapshots;
    s.last_storage = if s.disks.is_empty() { 0 } else { meta.index };
    s.verified = 0;
    s.late_pages.clear();
    s.last_gap = meta.index;
    s.verified_since = meta.index;
    Ok(roster)
}

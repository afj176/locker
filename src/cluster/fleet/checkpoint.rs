//! Prepare a checkpoint from immutable, committed Raft records on a blocking
//! worker. Only the Raft loop may publish a new generation of the journal.
use super::*;
use journal::{Journal, Store};
use membership::Roster;
use raft::Storage;
use tokio::sync::oneshot;

const BYTE_LIMIT: usize = 1024 * 1024;
const MAX_LAG: usize = 4096;

struct Cut {
    base: raft::eraftpb::Snapshot,
    entries: Vec<raft::eraftpb::Entry>,
    hard: raft::eraftpb::HardState,
    directory: PathBuf,
    roster: Roster,
}

pub(super) struct Prepared {
    base: u64,
    epoch: u64,
    pub journal: Journal,
    staged: tempfile::TempPath,
}

impl Cut {
    fn capture(log: &Journal, roster: &Roster) -> Result<Self> {
        ensure!(log.hard.commit > log.base(), "empty checkpoint cut");
        Ok(Self {
            base: log.snapshot.clone(),
            entries: log.committed().to_vec(),
            hard: log.hard.clone(),
            directory: log
                .path
                .parent()
                .context("missing journal directory")?
                .to_owned(),
            roster: roster.clone(),
        })
    }

    fn prepare(self) -> Result<Prepared> {
        let mut state = state::Data::default();
        if !self.base.is_empty() {
            journal::restore(&self.base, &mut state)?;
        }
        for e in &self.entries {
            quorum::apply(&mut state, e, false)?;
        }
        let last = self.entries.last().context("missing checkpoint entries")?;
        ensure!(
            last.index == self.hard.commit && state.world.applied == last.index,
            "invalid checkpoint cut"
        );
        let image = journal::encode(&state, &self.roster, last.term)?;
        // The snapshot is immutable and content-addressed. Sync it in its
        // final directory now, but stage the journal that refers to it.
        let staged = tempfile::Builder::new()
            .prefix(".checkpoint-")
            .tempfile_in(&self.directory)?
            .into_temp_path();
        let mut log = Journal::empty(staged.to_path_buf());
        log.hard = self.hard;
        log.replace(image)?;
        Ok(Prepared {
            base: self.base.get_metadata().index,
            epoch: self.roster.epoch,
            journal: log,
            staged,
        })
    }
}

impl Prepared {
    fn publish(self, log: &mut Journal, store: &Store, epoch: u64) -> Result<bool> {
        let cut = self.journal.base();
        if self.base != log.base() || self.epoch != epoch || cut > log.hard.commit {
            log.discard(&self.journal);
            return Ok(false);
        }
        ensure!(
            store.term(cut)? == self.journal.snapshot.get_metadata().term,
            "checkpoint term changed"
        );
        log.publish(self.journal, self.staged)?;
        // Installing a snapshot clears MemStorage. Reattach all later entries,
        // including any uncommitted tail, before handing control back to Raft.
        store.install(&log.snapshot)?;
        let mut mem = store.mem.wl();
        mem.append(&log.entries)?;
        mem.set_hardstate(log.hard.clone());
        eprintln!("Compacted journal at {cut}");
        Ok(true)
    }
}

#[derive(Default)]
pub(super) struct Checkpoints {
    worker: Option<oneshot::Receiver<Result<Prepared>>>,
    pub completed: u64,
    base: u64,
    counted: usize,
    bytes: usize,
    membership: bool,
}

impl Checkpoints {
    pub fn backlogged(&self, log: &Journal) -> bool {
        self.pending() && log.entries.len() >= MAX_LAG
    }
    pub fn pending(&self) -> bool {
        self.worker.is_some()
    }

    pub fn poll(
        &mut self,
        log: &mut Journal,
        store: &Store,
        roster: &Roster,
        interval: usize,
    ) -> Result<()> {
        if let Some(mut job) = self.worker.take() {
            match job.try_recv() {
                Ok(prepared) => {
                    if prepared?.publish(log, store, roster.epoch)? {
                        self.completed += 1;
                    }
                }
                Err(oneshot::error::TryRecvError::Empty) => {
                    self.worker = Some(job);
                    return Ok(());
                }
                Err(_) => bail!("checkpoint worker stopped"),
            }
        }
        let entries = log.committed();
        // Committed prefixes cannot be overwritten. Account each entry once
        // instead of walking the entire suffix on every heartbeat and write.
        if self.base != log.base() || self.counted > entries.len() {
            self.base = log.base();
            self.counted = 0;
            self.bytes = 0;
            self.membership = false;
        }
        for e in &entries[self.counted..] {
            self.bytes += e.data.len() + e.context.len();
            self.membership |= e.get_entry_type() == raft::eraftpb::EntryType::EntryConfChange;
        }
        self.counted = entries.len();
        if entries.is_empty()
            || (entries.len() < interval
                && self.bytes < BYTE_LIMIT
                && !(self.base != 0 && self.membership))
        {
            return Ok(());
        }
        let cs = store.initial_state()?.conf_state;
        let (v, l) = roster.config();
        let sorted = |mut ids: Vec<u64>| {
            ids.sort_unstable();
            ids
        };
        if sorted(v) != sorted(cs.voters) || sorted(l) != sorted(cs.learners) {
            return Ok(());
        }
        let cut = Cut::capture(log, roster)?;
        let (tx, rx) = oneshot::channel();
        self.worker = Some(rx);
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(cut.prepare());
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use raft::eraftpb::Entry;

    #[test]
    fn publication_preserves_new_term_and_uncommitted_tail() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("test.raft");
        let roster = Roster {
            epoch: 4,
            genesis: 0,
            serial: 0,
            members: BTreeMap::new(),
        };
        let store = Store::default();
        let mut log = Journal::open(path.clone()).unwrap();
        let entry = |index, term| Entry {
            index,
            term,
            ..Default::default()
        };
        log.entries.push(entry(1, 1));
        log.hard.commit = 1;
        log.hard.term = 1;
        log.persist().unwrap();
        let old = Cut::capture(&log, &roster).unwrap();
        let current = Cut::capture(&log, &roster).unwrap();
        // Writes and an election race the worker. Only index 1 is in its image.
        log.entries.extend([entry(2, 2), entry(3, 2)]);
        log.hard.term = 2;
        log.hard.vote = 7;
        log.hard.commit = 2;
        log.persist().unwrap();
        store.mem.wl().append(&log.entries).unwrap();
        assert!(!old.prepare().unwrap().publish(&mut log, &store, 5).unwrap());
        let staged = current.prepare().unwrap();
        assert_eq!(Journal::open(path.clone()).unwrap().base(), 0);
        assert!(staged.publish(&mut log, &store, 4).unwrap());
        assert_eq!(store.first_index().unwrap(), 2);
        assert_eq!(store.last_index().unwrap(), 3);
        assert_eq!(store.term(1).unwrap(), 1);
        assert_eq!(store.initial_state().unwrap().hard_state, log.hard);
        let recovered = Journal::open(path.clone()).unwrap();
        assert_eq!(recovered.base(), 1);
        assert_eq!(recovered.committed().len(), 1);
        assert_eq!(recovered.hard, log.hard);
        assert_eq!(recovered.entries, log.entries);
        log.truncate(1);
        log.entries.push(entry(3, 3));
        log.hard.term = 3;
        log.hard.commit = 3;
        log.persist().unwrap();
        assert_eq!(Journal::open(path).unwrap().committed()[1].term, 3);
    }
}

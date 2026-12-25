//! Collect only Locker-produced build results and instruction checkpoints.
//! A tag, a live lease or a retained manifest always wins over the budget.
use crate::{
    Digest,
    store::{Store, parse_manifest},
};
use anyhow::{Result, ensure};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const MIB: u64 = 1024 * 1024;
const TTL: Duration = Duration::from_secs(7 * 86400);

#[derive(Clone, Copy)]
pub enum Cleanup {
    Automatic(u32),
    Report,
    Prune { keep_mb: u32, dry_run: bool },
}

#[derive(Default, Debug)]
pub struct Summary {
    pub deferred: bool,
    pub steps: usize,
    pub images: usize,
    pub protected: usize,
    pub bytes: u64,
    pub removed: usize,
    pub reclaimed: u64,
}
impl Summary {
    pub fn print(&self, mode: Cleanup) {
        println!(
            "Build cache   {} checkpoints   {} untagged images   {:.2} MiB estimated",
            self.steps,
            self.images,
            self.bytes as f64 / MIB as f64
        );
        println!(
            "Protected     {} tagged, active or unmanaged images",
            self.protected
        );
        if let Cleanup::Prune { dry_run, .. } = mode {
            println!(
                "{} {} entries ({:.2} MiB estimated)",
                if dry_run { "Would remove" } else { "Removed" },
                self.removed,
                self.reclaimed as f64 / MIB as f64
            );
        }
    }
}

struct Candidate {
    path: PathBuf,
    bytes: u64,
    used: SystemTime,
    // Image tree locked exclusively until the sweep completes.
    image: Option<(String, File)>,
}

fn hex(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Only call for validated, unleased cache directories under the writer lock.
/// An image can contain 0555 directories. Grant owner access to directories
/// on retry, without following links or changing shared file inodes.
pub(crate) fn discard(path: &Path) -> io::Result<()> {
    fn allow(dir: &Path) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        if !dir.symlink_metadata()?.is_dir() {
            return Ok(());
        }
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        for item in fs::read_dir(dir)? {
            let child = item?;
            if child.file_type()?.is_dir() {
                allow(&child.path())?;
            }
        }
        Ok(())
    }
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            allow(path)?;
            fs::remove_dir_all(path)
        }
        result => result,
    }
}

impl Store {
    /// Remove only the tag the user saw. Digest-addressed layers may be
    /// shared with other tags, builds or readers and stay in the store.
    pub fn untag(&self, reference: &crate::reference::Reference, expected: &Digest) -> Result<()> {
        let build = self.gate("build.lock")?;
        let pull = self.gate("pull.lock")?;
        let inventory = self.gate("inventory.lock")?;
        for lock in [&build, &pull, &inventory] {
            lock.try_lock()
                .map_err(|_| anyhow::anyhow!("image store is busy, try again"))?;
        }
        let name = reference.name();
        let path = self.0.join("refs").join(Digest::of(name.as_bytes()).hex());
        ensure!(path.symlink_metadata()?.is_file(), "invalid reference file");
        let row: crate::store::Record = serde_json::from_slice(&crate::read_limited(
            File::open(&path)?,
            crate::MAX_METADATA,
        )?)?;
        ensure!(
            row.name == name && row.manifest == *expected,
            "image changed, refresh first"
        );
        let tree = File::open(expected.snapshot(&self.0).join("tree"))?;
        tree.try_lock()
            .map_err(|_| anyhow::anyhow!("image in use by a running workload"))?;
        fs::remove_file(path)?;
        Ok(())
    }

    pub fn in_use(&self, id: &Digest) -> Result<bool> {
        let file = File::open(id.snapshot(&self.0).join("tree"))?;
        match file.try_lock() {
            Ok(()) => Ok(false),
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }

    fn gate(&self, name: &str) -> Result<File> {
        Ok(File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.0.join(name))?)
    }

    pub(crate) fn reading(&self) -> Result<File> {
        let lock = self.gate("inventory.lock")?;
        lock.lock_shared()?;
        Ok(lock)
    }

    pub fn lease(&self, id: &Digest) -> Result<File> {
        let _guard = self.reading()?;
        let lease = File::open(id.snapshot(&self.0).join("tree"))?;
        lease.lock_shared()?;
        Ok(lease)
    }

    pub fn collect(&self, mode: Cleanup) -> Result<Summary> {
        // The builder can invoke a pull. Always take its lock first. Do not
        // delay a finished build when another writer already won the race.
        let build = self.gate("build.lock")?;
        let pull = self.gate("pull.lock")?;
        let inventory = self.gate("inventory.lock")?;
        for gate in [&build, &pull, &inventory] {
            if matches!(mode, Cleanup::Automatic(_)) {
                match gate.try_lock() {
                    Err(TryLockError::WouldBlock) => {
                        return Ok(Summary {
                            deferred: true,
                            ..Default::default()
                        });
                    }
                    Err(TryLockError::Error(e)) => return Err(e.into()),
                    Ok(()) => {}
                }
            } else {
                gate.lock()?;
            }
        }
        let mut stats = Summary::default();
        let mut candidates = Vec::new();
        let steps = self.0.join("steps");
        if steps.try_exists()? {
            ensure!(steps.symlink_metadata()?.is_dir(), "invalid step cache");
            for item in fs::read_dir(&steps)? {
                let item = item?;
                let name = item.file_name().to_string_lossy().into_owned();
                if !item.file_type()?.is_dir() {
                    continue;
                }
                // Pending directories can only remain after an interrupted
                // build. A live checkpoint writer holds build.lock.
                let pending = name
                    .strip_prefix("pending-")
                    .is_some_and(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_alphanumeric()));
                if !hex(&name) && !pending {
                    continue;
                }
                let marker = item.path().join("size");
                let bytes = fs::read_to_string(&marker)
                    .ok()
                    .and_then(|s| s.parse::<u64>().ok());
                let used = if pending || bytes.is_none() {
                    SystemTime::UNIX_EPOCH
                } else {
                    marker.metadata()?.modified()?
                };
                let bytes = bytes.unwrap_or_default();
                candidates.push(Candidate {
                    path: item.path(),
                    used,
                    bytes,
                    image: None,
                });
                stats.steps += 1;
            }
        }

        let mut protected = HashSet::new();
        for row in self.list()? {
            protected.insert(row.source.hex().to_owned());
            protected.insert(row.manifest.hex().to_owned());
        }
        let mut manifests = HashMap::new();
        let mut keys = HashMap::new();
        for item in fs::read_dir(self.0.join("snapshots"))? {
            let item = item?;
            let name = item.file_name().to_string_lossy().into_owned();
            if !hex(&name) {
                continue;
            }
            ensure!(item.file_type()?.is_dir(), "invalid snapshot");
            let id = Digest::try_from(format!("sha256:{name}")).map_err(anyhow::Error::msg)?;
            let manifest = parse_manifest(&id.metadata(&self.0)?)?;
            let size = manifest.layers.iter().map(|d| d.size).sum::<u64>();
            manifests.insert(name.clone(), manifest);
            let marker = item.path().join("build-cache");
            // Older supervisors don't hold leases. Their images and all
            // registry snapshots lack this ownership marker and stay intact.
            if protected.contains(&name) || !marker.is_file() {
                continue;
            }
            let key = fs::read_to_string(&marker)?;
            ensure!(hex(&key), "malformed build marker");
            let lease = File::open(item.path().join("tree"))?;
            match lease.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => continue,
                Err(TryLockError::Error(e)) => return Err(e.into()),
            }
            let used = marker.metadata()?.modified()?;
            keys.insert(name.clone(), self.0.join(format!("build-{key}")));
            candidates.push(Candidate {
                path: item.path(),
                used,
                bytes: size.saturating_mul(2),
                image: Some((name, lease)),
            });
            stats.images += 1;
        }
        stats.protected = manifests.len() - stats.images;
        stats.bytes = candidates.iter().map(|item| item.bytes).sum();
        let (limit, preview, expire) = match mode {
            Cleanup::Report => return Ok(stats),
            Cleanup::Automatic(mb) => (mb, false, true),
            Cleanup::Prune { keep_mb, dry_run } => (keep_mb, dry_run, false),
        };
        let budget = u64::from(limit) * MIB;
        candidates.sort_by_key(|item| item.used);
        let mut victims = HashSet::new();
        let mut remove = vec![];
        for item in &candidates {
            let stale = expire && item.used.elapsed().unwrap_or_default() >= TTL;
            if !stale && budget > 0 && stats.bytes - stats.reclaimed <= budget {
                break;
            }
            if let Some((name, _)) = &item.image {
                victims.insert(name.clone());
            }
            stats.reclaimed += item.bytes;
            stats.removed += 1;
            remove.push(item);
        }
        if preview || remove.is_empty() {
            return Ok(stats);
        }
        // Mark every referenced blob before removing any data. A newer
        // --no-cache build can reuse an older image's layer or config.
        let mut unused = HashSet::new();
        for (name, manifest) in &manifests {
            let set = if victims.contains(name) {
                &mut unused
            } else {
                &mut protected
            };
            set.insert(name.clone());
            set.insert(manifest.config.digest.hex().to_owned());
            set.extend(manifest.layers.iter().map(|d| d.digest.hex().to_owned()));
        }
        for item in remove {
            if let Some((name, _)) = &item.image {
                let index = &keys[name];
                if index.try_exists()? {
                    let target: Digest = serde_json::from_slice(&fs::read(index)?)?;
                    if target.hex() == name {
                        fs::remove_file(index)?;
                    }
                }
            }
            discard(&item.path)?;
        }
        for id in unused.difference(&protected) {
            match fs::remove_file(self.0.join("blobs").join(id)) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reference::Reference;

    #[test]
    fn untag_requires_idle_matching_manifest() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path().into())?;
        let tag = Reference::parse("desk:sample")?;
        let id = build(&store, &Digest::of(b"desk"), Some(&tag), "test")?;
        let lease = store.lease(&id)?;
        assert!(store.in_use(&id)?);
        assert!(store.untag(&tag, &id).is_err());
        drop(lease);
        assert!(store.untag(&tag, &Digest::of(b"other")).is_err());
        assert_eq!(store.list()?.len(), 1);
        store.untag(&tag, &id)?;
        assert!(store.list()?.is_empty());
        Ok(())
    }

    fn build(store: &Store, key: &Digest, tag: Option<&Reference>, data: &str) -> Result<Digest> {
        let dir = tempfile::tempdir_in(&store.0)?;
        let root = dir.path().join("rootfs");
        fs::create_dir(&root)?;
        fs::write(root.join("app"), data)?;
        store.publish_build(tag, key, dir.path(), serde_json::json!({"Cmd":["app"]}))
    }

    #[test]
    fn protect_tags_in_use_and_moved_keys() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store::open(tmp.path().join("v1"))?;
        let volume = tmp.path().join("volume");
        fs::write(&volume, "keep")?;
        let tag = Reference::parse("locker-local/lease:dev")?;
        let key = Digest::of(b"same-input");
        let old = build(&store, &key, Some(&tag), "first")?;
        let lease = store.lease(&old)?;
        let current = build(&store, &key, Some(&tag), "second")?;
        assert_eq!(store.collect(Cleanup::Automatic(0))?.removed, 0);
        assert!(old.snapshot(&store.0).exists());
        drop(lease);
        let preview = store.collect(Cleanup::Prune {
            keep_mb: 0,
            dry_run: true,
        })?;
        assert_eq!(preview.removed, 1);
        assert!(old.snapshot(&store.0).exists());
        let stats = store.collect(Cleanup::Automatic(0))?;
        assert_eq!(stats.removed, 1);
        assert!(!old.snapshot(&store.0).exists());
        assert!(!old.blob(&store.0).exists());
        assert_eq!(
            store.build_hit(Some(&tag), &key, false)?,
            Some(current.clone())
        );
        assert_eq!(store.cached(&tag, true)?.unwrap().manifest, current);
        assert_eq!(fs::read_to_string(volume)?, "keep");
        Ok(())
    }

    #[test]
    fn incremental_lru_ttl_and_writer_exclusion() -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let tmp = tempfile::tempdir()?;
        let store = Store::open(tmp.path().join("v1"))?;
        let root = tmp.path().join("root");
        fs::create_dir(&root)?;
        fs::write(root.join("untouched"), vec![7u8; 700_000])?;
        let first = Digest::of(b"first");
        let second = Digest::of(b"second");
        let a = store.checkpoint(&first, &root, None, None)?;
        fs::write(root.join("delta"), "changed")?;
        let b = store.checkpoint(&second, &root, Some(&a), None)?;
        let inode = |root: &std::path::Path| root.join("untouched").metadata().unwrap().ino();
        assert_eq!(inode(&a), inode(&b));
        assert_ne!(inode(&root), inode(&b));
        let publication = store.0.join("published");
        let (shared, copied) = store.stage_sealed(&b, &publication)?;
        assert_eq!((shared, copied), (700_007, 0));
        assert_eq!(inode(&publication), inode(&b));
        assert_ne!(publication.metadata()?.ino(), b.metadata()?.ino());
        fs::write(root.join("untouched"), "different")?;
        assert_eq!(fs::read(b.join("untouched"))?.len(), 700_000);
        File::open(store.step_path(&first).join("size"))?
            .set_modified(SystemTime::now() - Duration::from_secs(60))?;
        let writer = store.gate("build.lock")?;
        writer.lock()?;
        assert_eq!(store.collect(Cleanup::Automatic(0))?.removed, 0);
        drop(writer);
        assert_eq!(store.collect(Cleanup::Automatic(1))?.removed, 1);
        assert!(!a.exists());
        assert!(store.restore_step(&second)?.is_some());
        File::open(store.step_path(&second).join("size"))?
            .set_modified(SystemTime::now() - TTL - Duration::from_secs(60))?;
        assert_eq!(store.collect(Cleanup::Automatic(2048))?.removed, 1);
        assert!(!b.exists());
        Ok(())
    }

    #[test]
    fn prune_protected_directories_without_following_links() -> Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let tmp = tempfile::tempdir()?;
        let store = Store::open(tmp.path().join("v1"))?;
        let root = tmp.path().join("root");
        fs::create_dir(&root)?;
        fs::write(root.join("file"), "data")?;
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside)?;
        fs::write(outside.join("keep"), "keep")?;
        symlink(&outside, root.join("link"))?;
        let dir = store.checkpoint(&Digest::of(b"protected"), &root, None, None)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555))?;
        let pending = store.0.join("steps/pending-a12345");
        fs::create_dir(&pending)?;
        assert_eq!(store.collect(Cleanup::Automatic(2048))?.removed, 1);
        assert!(!pending.exists());
        assert_eq!(store.collect(Cleanup::Automatic(0))?.removed, 1);
        assert!(!dir.exists());
        assert_eq!(fs::read_to_string(outside.join("keep"))?, "keep");
        Ok(())
    }

    #[test]
    fn altered_steps_are_not_reused() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store::open(tmp.path().join("v1"))?;
        let root = tmp.path().join("root");
        fs::create_dir(&root)?;
        fs::write(root.join("app"), "expected")?;
        let key = Digest::of(b"input");
        let path = store.checkpoint(&key, &root, None, None)?;
        fs::write(path.join("app"), "changed")?;
        assert!(store.restore_step(&key)?.is_none());
        Ok(())
    }
}

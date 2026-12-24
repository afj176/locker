//! Filesystem checkpoints for instruction prefixes. Only immutable trees
//! share inodes. Mutable stage views have a private copy-on-write layer.
use crate::{
    Digest,
    store::{Store, tree_hash},
};
use anyhow::{Result, ensure};
use std::{
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Default)]
struct Buffers {
    sealed: bool,
    linked: u64,
    copied: u64,
    left: Vec<u8>,
    right: Vec<u8>,
}
fn equal(a: &Path, b: &Path, buffers: &mut Buffers) -> io::Result<bool> {
    let mut a = File::open(a)?;
    let mut b = File::open(b)?;
    let Buffers { left, right, .. } = buffers;
    loop {
        let n = a.read(left)?;
        if n == 0 {
            return Ok(true);
        }
        b.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
    }
}

fn freeze(src: &Path, dest: &Path, prev: Option<&Path>, buffers: &mut Buffers) -> Result<u64> {
    let info = src.symlink_metadata()?;
    let prior = prev.and_then(|p| p.symlink_metadata().ok().map(|m| (p, m)));
    let mut bytes = info.len();
    if info.is_dir() {
        fs::create_dir(dest)?;
        // Do not look up children below a replaced parent symlink.
        let dir = prior.filter(|(_, m)| m.is_dir()).map(|(p, _)| p);
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let name = entry.file_name();
            let old = dir.map(|d| d.join(&name));
            bytes += freeze(&entry.path(), &dest.join(&name), old.as_deref(), buffers)?;
        }
        File::open(dest)?.set_modified(info.modified()?)?;
        fs::set_permissions(dest, info.permissions())?;
    } else if info.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(src)?, dest)?;
    } else {
        ensure!(info.is_file(), "special file in build checkpoint");
        if buffers.sealed && fs::hard_link(src, dest).is_ok() {
            buffers.linked += info.len();
            return Ok(bytes);
        }
        if let Some((old, meta)) = prior
            && meta.is_file()
            && meta.len() == info.len()
            && meta.mode() == info.mode()
            && meta.modified()? == info.modified()?
            && equal(src, old, buffers)?
            && fs::hard_link(old, dest).is_ok()
        {
            buffers.linked += info.len();
            return Ok(bytes);
        }
        buffers.copied += fs::copy(src, dest)?;
        File::open(dest)?.set_modified(info.modified()?)?;
    }
    Ok(bytes)
}

impl Store {
    /// Materialize a sealed tree for publication after the last writable
    /// step. No build command may execute against this directory afterwards.
    pub fn stage_sealed(&self, src: &Path, dest: &Path) -> Result<(u64, u64)> {
        ensure!(
            src.starts_with(&self.0)
                && dest.starts_with(&self.0)
                && src.symlink_metadata()?.is_dir(),
            "invalid publication paths"
        );
        let mut stats = Buffers {
            sealed: true,
            ..Default::default()
        };
        freeze(src, dest, None, &mut stats)?;
        Ok((stats.linked, stats.copied))
    }

    pub fn step_path(&self, key: &Digest) -> PathBuf {
        self.0.join("steps").join(key.hex())
    }

    pub fn checkpoint(
        &self,
        key: &Digest,
        root: &Path,
        prev: Option<&Path>,
        generation: Option<&str>,
    ) -> Result<PathBuf> {
        let base = self.0.join("steps");
        fs::create_dir_all(&base)?;
        let dir = tempfile::Builder::new()
            .prefix("pending-")
            .tempdir_in(&base)?;
        let data = dir.path().join("rootfs");
        let mut buffers = Buffers {
            left: vec![0; 65536],
            right: vec![0; 65536],
            ..Default::default()
        };
        let bytes = freeze(root, &data, prev, &mut buffers)?;
        eprintln!(
            "  snapshot  shared {} bytes, copied {} bytes",
            buffers.linked, buffers.copied
        );
        fs::write(dir.path().join("tree"), tree_hash(&data)?)?;
        fs::write(dir.path().join("size"), bytes.to_string())?;
        if let Some(id) = generation {
            fs::write(dir.path().join("generation"), id)?;
        }
        let dest = self.step_path(key);
        // Publication and cleanup are serialized by build.lock. An interrupted
        // refresh leaves a cache miss, never a partially published tree.
        if dest.exists() {
            crate::gc::discard(&dest)?;
        }
        fs::rename(dir.path(), &dest)?;
        Ok(dest.join("rootfs"))
    }

    pub fn restore_step(&self, key: &Digest) -> Result<Option<PathBuf>> {
        let dir = self.step_path(key);
        if !dir.try_exists()? {
            return Ok(None);
        }
        let root = dir.join("rootfs");
        if !dir.symlink_metadata()?.is_dir()
            || !root.symlink_metadata().is_ok_and(|m| m.is_dir())
            || !dir.join("size").is_file()
            || fs::read_to_string(dir.join("tree")).unwrap_or_default() != tree_hash(&root)?
        {
            eprintln!("  ignoring damaged instruction checkpoint {key}");
            return Ok(None);
        }
        File::open(dir.join("size"))?.set_modified(SystemTime::now())?;
        Ok(Some(root))
    }
}

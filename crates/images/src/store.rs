//! Validated content-addressed blobs, complete filesystem snapshots and atomic tag pointers.
use crate::{
    ARCH, Descriptor, Digest, MAX_BLOB, MAX_METADATA, Manifest, check_stream, layer, load_config,
    read_limited, reference::Reference, registry::Registry,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    fs::{self, File},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Deserialize, Serialize)]
pub struct Record {
    pub name: String,
    pub source: Digest,
    pub manifest: Digest,
}

#[derive(Deserialize)]
struct Header {
    #[serde(rename = "schemaVersion")]
    version: u32,
    #[serde(rename = "mediaType")]
    media_type: Option<String>,
    manifests: Option<Vec<Descriptor>>,
}

fn select(bytes: &[u8]) -> Result<Option<Descriptor>> {
    let h: Header = serde_json::from_slice(bytes)?;
    ensure!(h.version == 2, "only schema 2 images are supported");
    if let Some(list) = h.manifests {
        ensure!(
            matches!(
                h.media_type.as_deref(),
                None | Some(
                    "application/vnd.oci.image.index.v1+json"
                        | "application/vnd.docker.distribution.manifest.list.v2+json"
                )
            ),
            "unsupported image index"
        );
        let selected = list
            .into_iter()
            .find(|d| {
                d.platform
                    .as_ref()
                    .is_some_and(|p| p.os == "linux" && p.architecture == ARCH)
            })
            .with_context(|| format!("no linux/{ARCH} image in index"))?;
        ensure!(selected.size <= MAX_METADATA, "manifest is too large");
        Ok(Some(selected))
    } else {
        ensure!(
            matches!(
                h.media_type.as_deref(),
                None | Some(
                    "application/vnd.oci.image.manifest.v1+json"
                        | "application/vnd.docker.distribution.manifest.v2+json"
                )
            ),
            "unsupported manifest type"
        );
        Ok(None)
    }
}

pub fn parse_manifest(bytes: &[u8]) -> Result<Manifest> {
    ensure!(
        select(bytes)?.is_none(),
        "nested image indexes are unsupported"
    );
    let manifest: Manifest = serde_json::from_slice(bytes)?;
    ensure!(
        matches!(
            manifest.config.media_type.as_str(),
            "application/vnd.oci.image.config.v1+json"
                | "application/vnd.docker.container.image.v1+json"
        ),
        "unsupported image configuration"
    );
    ensure!(
        manifest.config.size <= MAX_METADATA,
        "image config too large"
    );
    ensure!(
        manifest.layers.len() <= 128
            && manifest.layers.iter().all(|d| d.size <= MAX_BLOB)
            && manifest.layers.iter().map(|d| d.size).sum::<u64>() <= layer::MAX_EXPANDED,
        "image exceeds Locker's layer limits"
    );
    Ok(manifest)
}

pub struct Store(pub(crate) PathBuf);

impl Store {
    /// Inspect an existing cache without initializing directories or locks.
    pub fn inspect(root: PathBuf) -> Self {
        Self(root)
    }

    pub fn open(root: PathBuf) -> Result<Self> {
        for dir in ["refs", "blobs", "snapshots"] {
            fs::DirBuilder::new()
                .mode(0o700)
                .recursive(true)
                .create(root.join(dir))?;
        }
        Ok(Self(root))
    }
    fn reference(&self, name: &str) -> PathBuf {
        self.0.join("refs").join(Digest::of(name.as_bytes()).hex())
    }
    fn publish(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        let mut tmp = NamedTempFile::new_in(&self.0)?;
        tmp.write_all(bytes)?;
        tmp.persist(path)?;
        Ok(())
    }
    pub fn list(&self) -> Result<Vec<Record>> {
        let mut rows = vec![];
        for file in fs::read_dir(self.0.join("refs"))? {
            let row: Record =
                serde_json::from_slice(&read_limited(File::open(file?.path())?, MAX_METADATA)?)?;
            rows.push(row);
        }
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(rows)
    }

    fn fetch(&self, hub: &Registry, d: &Descriptor) -> Result<()> {
        let path = d.digest.blob(&self.0);
        if path.is_file() && self.check_blob(d).is_ok() {
            eprintln!("  cached    {}", &d.digest.hex()[..12]);
            return Ok(());
        }
        let mut tmp = NamedTempFile::new_in(&self.0)?;
        eprintln!("  fetching  {}  {} bytes", &d.digest.hex()[..12], d.size);
        let size = check_stream(hub.blob(&d.digest, d.size)?, &mut tmp, d.size, &d.digest)?;
        ensure!(size == d.size, "blob size mismatch for {}", d.digest);
        tmp.persist(path)?;
        Ok(())
    }

    fn check_blob(&self, d: &Descriptor) -> Result<()> {
        let input =
            File::open(d.digest.blob(&self.0)).with_context(|| format!("opening {}", d.digest))?;
        let size = check_stream(input, io::sink(), d.size, &d.digest)?;
        ensure!(size == d.size, "size mismatch for {}", d.digest);
        Ok(())
    }

    pub fn pull(&self, image: &Reference) -> Result<Record> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.0.join("pull.lock"))?;
        lock.lock()?;
        eprintln!("  resolving {}  linux/{ARCH}", image.name());
        let hub = Registry::login(image)?;
        let (source, initial) = hub.manifest(&image.selector)?;
        if let Some(pin) = &image.pin {
            ensure!(pin == &source, "pinned digest mismatch");
        }
        self.publish(&source.blob(&self.0), &initial)?;
        let (manifest, bytes) = if let Some(selected) = select(&initial)? {
            let (key, bytes) = hub.manifest(&selected.digest.to_string())?;
            ensure!(
                key == selected.digest && bytes.len() as u64 == selected.size,
                "selected manifest mismatch"
            );
            self.publish(&key.blob(&self.0), &bytes)?;
            (key, bytes)
        } else {
            (source.clone(), initial)
        };
        let parsed = parse_manifest(&bytes)?;
        self.fetch(&hub, &parsed.config)?;
        let config = load_config(&self.0, &parsed)?;

        // Limit concurrent transfers. Always apply changesets in manifest order.
        for batch in parsed.layers.chunks(4) {
            std::thread::scope(|scope| -> Result<()> {
                let jobs: Vec<_> = batch
                    .iter()
                    .map(|d| scope.spawn(|| self.fetch(&hub, d)))
                    .collect();
                for job in jobs {
                    job.join()
                        .map_err(|_| anyhow::anyhow!("layer transfer failed"))??;
                }
                Ok(())
            })?;
        }
        let target = manifest.snapshot(&self.0);
        if target.exists() {
            check_snapshot(&target)?;
        } else {
            let stage = tempfile::tempdir_in(&self.0)?;
            let root = stage.path().join("rootfs");
            fs::create_dir(&root)?;
            let mut remaining = layer::MAX_EXPANDED;
            for (d, diff) in parsed.layers.iter().zip(&config.rootfs.diff_ids) {
                eprintln!("  unpacking {}", &d.digest.hex()[..12]);
                layer::apply(&root, &d.digest.blob(&self.0), d, diff, &mut remaining)
                    .with_context(|| format!("applying {}", d.digest))?;
            }
            layer::prepare_mounts(&root)?;
            fs::write(stage.path().join("tree"), tree_hash(&root)?)?;
            fs::rename(stage.path(), &target)?;
        }
        let row = Record {
            name: image.name(),
            source,
            manifest,
        };
        self.publish(&self.reference(&row.name), &serde_json::to_vec(&row)?)?;
        Ok(row)
    }

    pub fn cached(&self, image: &Reference, full: bool) -> Result<Option<Record>> {
        let _guard = self.reading()?;
        self.read_record(image, full)
    }

    pub fn peek_image(&self, image: &Reference) -> Result<Option<Record>> {
        let _guard = match File::open(self.0.join("inventory.lock")) {
            Ok(lock) => {
                lock.lock_shared()?;
                Some(lock)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => return Err(err.into()),
        };
        self.read_record(image, false)
    }

    fn read_record(&self, image: &Reference, full: bool) -> Result<Option<Record>> {
        let path = self.reference(&image.name());
        let row: Record = if path.try_exists()? {
            serde_json::from_slice(&read_limited(File::open(path)?, MAX_METADATA)?)?
        } else if let Some(pin) = &image.pin {
            // A tag pull also makes its index and platform digest runnable offline.
            if !pin.blob(&self.0).is_file() {
                return Ok(None);
            }
            let manifest = select(&pin.metadata(&self.0)?)?
                .map(|d| d.digest)
                .unwrap_or_else(|| pin.clone());
            if !manifest.snapshot(&self.0).is_dir() {
                return Ok(None);
            }
            Record {
                name: image.name(),
                source: pin.clone(),
                manifest,
            }
        } else {
            return Ok(None);
        };
        ensure!(
            row.name == image.name() && image.pin.as_ref().is_none_or(|pin| pin == &row.source),
            "wrong cached reference"
        );
        let first = row.source.metadata(&self.0)?;
        let bytes = match select(&first)? {
            Some(d) => {
                ensure!(d.digest == row.manifest, "cached platform digest mismatch");
                let bytes = d.digest.metadata(&self.0)?;
                ensure!(
                    bytes.len() as u64 == d.size,
                    "cached manifest size mismatch"
                );
                bytes
            }
            None => {
                ensure!(row.source == row.manifest, "cached manifest mismatch");
                first
            }
        };
        let parsed = parse_manifest(&bytes)?;
        let _config = load_config(&self.0, &parsed)?;
        let snapshot = row.manifest.snapshot(&self.0);
        ensure!(
            snapshot.join("tree").is_file() && snapshot.join("rootfs").is_dir(),
            "incomplete snapshot for {}",
            row.name
        );
        if full {
            for d in &parsed.layers {
                self.check_blob(d)?;
            }
            check_snapshot(&snapshot)?;
        }
        Ok(Some(row))
    }
}

fn check_snapshot(path: &Path) -> Result<()> {
    let seal = read_limited(File::open(path.join("tree"))?, 64)?;
    ensure!(
        tree_hash(&path.join("rootfs"))?.as_bytes() == seal,
        "extracted filesystem failed verification"
    );
    Ok(())
}

// Hash paths, types, permissions, contents and link targets without following symlinks.
pub(crate) fn tree_hash(root: &Path) -> Result<String> {
    fn visit(path: &Path, hash: &mut Sha256) -> Result<()> {
        let metadata = fs::symlink_metadata(path)?;
        let name = path.file_name().unwrap().as_encoded_bytes();
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name);
        hash.update(metadata.permissions().mode().to_le_bytes());
        if metadata.is_symlink() {
            let link = fs::read_link(path)?;
            hash.update((link.as_os_str().len() as u64).to_le_bytes());
            hash.update(link.as_os_str().as_encoded_bytes());
        } else if metadata.is_dir() {
            let mut entries = fs::read_dir(path)?.collect::<io::Result<Vec<_>>>()?;
            entries.sort_by_key(|e| e.file_name());
            hash.update((entries.len() as u64).to_le_bytes());
            for entry in entries {
                visit(&entry.path(), hash)?;
            }
        } else if metadata.is_file() {
            hash.update(metadata.len().to_le_bytes());
            io::copy(&mut File::open(path)?, hash)?;
        } else {
            bail!("unexpected special file in snapshot")
        }
        Ok(())
    }
    let mut hash = Sha256::new();
    visit(root, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

impl Store {
    fn build_key(&self, key: &Digest) -> PathBuf {
        self.0.join(format!("build-{}", key.hex()))
    }
    fn tag_local(&self, tag: &Reference, digest: &Digest) -> Result<()> {
        let row = Record {
            name: tag.name(),
            source: digest.clone(),
            manifest: digest.clone(),
        };
        let path = self.reference(&row.name);
        let bytes = serde_json::to_vec(&row)?;
        if fs::read(&path).is_ok_and(|old| old == bytes) {
            return Ok(());
        }
        self.publish(&path, &bytes)
    }

    pub fn peek_build(&self, tag: Option<&Reference>, key: &Digest) -> Result<Option<Digest>> {
        self.lookup_build(tag, key, false, false)
    }

    pub fn build_hit(
        &self,
        tag: Option<&Reference>,
        key: &Digest,
        refresh: bool,
    ) -> Result<Option<Digest>> {
        self.lookup_build(tag, key, refresh, true)
    }

    fn lookup_build(
        &self,
        tag: Option<&Reference>,
        key: &Digest,
        refresh: bool,
        publish: bool,
    ) -> Result<Option<Digest>> {
        if let Some(tag) = tag {
            ensure!(tag.pin.is_none(), "build needs a tag, not a digest");
            if let Some(old) = self.peek_image(tag)? {
                let meta: serde_json::Value =
                    serde_json::from_slice(&old.manifest.metadata(&self.0)?)?;
                ensure!(
                    meta["annotations"]["org.locker.build"].is_string(),
                    "refusing to replace a registry image. Choose a separate local tag"
                );
            }
        }
        let path = self.build_key(key);
        if refresh || !path.is_file() {
            return Ok(None);
        }
        let digest: Digest = serde_json::from_slice(&fs::read(path)?)?;
        let manifest = parse_manifest(&digest.metadata(&self.0)?)?;
        load_config(&self.0, &manifest)?;
        ensure!(
            digest.snapshot(&self.0).join("tree").is_file(),
            "missing build snapshot"
        );
        if !publish {
            return Ok(Some(digest));
        }
        let marker = digest.snapshot(&self.0).join("build-cache");
        if marker.is_file() {
            File::open(marker)?.set_modified(std::time::SystemTime::now())?;
        }
        if let Some(tag) = tag {
            self.tag_local(tag, &digest)?;
        }
        Ok(Some(digest))
    }

    /// Publish a complete single-layer OCI image only after all build steps
    /// succeed. The temporary filesystem is moved into the normal image cache.
    pub fn publish_build(
        &self,
        tag: Option<&Reference>,
        key: &Digest,
        stage: &Path,
        settings: serde_json::Value,
    ) -> Result<Digest> {
        use serde_json::json;
        use std::io::{Seek, SeekFrom};
        let root = stage.join("rootfs");
        layer::prepare_mounts(&root)?;
        let tree = tree_hash(&root)?;
        let mut layer_file = NamedTempFile::new_in(&self.0)?;
        {
            let mut archive = tar::Builder::new(&mut layer_file);
            archive.follow_symlinks(false);
            archive.append_dir_all(".", &root)?;
            archive.finish()?;
        }
        let size = layer_file.as_file().metadata()?.len();
        ensure!(size <= MAX_BLOB, "local image layer exceeds 1 GiB");
        layer_file.seek(SeekFrom::Start(0))?;
        let mut hasher = Sha256::new();
        io::copy(&mut layer_file, &mut hasher)?;
        let layer = Digest::try_from(format!("sha256:{:x}", hasher.finalize()))
            .map_err(anyhow::Error::msg)?;
        layer_file.persist(layer.blob(&self.0))?;
        let config =
            serde_json::to_vec(&json!({"architecture":ARCH,"os":"linux","config":settings,
            "rootfs":{"type":"layers","diff_ids":[layer]}}))?;
        let config_id = Digest::of(&config);
        self.publish(&config_id.blob(&self.0), &config)?;
        let bytes = serde_json::to_vec(&json!({
            "schemaVersion":2, "mediaType":"application/vnd.oci.image.manifest.v1+json",
            "annotations":{"org.locker.build":key},
            "config":{"mediaType":"application/vnd.oci.image.config.v1+json","size":config.len(),"digest":config_id},
            "layers":[{"mediaType":"application/vnd.oci.image.layer.v1.tar","size":size,"digest":layer}]
        }))?;
        load_config(&self.0, &parse_manifest(&bytes)?)?;
        let manifest = Digest::of(&bytes);
        self.publish(&manifest.blob(&self.0), &bytes)?;
        let dest = manifest.snapshot(&self.0);
        if dest.exists() {
            check_snapshot(&dest)?;
        } else {
            fs::write(stage.join("tree"), tree)?;
            fs::write(stage.join("build-cache"), key.hex())?;
            fs::rename(stage, dest)?;
        }
        self.publish(&self.build_key(key), &serde_json::to_vec(&manifest)?)?;
        if let Some(tag) = tag {
            self.tag_local(tag, &manifest)?;
        }
        Ok(manifest)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selects_only_native_linux_and_rejects_other_platforms() {
        let entry = |arch: &str| {
            json!({
                "platform":{"architecture":arch,"os":"linux"},
                "mediaType":"application/vnd.oci.image.manifest.v1+json",
                "digest":Digest::of(arch.as_bytes()),"size":40
            })
        };
        let index = json!({"schemaVersion":2,"manifests":[entry("arm64"),entry("amd64")]});
        assert_eq!(
            select(&serde_json::to_vec(&index).unwrap())
                .unwrap()
                .unwrap()
                .digest,
            Digest::of(ARCH.as_bytes())
        );
        let other = json!({"schemaVersion":2,"manifests":[entry("mips")]});
        assert!(select(&serde_json::to_vec(&other).unwrap()).is_err());
    }

    #[test]
    fn detects_corrupt_compressed_blobs_and_changed_snapshot_files() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().into()).unwrap();
        let d = Descriptor {
            digest: Digest::of(b"valid"),
            size: 5,
            media_type: String::new(),
            platform: None,
        };
        let blob = d.digest.blob(dir.path());
        fs::write(&blob, b"valid").unwrap();
        store.check_blob(&d).unwrap();
        fs::write(&blob, b"wrong").unwrap();
        assert!(store.check_blob(&d).is_err());
        let snapshot = d.digest.snapshot(dir.path());
        let root = snapshot.join("rootfs");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("text"), "good").unwrap();
        fs::write(snapshot.join("tree"), tree_hash(&root).unwrap()).unwrap();
        check_snapshot(&snapshot).unwrap();
        fs::write(root.join("text"), "oops").unwrap();
        assert!(check_snapshot(&snapshot).is_err());
    }
}

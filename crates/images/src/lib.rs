//! The runtime only needs checked metadata and the location of a published snapshot.
#[cfg(target_os = "linux")]
mod checkpoint;
#[cfg(target_os = "linux")]
pub mod gc;
#[cfg(target_os = "linux")]
mod layer;
#[cfg(target_os = "linux")]
pub use layer::prepare_mounts;
pub mod reference;
#[cfg(target_os = "linux")]
pub mod registry;
#[cfg(target_os = "linux")]
pub mod store;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

/// Registry platform names follow the Linux guest, including on Apple silicon.
#[cfg(target_arch = "aarch64")]
pub const ARCH: &str = "arm64";
#[cfg(target_arch = "x86_64")]
pub const ARCH: &str = "amd64";

/// Packaged programs and their private assets live together. Resolve them
/// relative to the executable, never the project's directory or PATH.
#[cfg(target_os = "linux")]
pub fn sibling(name: &str) -> Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name(name))
}

pub const MAX_METADATA: u64 = 8 * 1024 * 1024;
pub const MAX_BLOB: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Digest(String);

impl TryFrom<String> for Digest {
    type Error = &'static str;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        if let Some(hex) = s.strip_prefix("sha256:")
            && hex.len() == 64
            && hex
                .bytes()
                .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
        {
            return Ok(Self(hex.to_owned()));
        }
        Err("expected sha256: followed by 64 lowercase hex digits")
    }
}
impl From<Digest> for String {
    fn from(value: Digest) -> Self {
        value.to_string()
    }
}
impl std::fmt::Display for Digest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "sha256:{}", self.0)
    }
}
impl Digest {
    pub fn hex(&self) -> &str {
        &self.0
    }
    pub fn of(data: &[u8]) -> Self {
        Self(format!("{:x}", Sha256::digest(data)))
    }
    pub fn blob(&self, store: &Path) -> PathBuf {
        store.join("blobs").join(&self.0)
    }
    pub fn snapshot(&self, store: &Path) -> PathBuf {
        store.join("snapshots").join(&self.0)
    }
    pub fn verify(&self, bytes: &[u8]) -> Result<()> {
        ensure!(Self::of(bytes) == *self, "SHA-256 mismatch for {self}");
        Ok(())
    }
    pub fn metadata(&self, store: &Path) -> Result<Vec<u8>> {
        let bytes = read_limited(
            fs::File::open(self.blob(store)).with_context(|| format!("opening {self}"))?,
            MAX_METADATA,
        )?;
        self.verify(&bytes)?;
        Ok(bytes)
    }
}

pub fn cache_root() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("missing HOME")?;
    ensure!(Path::new(&home).is_absolute(), "expected an absolute HOME");
    Ok(PathBuf::from(home).join(".local/share/locker/v1"))
}

pub fn read_limited(reader: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        (bytes.len() as u64) <= limit,
        "metadata larger than {limit} bytes"
    );
    Ok(bytes)
}

pub fn check_stream(
    mut reader: impl Read,
    mut out: impl io::Write,
    limit: u64,
    expected: &Digest,
) -> Result<u64> {
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut size = 0;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        ensure!(size <= limit, "content exceeds {limit} bytes");
        hash.update(&buf[..n]);
        out.write_all(&buf[..n])?;
    }
    ensure!(
        format!("{:x}", hash.finalize()) == expected.hex(),
        "SHA-256 mismatch for {expected}"
    );
    Ok(size)
}

#[derive(Clone, Debug, Deserialize)]
pub struct Descriptor {
    pub digest: Digest,
    pub size: u64,
    #[serde(rename = "mediaType")]
    pub media_type: String,
    pub platform: Option<Platform>,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Platform {
    pub os: String,
    pub architecture: String,
}

#[derive(Deserialize)]
pub struct Manifest {
    pub config: Descriptor,
    pub layers: Vec<Descriptor>,
}
#[derive(Deserialize)]
pub struct Config {
    pub os: String,
    pub architecture: String,
    pub rootfs: Root,
    #[serde(default)]
    pub config: Settings,
}
#[derive(Deserialize)]
pub struct Root {
    #[serde(rename = "type")]
    pub kind: String,
    pub diff_ids: Vec<Digest>,
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
pub struct Settings {
    pub env: Option<Vec<String>>,
    pub entrypoint: Option<Vec<String>>,
    pub cmd: Option<Vec<String>>,
    pub working_dir: Option<String>,
    pub user: Option<String>,
    pub exposed_ports: Option<std::collections::BTreeMap<String, serde_json::Value>>,
}

pub fn load_config(store: &Path, manifest: &Manifest) -> Result<Config> {
    let bytes = manifest.config.digest.metadata(store)?;
    ensure!(
        bytes.len() as u64 == manifest.config.size,
        "config size mismatch"
    );
    let c: Config = serde_json::from_slice(&bytes)?;
    ensure!(
        c.os == "linux" && c.architecture == ARCH,
        "expected a linux/{ARCH} image"
    );
    ensure!(
        c.rootfs.kind == "layers" && c.rootfs.diff_ids.len() == manifest.layers.len(),
        "rootfs DiffID count mismatch"
    );
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_digest_and_stream_bounds() {
        for s in ["sha256:../etc", "sha256:", "md5:123", "sha256:ABC"] {
            assert!(Digest::try_from(s.to_owned()).is_err());
        }
        let digest = Digest::of(b"test");
        assert_eq!(
            check_stream(&b"test"[..], io::sink(), 4, &digest).unwrap(),
            4
        );
        assert!(check_stream(&b"best"[..], io::sink(), 4, &digest).is_err());
        assert!(check_stream(&b"test"[..], io::sink(), 3, &digest).is_err());
    }
}

//! The feed is untrusted, including redirects. Only the embedded public key
//! authorizes a release. Artifact paths are determined locally.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::{digest, signature};
use serde::Deserialize;
use std::{collections::BTreeMap, fs, io::Read, path::Path, sync::Arc, time::Duration};

pub const STABLE: &str = "https://github.com/afj176/locker/releases";
const KEY: &[u8] = include_bytes!("../../packaging/release-public.der");
const LIMIT: u64 = 64 * 1024;
const MAX_SIZE: u64 = 128 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    product: String,
    pub version: String,
    expires: u64,
    files: BTreeMap<String, FileInfo>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileInfo {
    size: u64,
    sha256: String,
}

pub fn version(value: &str) -> Result<[u32; 3]> {
    let mut parts = value.split('.');
    let mut result = [0; 3];
    for part in &mut result {
        let s = parts.next().context("missing version number")?;
        *part = s.parse()?;
        ensure!(part.to_string() == s, "noncanonical release number");
    }
    ensure!(parts.next().is_none(), "expected a stable release number");
    Ok(result)
}

pub fn sha256(data: &[u8]) -> String {
    use std::fmt::Write;
    digest::digest(&digest::SHA256, data).as_ref().iter().fold(
        String::with_capacity(64),
        |mut hex, b| {
            write!(&mut hex, "{b:02x}").unwrap();
            hex
        },
    )
}

fn verify(bytes: &[u8], now: u64, desktop: bool) -> Result<Release> {
    let envelope: Envelope = serde_json::from_slice(bytes).context("invalid release envelope")?;
    let payload = STANDARD.decode(envelope.payload)?;
    let sig = STANDARD.decode(envelope.signature)?;
    signature::UnparsedPublicKey::new(&signature::RSA_PSS_2048_8192_SHA256, KEY)
        .verify(&payload, &sig)
        .map_err(|_| anyhow::anyhow!("Locker release signature is invalid"))?;
    let release: Release = serde_json::from_slice(&payload)?;
    ensure!(
        release.product
            == if desktop {
                "locker-desktop-v1"
            } else {
                "locker-stable-v1"
            },
        "wrong release channel"
    );
    version(&release.version)?;
    ensure!(release.expires > now, "signed release metadata expired");
    Ok(release)
}

pub fn normalize(source: &str) -> Result<String> {
    if source.starts_with("https://") {
        ensure!(
            !source.contains(['?', '#', '@', '\\']) && !source.chars().any(char::is_whitespace),
            "expected a public HTTPS release directory"
        );
        return Ok(source.trim_end_matches('/').to_owned());
    }
    ensure!(
        !source.contains("://"),
        "only HTTPS or a local release directory is supported"
    );
    let path = fs::canonicalize(source).context("missing local release directory")?;
    ensure!(path.is_dir(), "expected a release directory");
    Ok(path.to_str().context("invalid directory name")?.into())
}

fn get(source: &str, suffix: &str, limit: u64) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    if source.starts_with("https://") {
        #[expect(
            deprecated,
            reason = "use the same ring provider as Locker image pulls"
        )]
        let tls = ureq::tls::TlsConfig::builder()
            .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .https_only(true)
            .max_redirects(6)
            .redirect_auth_headers(ureq::config::RedirectAuthHeaders::Never)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(120)))
            .build()
            .into();
        agent
            .get(format!("{source}/{suffix}"))
            .call()?
            .into_body()
            .into_reader()
            .take(limit + 1)
            .read_to_end(&mut data)?;
    } else {
        ensure!(
            Path::new(source).is_absolute(),
            "release source must be absolute"
        );
        fs::File::open(Path::new(source).join(suffix))?
            .take(limit + 1)
            .read_to_end(&mut data)?;
    }
    ensure!(
        data.len() as u64 <= limit,
        "release download exceeds the signed limit"
    );
    Ok(data)
}

pub fn latest(source: &str, desktop: bool) -> Result<Release> {
    let metadata = if desktop {
        "latest/download/locker-desktop-release.json"
    } else {
        "latest/download/locker-release.json"
    };
    verify(&get(source, metadata, LIMIT)?, super::now(), desktop)
}

pub fn artifact(desktop: bool) -> String {
    let name = if desktop { "locker-desktop" } else { "locker" };
    match std::env::consts::OS {
        "windows" => format!("{name}-windows-x86_64.exe"),
        os => format!("{name}-{os}-{}.run", std::env::consts::ARCH),
    }
}

pub(super) fn node(source: &str, release: &str, arch: &str) -> Result<Vec<u8>> {
    ensure!(
        version(release)? >= [0, 2, 8],
        "No node packages before 0.2.8"
    );
    ensure!(
        matches!(arch, "x86_64" | "aarch64"),
        "Unsupported remote CPU"
    );
    let base = format!("download/v{release}");
    let name = format!("locker-node-{release}-linux-{arch}.tgz");
    let sig = get(source, &format!("{base}/{name}.sig"), 1024)?;
    let bytes = get(source, &format!("{base}/{name}"), MAX_SIZE)?;
    signature::UnparsedPublicKey::new(&signature::RSA_PSS_2048_8192_SHA256, KEY)
        .verify(&bytes, &sig)
        .map_err(|_| anyhow::anyhow!("Invalid Locker node archive signature"))?;
    // Only latest must be unexpired. Rollback can use a historical release.
    if version(release)? > [0, 2, 9] {
        let signed = verify(
            &get(
                source,
                &format!("{base}/locker-desktop-release.json"),
                LIMIT,
            )?,
            0,
            true,
        )?;
        let info = signed
            .files
            .get(&name)
            .context("Missing signed node digest")?;
        ensure!(
            signed.version == release
                && info.size == bytes.len() as u64
                && info.sha256 == sha256(&bytes),
            "Node archive disagrees with its signed manifest"
        );
    }
    Ok(bytes)
}

impl Release {
    pub fn desktop(&self) -> bool {
        self.product == "locker-desktop-v1"
    }
    pub fn download(&self, source: &str) -> Result<Vec<u8>> {
        let name = artifact(self.desktop());
        let file = self
            .files
            .get(&name)
            .context("platform missing from signed release")?;
        ensure!(
            (1..=MAX_SIZE).contains(&file.size),
            "invalid signed package size"
        );
        let path = format!("download/v{}/{name}", self.version);
        let bytes = get(source, &path, file.size)?;
        ensure!(
            file.size == bytes.len() as u64 && sha256(&bytes) == file.sha256,
            "installer disagrees with the signed release"
        );
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordering_and_release_paths() {
        assert!(node("", "1.0.0", "../x86_64").is_err());
        assert!(node("", "0.2.7", "x86_64").is_err());
        assert!(version("1.10.0").unwrap() > version("1.9.14").unwrap());
        for bad in ["01.1.2", "1.1", "1.0.1/pre", "0.2.-1", "1.2.+3", "1.2.3.4"] {
            assert!(version(bad).is_err());
        }
        assert!(normalize("http://untrusted.invalid").is_err());
        assert!(normalize("https://name:password@example.invalid/").is_err());
    }
    #[test]
    fn reject_unsigned_and_corrupt_artifacts() {
        assert!(
            verify(br#"{"payload":"e30=","signature":"YQ=="}"#, 0, false)
                .err()
                .unwrap()
                .to_string()
                .contains("signature")
        );
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("download/v1.0.0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(artifact(false)), b"evil").unwrap();
        let release = Release {
            product: "locker-stable-v1".into(),
            version: "1.0.0".into(),
            expires: 1000,
            files: BTreeMap::from([(
                artifact(false),
                FileInfo {
                    size: 4,
                    sha256: sha256(b"good"),
                },
            )]),
        };
        assert!(release.download(tmp.path().to_str().unwrap()).is_err());
        let desktop = Release {
            product: "locker-desktop-v1".into(),
            ..release
        };
        assert!(
            desktop
                .download(tmp.path().to_str().unwrap())
                .unwrap_err()
                .to_string()
                .contains("platform missing")
        );
        assert!(artifact(true).starts_with("locker-desktop-"));
    }
}

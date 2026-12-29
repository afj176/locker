//! The feed is untrusted, including redirects. Only the embedded public key
//! authorizes a release. Artifact paths are determined locally.
//!
//! There is one channel. Every installation reads the Desktop manifest and
//! installs from the Desktop package, with the app or without it. The separate
//! channel of the standalone CLI ended at 0.2.2: its manifest is still
//! published for that version, and nothing here reads it.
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

// This policy is part of the signed executable. A feed can never supply a key.
// The final CNG-signed version ("bridge") is the first reader of the v2 feed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transition {
    bridge: String,
    public_der: String,
}

const POLICY: &[u8] = include_bytes!("../../packaging/desktop-trust.json");
const PRODUCT: &str = "locker-desktop-v1";
const LEGACY: &str = "locker-desktop-release.json";
const CLOUD: &str = "locker-desktop-v2.json";

struct Trust<'a> {
    legacy: &'a [u8],
    transition: Option<Transition>,
}

impl Trust<'_> {
    fn embedded() -> Result<Self> {
        Ok(Self {
            legacy: KEY,
            transition: serde_json::from_slice(POLICY)?,
        })
    }

    fn key(&self, number: [u32; 3]) -> Result<Vec<u8>> {
        if let Some(t) = &self.transition
            && number > version(&t.bridge)?
        {
            let key = STANDARD.decode(&t.public_der)?;
            ensure!(key != self.legacy, "invalid Desktop key transition");
            return Ok(key);
        }
        Ok(self.legacy.to_vec())
    }

    fn verify(&self, bytes: &[u8], now: u64) -> Result<Release> {
        let envelope: Envelope =
            serde_json::from_slice(bytes).context("invalid release envelope")?;
        let payload = STANDARD.decode(envelope.payload)?;
        let sig = STANDARD.decode(envelope.signature)?;
        let valid = |key: &[u8]| {
            signature::UnparsedPublicKey::new(&signature::RSA_PSS_2048_8192_SHA256, key)
                .verify(&payload, &sig)
                .is_ok()
        };
        let legacy = valid(self.legacy);
        if !legacy {
            let cloud = self
                .transition
                .as_ref()
                .context("Locker release signature is invalid")?;
            ensure!(
                valid(&STANDARD.decode(&cloud.public_der)?),
                "Locker release signature is invalid"
            );
        }
        let release: Release = serde_json::from_slice(&payload)?;
        let number = version(&release.version)?;
        ensure!(
            legacy == (self.key(number)? == self.legacy),
            "wrong release signer for version"
        );
        ensure!(release.product == PRODUCT, "wrong release channel");
        if now != 0
            && let Some(t) = &self.transition
        {
            ensure!(
                number >= version(&t.bridge)?,
                "release predates Desktop transition"
            );
        }
        ensure!(release.expires > now, "signed release metadata expired");
        Ok(release)
    }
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

pub fn latest(source: &str) -> Result<Release> {
    let trust = Trust::embedded()?;
    trust.latest(source, super::now())
}

impl Trust<'_> {
    fn latest(&self, source: &str, now: u64) -> Result<Release> {
        let name = if self.transition.is_some() {
            CLOUD
        } else {
            LEGACY
        };
        self.verify(
            &get(source, &format!("latest/download/{name}"), LIMIT)?,
            now,
        )
    }
}

/// The package this machine installs from, with the app or without it.
pub fn artifact() -> String {
    match std::env::consts::OS {
        "windows" => "locker-desktop-windows-x86_64.exe".to_owned(),
        os => format!("locker-desktop-{os}-{}.run", std::env::consts::ARCH),
    }
}

pub(super) fn node(source: &str, release: &str, arch: &str) -> Result<Vec<u8>> {
    Trust::embedded()?.node(source, release, arch)
}

impl Trust<'_> {
    fn node(&self, source: &str, release: &str, arch: &str) -> Result<Vec<u8>> {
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
        let key = self.key(version(release)?)?;
        signature::UnparsedPublicKey::new(&signature::RSA_PSS_2048_8192_SHA256, &key)
            .verify(&bytes, &sig)
            .map_err(|_| anyhow::anyhow!("Invalid Locker node archive signature"))?;
        // Only latest must be unexpired. Rollback can use a historical release.
        if version(release)? > [0, 2, 9] {
            let name_of_manifest = if key == self.legacy { LEGACY } else { CLOUD };
            let signed = self.verify(
                &get(source, &format!("{base}/{name_of_manifest}"), LIMIT)?,
                0,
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
}

impl Release {
    pub fn download(&self, source: &str) -> Result<Vec<u8>> {
        let name = artifact();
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
    #[ignore = "node scripts/ci/test-transition.mjs creates isolated test feeds"]
    fn two_step_migration() -> Result<()> {
        let dir = std::env::var("LOCKER_TEST_FEED")?;
        let file = |name: &str| fs::read(Path::new(&dir).join(name));
        let key = file("legacy.der")?;
        let old = Trust {
            legacy: &key,
            transition: None,
        };
        let new = Trust {
            legacy: &key,
            transition: serde_json::from_slice(&file("policy.json")?)?,
        };
        let bridge = old.latest(&dir, 10)?;
        ensure!(bridge.version == "0.2.15" && bridge.download(&dir)? == b"bridge");
        let latest = new.latest(&dir, 10)?;
        ensure!(latest.version == "0.3.1" && latest.download(&dir)? == b"latest");
        ensure!(new.latest(&dir, 1000).is_err());
        ensure!(
            new.verify(&file("latest/download/locker-desktop-release.json")?, 10)?
                .version
                == "0.2.15"
        );
        // The standalone CLI's own channel ended at 0.2.2. Its manifest is
        // still published for that version. Nothing newer installs from it,
        // whichever key signed it.
        for (trust, name) in [
            (&old, "latest/download/locker-release.json"),
            (&new, "latest/download/locker-release.json"),
            (&new, "cloud-cli.json"),
        ] {
            let refused = trust.verify(&file(name)?, 10).err().context(name)?;
            ensure!(refused.to_string() == "wrong release channel", "{name}");
        }
        for name in [
            "foreign.json",
            "legacy-future.json",
            "cloud-past.json",
            "expired.json",
            "pre-bridge.json",
        ] {
            ensure!(new.verify(&file(name)?, 10).is_err(), "accepted {name}");
        }
        for arch in ["x86_64", "aarch64"] {
            for v in ["0.2.14", "0.2.15", "0.3.1"] {
                ensure!(new.node(&dir, v, arch)? == v.as_bytes());
            }
        }
        let nodes = Path::new(&dir).join("download/v0.3.1");
        fs::write(
            nodes.join("locker-node-0.3.1-linux-aarch64.tgz.sig"),
            b"bad",
        )?;
        ensure!(new.node(&dir, "0.3.1", "aarch64").is_err());
        fs::write(nodes.join(artifact()), b"broken")?;
        ensure!(latest.download(&dir).is_err());
        fs::write(Path::new(&dir).join("latest/download").join(CLOUD), b"bad")?;
        ensure!(new.latest(&dir, 10).is_err(), "fell back to v1");
        Ok(())
    }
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
            Trust::embedded()
                .unwrap()
                .verify(br#"{"payload":"e30=","signature":"YQ=="}"#, 0)
                .err()
                .unwrap()
                .to_string()
                .contains("signature")
        );
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("download/v1.0.0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(artifact()), b"evil").unwrap();
        let mut release = Release {
            product: PRODUCT.into(),
            version: "1.0.0".into(),
            expires: 1000,
            files: BTreeMap::from([(
                artifact(),
                FileInfo {
                    size: 4,
                    sha256: sha256(b"good"),
                },
            )]),
        };
        assert!(
            release
                .download(tmp.path().to_str().unwrap())
                .unwrap_err()
                .to_string()
                .contains("disagrees with the signed release")
        );
        // A release that lists only the standalone installers of 0.2.2.
        let info = release.files.remove(&artifact()).unwrap();
        let standalone = artifact().replacen("locker-desktop-", "locker-", 1);
        fs::write(dir.join(&standalone), b"good").unwrap();
        release.files.insert(standalone, info);
        assert!(
            release
                .download(tmp.path().to_str().unwrap())
                .unwrap_err()
                .to_string()
                .contains("platform missing")
        );
        assert!(artifact().starts_with("locker-desktop-"));
    }
}

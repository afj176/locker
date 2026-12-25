//! Local credentials and operator-encrypted fleet certificate bundles.
use super::*;
use locker_core::ingress::Tls;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, KeyPair, KeyUsagePurpose,
};
use rustls::{
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    server::ResolvesServerCertUsingSni,
};
use std::io::Write;
use time::OffsetDateTime;
use tokio_rustls::TlsAcceptor;
mod acme;
mod shared;
pub(super) use shared::start as shared;
use std::sync::atomic::AtomicU32;

#[expect(
    deprecated,
    reason = "match the cross-platform provider used by the fleet transport"
)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

struct Ready {
    listener: TlsAcceptor,
    renew: i64,
    expires: i64,
}
type Tokens = BTreeMap<(String, String), String>;

#[derive(Default, Clone)]
pub(super) struct Keys {
    live: Arc<RwLock<Option<Ready>>>,
    revision: Arc<AtomicU32>,
    tokens: Arc<RwLock<Tokens>>,
}
impl Keys {
    pub fn set_revision(&self, next: u32) {
        self.revision.store(next, Ordering::Release);
    }
    pub fn acceptor(&self) -> Option<TlsAcceptor> {
        self.live
            .read()
            .unwrap()
            .as_ref()
            .filter(|r| r.expires > now())
            .map(|r| r.listener.clone())
    }
    pub fn challenge(&self, host: &str, token: &str) -> Option<String> {
        self.tokens
            .read()
            .unwrap()
            .get(&(host.into(), token.into()))
            .cloned()
    }
    fn due(&self) -> bool {
        self.live
            .read()
            .unwrap()
            .as_ref()
            .is_none_or(|r| now() >= r.renew)
    }
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

#[derive(Serialize, Deserialize)]
struct Material {
    chain: String,
    key: String,
}

impl Material {
    fn prepare(&self, names: &BTreeSet<String>) -> Result<Ready> {
        use x509_parser::prelude::parse_x509_certificate;
        let chain = CertificateDer::pem_slice_iter(self.chain.as_bytes())
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let leaf = chain.first().context("empty ingress certificate bundle")?;
        let (_, cert) =
            parse_x509_certificate(leaf).map_err(|_| anyhow::anyhow!("invalid TLS leaf"))?;
        let start = cert.validity().not_before.timestamp();
        let expires = cert.validity().not_after.timestamp();
        ensure!(
            start <= now() && now() < expires,
            "ingress certificate is outside its validity period"
        );
        let renew = expires - (expires - start) / 3;
        let key = PrivateKeyDer::from_pem_slice(self.key.as_bytes())?;
        let provider = provider();
        let certified = rustls::sign::CertifiedKey::from_der(chain, key, &provider)?;
        let mut resolver = ResolvesServerCertUsingSni::new();
        for name in names {
            resolver.add(name, certified.clone())?;
        }
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(resolver));
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Ready {
            listener: TlsAcceptor::from(Arc::new(config)),
            renew,
            expires,
        })
    }
}

fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("missing parent")?)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

fn local(dir: &Path, names: &BTreeSet<String>) -> Result<Ready> {
    let secret = dir.join("local-ca.key");
    let public = dir.join("local-ca.pem");
    let key = if secret.try_exists()? {
        KeyPair::from_pem(&fs::read_to_string(&secret)?)?
    } else {
        ensure!(
            !public.try_exists()?,
            "local signing key missing. Restore the gateway directory"
        );
        let key = KeyPair::generate()?;
        save(&secret, key.serialize_pem().as_bytes())?;
        key
    };
    let (material, root) = local_leaf(key, names)?;
    if !public.try_exists()? {
        save(&public, root.as_bytes())?;
    }
    material.prepare(names)
}

fn local_leaf(key: KeyPair, names: &BTreeSet<String>) -> Result<(Material, String)> {
    let mut ca = CertificateParams::new(Vec::new())?;
    ca.distinguished_name = DistinguishedName::new();
    ca.distinguished_name
        .push(DnType::CommonName, "Locker local ingress");
    ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let issuer = rcgen::CertifiedIssuer::self_signed(ca, key)?;
    let key = KeyPair::generate()?;
    let mut leaf = CertificateParams::new(names.iter().cloned().collect::<Vec<_>>())?;
    leaf.use_authority_key_identifier_extension = true;
    leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    leaf.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let at = OffsetDateTime::now_utc();
    leaf.not_before = at - time::Duration::minutes(5);
    leaf.not_after = at + time::Duration::days(30);
    let chain = leaf.signed_by(&key, &issuer)?.pem();
    Ok((
        Material {
            chain,
            key: key.serialize_pem(),
        },
        issuer.pem(),
    ))
}

pub(super) fn start(config: &Ingress, operator: &Path) -> Result<Keys> {
    let keys = Keys::default();
    if config.https.is_none() {
        return Ok(keys);
    }
    let dir = operator.with_extension("ingress");
    private_dir(&dir)?;
    single(config, keys, dir)
}

fn private_dir(dir: &Path) -> Result<()> {
    #[cfg_attr(windows, allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if let Err(e) = builder.create(dir)
        && e.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    let metadata = dir.symlink_metadata()?;
    ensure!(metadata.is_dir(), "expected a private gateway directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            metadata.permissions().mode() & 0o077 == 0,
            "gateway directory must be private"
        );
    }
    Ok(())
}

fn single(config: &Ingress, keys: Keys, dir: std::path::PathBuf) -> Result<Keys> {
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("gateway.lock"))?;
    lock.try_lock()
        .context("another TLS gateway is using these credentials")?;
    let mode = config.tls;
    let names = config.hosts();
    let cache = dir.join(format!(
        "{mode:?}-{}.json",
        digest(&serde_json::to_vec(&names)?)
    ));
    if mode == Tls::Local {
        *keys.live.write().unwrap() = Some(local(&dir, &names)?);
        eprintln!("Locker / local CA   {}", dir.join("local-ca.pem").display());
    } else if cache.try_exists()? {
        let saved: Material = serde_json::from_slice(&fs::read(&cache)?)?;
        match saved.prepare(&names) {
            Ok(ready) => *keys.live.write().unwrap() = Some(ready),
            Err(e) => eprintln!("Locker / certificate refresh required   {e}"),
        }
    }
    let state = keys.clone();
    tokio::spawn(async move {
        let _guard = lock;
        let mut retry = 60;
        loop {
            if state.due() {
                let result = if mode == Tls::Local {
                    local(&dir, &names)
                } else {
                    let issued = timeout(
                        Duration::from_secs(300),
                        acme::issue(&dir, &names, mode, &state, None),
                    )
                    .await;
                    state.tokens.write().unwrap().clear();
                    issued
                        .context("ACME deadline")
                        .and_then(|r| r)
                        .and_then(|m| {
                            let ready = m.prepare(&names)?;
                            save(&cache, &serde_json::to_vec(&m)?)?;
                            Ok(ready)
                        })
                };
                match result {
                    Ok(ready) => {
                        *state.live.write().unwrap() = Some(ready);
                        eprintln!("Locker / ingress certificate installed");
                        retry = 60;
                    }
                    Err(e) => {
                        eprintln!(
                            "Locker / {mode:?} certificate failed   {e:#}   retry in {retry}s"
                        );
                        tokio::time::sleep(Duration::from_secs(retry)).await;
                        retry = (retry * 2).min(3600);
                        continue;
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(900)).await;
        }
    });
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_rotation_keeps_the_root_and_renews_before_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let names = BTreeSet::from(["desk.localhost".into(), "crew.localhost".into()]);
        let first = local(dir.path(), &names).unwrap();
        assert!(first.renew > now() && first.expires > first.renew);
        let ca = fs::read(dir.path().join("local-ca.pem")).unwrap();
        let mut second = local(dir.path(), &names).unwrap();
        assert_eq!(ca, fs::read(dir.path().join("local-ca.pem")).unwrap());
        let keys = Keys::default();
        second.renew = now() - 1;
        *keys.live.write().unwrap() = Some(second);
        assert!(keys.due() && keys.acceptor().is_some());
        keys.live.write().unwrap().as_mut().unwrap().expires = now() - 1;
        assert!(keys.acceptor().is_none());
    }
    #[test]
    fn invalid_chain_and_mismatched_key_are_never_activated() {
        let names = BTreeSet::from(["desk.localhost".to_owned()]);
        let key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec!["desk.localhost".into()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let mut m = Material {
            chain: leaf.pem(),
            key: KeyPair::generate().unwrap().serialize_pem(),
        };
        assert!(m.prepare(&names).is_err());
        m.key = key.serialize_pem();
        assert!(m.prepare(&names).is_ok());
        assert!(
            m.prepare(&BTreeSet::from(["bad.localhost".into()]))
                .is_err()
        );
    }
}

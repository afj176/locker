//! The voters replicate an opaque credential bundle. Only a gateway holding
//! the fleet's operator identity can unwrap it. A renewable Raft lease fences
//! simultaneous starts, stalled ACME orders and superseded issuers.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use coordination::{Action, Certificate};
use ring::{
    aead::{Aad, LessSafeKey, Nonce},
    rand::{SecureRandom, SystemRandom},
};

#[derive(Serialize, Deserialize)]
struct Bundle {
    material: Material,
    mode: Tls,
    root: Option<(String, String)>,
    account: Option<Vec<u8>>,
}

fn seal(key: &LessSafeKey, scope: &str, bundle: &Bundle) -> Result<String> {
    let mut nonce = [0; 12];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| anyhow::anyhow!("random source unavailable"))?;
    let mut data = serde_json::to_vec(bundle)?;
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(scope.as_bytes()),
        &mut data,
    )
    .map_err(|_| anyhow::anyhow!("cannot protect certificate"))?;
    Ok(STANDARD.encode([nonce.as_slice(), &data].concat()))
}

fn open(key: &LessSafeKey, cert: &Certificate) -> Result<Bundle> {
    let mut bytes = STANDARD.decode(&cert.sealed)?;
    ensure!(bytes.len() >= 12, "truncated certificate");
    let (nonce, body) = bytes.split_at_mut(12);
    let data = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce.try_into().unwrap()),
            Aad::from(cert.scope.as_bytes()),
            body,
        )
        .map_err(|_| anyhow::anyhow!("cannot authenticate shared certificate"))?;
    Ok(serde_json::from_slice(data)?)
}

struct Worker {
    t: Arc<Transport>,
    key: LessSafeKey,
    keys: Keys,
    config: Ingress,
    dir: std::path::PathBuf,
    owner: String,
    seen: u64,
    prior: Option<Bundle>,
}

impl Worker {
    async fn generate(&self) -> Result<Bundle> {
        let mode = self.config.tls;
        let names = self.config.hosts();
        let prior = self.prior.as_ref().filter(|b| b.mode == mode);
        if mode == Tls::Local {
            let previous = prior.and_then(|b| b.root.as_ref());
            let signer = match previous {
                Some((key, _)) => KeyPair::from_pem(key)?,
                None => KeyPair::generate()?,
            };
            let key = signer.serialize_pem();
            let (material, pem) = local_leaf(signer, &names)?;
            let pem = previous.map(|(_, public)| public.clone()).unwrap_or(pem);
            return Ok(Bundle {
                material,
                mode,
                root: Some((key, pem)),
                account: None,
            });
        }
        let path = self.dir.join(format!("{mode:?}-account.json"));
        if let Some(account) = prior.and_then(|b| b.account.as_ref()) {
            save(&path, account)?;
        }
        let material = acme::issue(
            &self.dir,
            &names,
            mode,
            &self.keys,
            Some((&self.t, &self.owner)),
        )
        .await?;
        Ok(Bundle {
            material,
            mode,
            root: None,
            account: Some(fs::read(path)?),
        })
    }

    async fn sync(&mut self) -> Result<()> {
        let cert = coordination::certificate(&self.t).await?;
        self.config.tls_revision = self.keys.revision.load(Ordering::Acquire);
        let scope = coordination::scope(&self.config);
        if cert.generation > self.seen {
            let bundle = open(&self.key, &cert)?;
            if bundle.mode == self.config.tls
                && let Ok(ready) = bundle.material.prepare(&self.config.hosts())
            {
                if let Some((_, root)) = &bundle.root {
                    save(&self.dir.join("local-ca.pem"), root.as_bytes())?;
                }
                *self.keys.live.write().unwrap() = Some(ready);
                eprintln!("Locker / shared certificate {} installed", cert.generation);
            }
            self.seen = cert.generation;
            self.prior = Some(bundle);
        }
        if cert.generation < self.seen
            || (scope == cert.scope && !self.keys.due())
            || (cert.owner != self.owner && cert.until > coordination::now())
        {
            return Ok(());
        }
        let claim = || Action::Claim {
            owner: self.owner.clone(),
            scope: scope.clone(),
            generation: self.seen,
        };
        if !coordination::submit(&self.t, claim()).await? {
            return Ok(());
        }
        let order = timeout(Duration::from_secs(300), self.generate());
        tokio::pin!(order);
        let bundle = loop {
            match timeout(Duration::from_secs(4), &mut order).await {
                Ok(result) => break result.context("issuer deadline")??,
                Err(_) => ensure!(
                    coordination::submit(&self.t, claim()).await?,
                    "certificate lease lost"
                ),
            }
        };
        bundle.material.prepare(&self.config.hosts())?;
        let sealed = seal(&self.key, &scope, &bundle)?;
        let action = Action::Install {
            owner: self.owner.clone(),
            scope,
            sealed,
        };
        ensure!(
            coordination::submit(&self.t, action).await?,
            "issuer superseded"
        );
        Ok(())
    }
}

pub(in super::super) async fn start(
    t: Arc<Transport>,
    config: &Ingress,
    operator: &Path,
    member: &str,
) -> Result<Keys> {
    let keys = Keys::default();
    if config.https.is_none() {
        return Ok(keys);
    }
    keys.set_revision(config.tls_revision);
    let parent = operator.with_extension("ingress");
    private_dir(&parent)?;
    let dir = parent.join(member);
    private_dir(&dir)?;
    if config.tls == Tls::Local {
        eprintln!(
            "Locker / shared local CA   {}",
            dir.join("local-ca.pem").display()
        );
    }
    let mut worker = Worker {
        key: t.certificate_key()?,
        t,
        config: config.clone(),
        keys: keys.clone(),
        dir,
        owner: request_id()?,
        seen: 0,
        prior: None,
    };
    tokio::spawn(async move {
        let mut backoff = 1;
        loop {
            match worker.sync().await {
                Ok(()) => {
                    backoff = 1;
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                Err(e) => {
                    eprintln!("Locker / shared certificate sync   {e:#}");
                    tokio::time::sleep(Duration::from_secs(backoff)).await;
                    backoff = (backoff * 2).min(60);
                }
            }
        }
    });
    Ok(keys)
}

#[test]
fn encrypted_credentials_require_the_right_operator_and_scope() {
    use ring::aead::{AES_256_GCM, UnboundKey};
    let key = |byte| LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &[byte; 32]).unwrap());
    let bundle = Bundle {
        material: Material {
            key: "private".into(),
            chain: "leaf".into(),
        },
        mode: Tls::Local,
        root: Some(("signer".into(), "public".into())),
        account: None,
    };
    let sealed = seal(&key(1), "north", &bundle).unwrap();
    let mut cert = Certificate {
        scope: "north".into(),
        sealed,
        ..Default::default()
    };
    assert_eq!(open(&key(1), &cert).unwrap().material.key, "private");
    assert!(open(&key(2), &cert).is_err());
    cert.scope = "south".into();
    assert!(open(&key(1), &cert).is_err());
    cert.scope = "north".into();
    let mut bytes = STANDARD.decode(&cert.sealed).unwrap();
    bytes[13] ^= 1;
    cert.sealed = STANDARD.encode(bytes);
    assert!(open(&key(1), &cert).is_err());
}

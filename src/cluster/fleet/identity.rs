//! Offline enrollment. Each ticket contains only one private identity. The
//! short-lived issuer's private key is never written out.
use super::*;
use membership::{Additions, Peer, Roster};
use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName},
    server::WebPkiClientVerifier,
};
use std::net::{IpAddr, SocketAddr};
use std::sync::RwLock;
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, TlsConnector, client};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    pub name: String,
    pub project: String,
    pub peers: BTreeMap<String, SocketAddr>,
    pins: BTreeMap<String, String>,
    ca: Vec<u8>,
    cert: Vec<u8>,
    key: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seed: Option<Roster>,
}

pub(super) fn create(dir: &Path, project: &str, spec: &Cluster) -> Result<()> {
    ensure!(!spec.peers.is_empty(), "set [cluster.peers] first");
    let mut params = CertificateParams::new(vec![])?;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let key = KeyPair::generate()?;
    let ca = rcgen::CertifiedIssuer::self_signed(params, key)?;
    let mut members = vec![];
    let mut pins = BTreeMap::new();
    for name in spec.peers.keys().map(String::as_str).chain(["operator"]) {
        let leaf = KeyPair::generate()?;
        let mut params = CertificateParams::new(vec!["node.locker".into()])?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, name);
        let cert = params.signed_by(&leaf, &ca)?.der().to_vec();
        pins.insert(name.to_owned(), digest(&cert));
        members.push((name.to_owned(), cert, leaf.serialize_der()));
    }
    #[cfg_attr(windows, allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .context("use a new, private enrollment directory")?;
    for (name, cert, key) in members {
        let file = if name == "operator" {
            "operator.locker-id".to_owned()
        } else {
            format!("{name}.locker-ticket")
        };
        let id = Identity {
            name,
            project: project.into(),
            peers: spec.peers.clone(),
            ca: ca.der().to_vec(),
            cert,
            key,
            pins: pins.clone(),
            seed: None,
        };
        private_file(&dir.join(file), &serde_json::to_vec(&id)?)?;
    }
    Ok(())
}

fn private_file(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.create_new(true).write(true).open(path)?;
    f.write_all(data)?;
    f.sync_all()?;
    Ok(())
}

pub(super) fn join(ticket: &Path, state: &Path) -> Result<()> {
    let id = provision(ticket, state)?;
    println!(
        "{} joined {}. Start locker node serve --state {}",
        id.id.name,
        id.id.project,
        state.display()
    );
    Ok(())
}

pub(super) fn provision(ticket: &Path, state: &Path) -> Result<Arc<Transport>> {
    let id = Transport::load(ticket, false)?;
    fs::create_dir_all(state)?;
    ensure!(
        !state.join("state.locker-raft").exists(),
        "existing Raft state in this directory"
    );
    private_file(&state.join("node.locker-id"), &serde_json::to_vec(&id.id)?)
        .context("this node is already enrolled or state is inaccessible")?;
    Ok(id)
}

struct Channel {
    roster: Arc<Roster>,
    server: TlsAcceptor,
    client: TlsConnector,
}

#[cfg(target_os = "linux")]
fn managed_dir(operator: &str, name: &str, id: u64) -> Result<PathBuf> {
    ensure!(
        operator.len() == 43
            && operator
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            && locker_core::valid_name(name)
            && id != 0,
        "Invalid managed node"
    );
    let home = PathBuf::from(std::env::var_os("HOME").context("Set HOME")?);
    ensure!(home.is_absolute(), "Expected absolute HOME");
    Ok(home
        .join(".locker/fleets")
        .join(operator)
        .join(format!("{name}-{id}")))
}

#[cfg(target_os = "linux")]
pub(super) fn retire_managed() -> Result<u8> {
    use std::io::Read;
    let (pin, name, id): (String, String, u64) =
        serde_json::from_reader(std::io::stdin().take(1024))?;
    let dir = managed_dir(&pin, &name, id)?;
    if dir.try_exists()? {
        let peer = Transport::load(&dir.join("node.locker-id"), false)?;
        ensure!(
            peer.operator_pin() == pin
                && peer.id.name == name
                && peer.local_id == id
                && dir.join("desktop-managed").is_file(),
            "This process is not managed by Desktop"
        );
        let lock = fs::OpenOptions::new()
            .write(true)
            .open(dir.join("node.lock"))?;
        let marker = dir.join("retired");
        if !marker.try_exists()? {
            private_file(&marker, b"")?
        }
        let end = Instant::now() + Duration::from_secs(5);
        while lock.try_lock().is_err() {
            ensure!(Instant::now() < end, "Waiting for retired node to stop");
            std::thread::sleep(Duration::from_millis(80));
        }
    }
    println!("{}", serde_json::json!({"retired":name,"serial":id}));
    Ok(0)
}

// Enrollment via a trusted SSH account. Give each incarnation a distinct
// state directory. A retry may restart the same identity but cannot replace it.
#[cfg(target_os = "linux")]
pub(super) fn start_managed() -> Result<u8> {
    use std::{
        io::{Read, Write},
        os::unix::{fs::DirBuilderExt, process::CommandExt},
        process::{Command, Stdio},
    };
    let mut tmp = tempfile::NamedTempFile::new()?;
    let n = std::io::copy(&mut std::io::stdin().take(512 * 1024), &mut tmp)?;
    ensure!(n < 512 * 1024, "Oversized ticket");
    tmp.flush()?;
    let peer = Transport::load(tmp.path(), false)?;
    let dir = managed_dir(peer.operator_pin(), &peer.id.name, peer.local_id)?;
    ensure!(
        !dir.join("retired").try_exists()?,
        "Retired identity. Use a fresh invitation."
    );
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let id = dir.join("node.locker-id");
    if !id.try_exists()? {
        provision(tmp.path(), &dir)?;
    }
    let installed = Transport::load(&id, false)?;
    ensure!(
        installed.id.cert == peer.id.cert && installed.id.peers == peer.id.peers,
        "Existing node identity differs"
    );
    let marker = dir.join("desktop-managed");
    if !marker.try_exists()? {
        private_file(&marker, b"")?
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("node.lock"))?;
    if lock.try_lock().is_ok() {
        drop(lock);
        use std::os::unix::fs::OpenOptionsExt;
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(dir.join("node.log"))?;
        let mut child = Command::new(std::env::current_exe()?)
            .args(["node", "serve", "--state"])
            .arg(&dir)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()?;
        std::thread::sleep(Duration::from_millis(350));
        ensure!(
            child.try_wait()?.is_none(),
            "Node did not start. Check {}/node.log",
            dir.display()
        );
    }
    println!(
        "{}",
        serde_json::json!({"started":peer.id.name,"address":peer.id.peers[&peer.id.name],"serial":peer.local_id})
    );
    Ok(0)
}

impl Channel {
    fn new(id: &Identity, roster: Roster) -> Result<Self> {
        let mut roots = RootCertStore::empty();
        let mut authorities = BTreeSet::from([&id.ca]);
        for peer in roster.members.values() {
            authorities.insert(&peer.ca);
        }
        for ca in authorities {
            roots.add(CertificateDer::from(ca.clone()))?;
        }
        // Use the same provider as Locker's cross-compiled image and release clients.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let verifier =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots.clone()), provider.clone())
                .build()?;
        let chain = vec![CertificateDer::from(id.cert.clone())];
        let secret = || PrivatePkcs8KeyDer::from(id.key.clone()).into();
        let server = ServerConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(verifier)
            .with_single_cert(chain.clone(), secret())?;
        let client = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(roots)
            .with_client_auth_cert(chain, secret())?;

        Ok(Self {
            roster: Arc::new(roster),
            server: TlsAcceptor::from(Arc::new(server)),
            client: TlsConnector::from(Arc::new(client)),
        })
    }
}

pub(super) struct Transport {
    pub id: Identity,
    pub pool: wire::Pool,
    pub coordination_leader: RwLock<Option<String>>,
    channel: RwLock<Channel>,
    gateway: Option<IpAddr>,
    cache: Option<PathBuf>,
    pub local_id: u64,
}

impl Transport {
    pub fn operator_pin(&self) -> &str {
        &self.id.pins["operator"]
    }
    pub fn load(path: &Path, operator: bool) -> Result<Arc<Self>> {
        let gateway = if operator {
            std::env::var("LOCKER_FLEET_GATEWAY")
                .ok()
                .map(|s| s.parse())
                .transpose()?
        } else {
            None
        };
        Self::open(path, operator, gateway)
    }

    pub(super) fn open(path: &Path, operator: bool, gateway: Option<IpAddr>) -> Result<Arc<Self>> {
        ensure!(path.metadata()?.len() < 512 * 1024, "oversized identity");
        let id: Identity =
            serde_json::from_slice(&fs::read(path)?).context("invalid enrollment file")?;
        ensure!(
            (3..=64).contains(&id.peers.len())
                && !id.peers.contains_key("operator")
                && id
                    .peers
                    .keys()
                    .all(|n| locker_core::valid_name(n) && id.pins.contains_key(n))
                && id.pins.len() == id.peers.len() + 1
                && id.pins.contains_key("operator")
                && id.pins.values().collect::<BTreeSet<_>>().len() == id.peers.len() + 1
                && id.pins.get(&id.name) == Some(&digest(&id.cert)),
            "identity does not match roster"
        );
        ensure!(
            if operator {
                id.name == "operator"
            } else {
                id.peers.contains_key(&id.name)
            },
            "incorrect enrollment role"
        );

        // Only the genesis group uses the old alphabetical numbering.
        let count = id.peers.len() as u64;
        let mut roster = id.seed.clone().unwrap_or_else(|| Roster {
            epoch: 0,
            genesis: count,
            serial: count,
            members: id
                .peers
                .iter()
                .enumerate()
                .map(|(i, (n, addr))| {
                    (
                        n.clone(),
                        Peer {
                            id: i as u64 + 1,
                            addr: *addr,
                            pin: id.pins[n].clone(),
                            ca: id.ca.clone(),
                            voter: true,
                        },
                    )
                })
                .collect(),
        });
        ensure!(
            roster.addresses() == id.peers
                && roster.members.iter().all(|(n, p)| p.pin == id.pins[n]),
            "ticket roster mismatch"
        );
        let local_id = roster.members.get(&id.name).map_or(0, |p| p.id);
        let cache = operator
            .then(|| path.with_file_name(format!("operator-{}.locker-peers", digest(&id.cert))));
        if let Some(file) = &cache
            && file.try_exists()?
        {
            roster = serde_json::from_slice(&fs::read(file)?)?;
        }
        let channel = RwLock::new(Channel::new(&id, roster)?);
        Ok(Arc::new(Self {
            id,
            channel,
            gateway,
            cache,
            pool: Default::default(),
            coordination_leader: Default::default(),
            local_id,
        }))
    }
    pub fn directory(&self) -> Arc<Roster> {
        self.channel.read().unwrap().roster.clone()
    }
    pub fn server(&self) -> TlsAcceptor {
        self.channel.read().unwrap().server.clone()
    }
    pub fn number(&self, name: &str) -> u64 {
        self.directory().members.get(name).map_or(0, |p| p.id)
    }
    pub fn install(&self, roster: Roster) -> Result<()> {
        let mut ch = self.channel.write().unwrap();
        if roster.epoch <= ch.roster.epoch {
            return Ok(());
        }
        // A new learner replays the entire history including configurations
        // that predate its own admission. Retain its bootstrap connectivity.
        if self.local_id > roster.serial {
            return Ok(());
        }
        let next = Channel::new(&self.id, roster)?;
        if let Some(file) = &self.cache {
            let mut tmp = tempfile::NamedTempFile::new_in(file.parent().unwrap())?;
            serde_json::to_writer(&mut tmp, &*next.roster)?;
            tmp.as_file().sync_all()?;
            tmp.persist(file)?;
        }
        self.pool.lock().unwrap().clear();
        *ch = next;
        Ok(())
    }

    pub fn invite(&self, spec: &Cluster) -> Result<Additions> {
        self.invite_peers(&spec.peers)
    }

    pub fn ticket(&self, name: &str, serial: u64) -> Result<Vec<u8>> {
        let roster = self.directory();
        let p = roster
            .members
            .get(name)
            .context("Unknown or retired node")?;
        ensure!(
            locker_core::valid_name(name) && name != "operator" && serial == p.id,
            "Invalid node"
        );
        let file = if p.id <= roster.genesis {
            format!("{name}.locker-ticket")
        } else {
            format!("{name}.{}.locker-ticket", p.id)
        };
        let path = self
            .cache
            .as_ref()
            .context("Operator required")?
            .with_file_name(file);
        let id = Self::load(&path, false).context("Missing or invalid private node ticket")?;
        ensure!(
            id.operator_pin() == self.operator_pin()
                && id.id.name == name
                && id.local_id == p.id
                && digest(&id.id.cert) == p.pin
                && id.id.peers[name] == p.addr
                && id.id.project == self.id.project,
            "Ticket no longer matches this node"
        );
        Ok(serde_json::to_vec(&id.id)?)
    }

    pub fn invite_peers(&self, peers: &BTreeMap<String, SocketAddr>) -> Result<Additions> {
        let dir = self
            .cache
            .as_ref()
            .context("operator credential required")?
            .parent()
            .unwrap();
        let base = self.directory();
        base.check_peers(peers)?;
        let mut invitations = Additions::new();
        for n in peers.keys().filter(|n| !base.members.contains_key(*n)) {
            let mut seed = (*base).clone();
            seed.serial += invitations.len() as u64 + 1;
            let path = dir.join(format!("{n}.{}.locker-ticket", seed.serial));
            let peer = if path.try_exists()? {
                let prior = Self::load(&path, false)?;
                ensure!(
                    prior.id.name == *n
                        && prior.local_id == seed.serial
                        && prior.id.pins["operator"] == self.id.pins["operator"]
                        && prior.directory().epoch == base.epoch
                        && prior.id.peers[n] == peers[n],
                    "stale invitation at {}. Move it aside and retry",
                    path.display()
                );
                prior.directory().members[n].clone()
            } else {
                let mut issuer = CertificateParams::new(vec![])?;
                issuer.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
                issuer.distinguished_name.push(
                    rcgen::DnType::CommonName,
                    format!("Locker peer {}", seed.serial),
                );
                let signing = KeyPair::generate()?;
                let ca = rcgen::CertifiedIssuer::self_signed(issuer, signing)?;
                let leaf = KeyPair::generate()?;
                let mut params = CertificateParams::new(vec!["node.locker".into()])?;
                params
                    .distinguished_name
                    .push(rcgen::DnType::CommonName, n.as_str());
                let cert = params.signed_by(&leaf, &ca)?.der().to_vec();
                let peer = Peer {
                    id: seed.serial,
                    addr: peers[n],
                    pin: digest(&cert),
                    ca: ca.der().to_vec(),
                    voter: false,
                };
                seed.members.insert(n.clone(), peer.clone());
                let mut pins: BTreeMap<_, _> = seed
                    .members
                    .iter()
                    .map(|(n, p)| (n.clone(), p.pin.clone()))
                    .collect();
                pins.insert("operator".into(), self.id.pins["operator"].clone());
                let ticket = Identity {
                    name: n.clone(),
                    project: self.id.project.clone(),
                    peers: seed.addresses(),
                    pins,
                    ca: self.id.ca.clone(),
                    cert,
                    key: leaf.serialize_der(),
                    seed: Some(seed),
                };
                private_file(&path, &serde_json::to_vec(&ticket)?)?;
                peer
            };
            eprintln!("Private ticket for {n}  {}", path.display());
            invitations.insert(n.clone(), peer);
        }
        Ok(invitations)
    }
    pub fn identify(&self, chain: Option<&[CertificateDer<'_>]>) -> Result<String> {
        let pin = digest(
            chain
                .and_then(|c| c.first())
                .context("no peer certificate")?
                .as_ref(),
        );
        if self.id.pins["operator"] == pin {
            return Ok("operator".into());
        }
        self.directory()
            .members
            .iter()
            .find_map(|(k, p)| (p.pin == pin).then(|| k.clone()))
            .context("unknown peer")
    }
    // Only operators have the input secret. Replication peers see ciphertext.
    pub fn certificate_key(&self) -> Result<ring::aead::LessSafeKey> {
        use ring::{aead, hkdf};
        ensure!(self.id.name == "operator", "expected a gateway operator");
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, self.id.project.as_bytes());
        let prk = salt.extract(&self.id.key);
        let material = prk
            .expand(&[b"Locker ingress bundle v1"], &aead::AES_256_GCM)
            .map_err(|_| anyhow::anyhow!("certificate key unavailable"))?;
        Ok(aead::LessSafeKey::new(material.into()))
    }
    pub async fn connect_gateway(&self, addr: SocketAddr) -> Result<client::TlsStream<TcpStream>> {
        let client = self.channel.read().unwrap().client.clone();
        let stream = TcpStream::connect(addr).await?;
        stream.set_nodelay(true)?;
        let tls = client
            .connect(ServerName::try_from("node.locker")?, stream)
            .await?;
        ensure!(
            self.identify(tls.get_ref().1.peer_certificates())? == "operator",
            "not a gateway"
        );
        Ok(tls)
    }
    pub async fn connect(&self, name: &str) -> Result<client::TlsStream<TcpStream>> {
        let (mut addr, client) = {
            let ch = self.channel.read().unwrap();
            (
                ch.roster.members.get(name).context("unknown peer")?.addr,
                ch.client.clone(),
            )
        };
        if let Some(ip) = self.gateway {
            addr.set_ip(ip);
        }
        let stream = TcpStream::connect(addr).await?;
        stream.set_nodelay(true)?;
        let tls = client
            .connect(ServerName::try_from("node.locker")?, stream)
            .await?;
        ensure!(
            self.identify(tls.get_ref().1.peer_certificates())? == name,
            "wrong peer identity"
        );
        Ok(tls)
    }
}

//! Opt-in test with Pebble, real Raft, shared HTTP-01 and two TLS terminators.
//! Only the workload health reports are simulated.
use super::*;
use locker_core::ingress::{Ingress, Tls};
use rustls::pki_types::{CertificateDer, ServerName, pem::PemObject};
use std::{
    net::SocketAddr,
    process::{Child, Command, Stdio},
    sync::OnceLock,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    runtime::Runtime,
    time::sleep,
};
use ureq::tls::{Certificate, RootCerts};

const HOST: &str = "desk.locker.example.org";
const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;
const NIGHT: &str = include_str!("../../../../examples/night-shift/locker.toml");
static AUTHORITY: OnceLock<(SocketAddr, RootCerts)> = OnceLock::new();

// The test binary has no fallback to a public directory. No environment
// variable or configuration option can replace the CA in a release build.
pub(in crate::cluster::fleet) fn endpoint(
    mode: Tls,
    names: &BTreeSet<String>,
) -> Result<(String, RootCerts)> {
    ensure!(
        mode == Tls::Staging && names == &BTreeSet::from([HOST.into()]),
        "unexpected test scope"
    );
    let (addr, roots) = AUTHORITY.get().context("local CA not running")?;
    ensure!(addr.ip().is_loopback(), "expected loopback CA");
    Ok((format!("https://{addr}/dir"), roots.clone()))
}

struct Service(Child);
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn service(program: &str, args: &[&str], cwd: &Path) -> Result<Service> {
    let mut command = Command::new(program);
    // Do not inherit any validation bypasses, proxies or extra listeners.
    for (key, _) in std::env::vars_os() {
        let k = key.to_string_lossy().to_ascii_uppercase();
        if k.starts_with("PEBBLE_") || k.ends_with("_PROXY") {
            command.env_remove(key);
        }
    }
    Ok(Service(
        command
            .args(args)
            .current_dir(cwd)
            .env("PEBBLE_VA_NOSLEEP", "1")
            .env("PEBBLE_AUTHZREUSE", "0")
            .env("PEBBLE_WFE_NONCEREJECT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("put {program} on PATH"))?,
    ))
}

fn socket() -> Result<SocketAddr> {
    Ok(std::net::TcpListener::bind((LOCAL, 0))?.local_addr()?)
}

#[expect(deprecated, reason = "match the ingress provider")]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn authority(dir: &Path, http: u16) -> Result<(Service, Service, tokio_rustls::TlsConnector)> {
    let api = socket()?;
    let management = socket()?;
    let dns = socket()?.to_string();
    let dns_admin = socket()?.to_string();
    let key = rcgen::KeyPair::generate()?;
    let cert = rcgen::CertificateParams::new(vec![LOCAL.to_string()])?
        .self_signed(&key)?
        .pem();
    fs::write(dir.join("api.pem"), &cert)?;
    fs::write(dir.join("api.key"), key.serialize_pem())?;
    let config = serde_json::json!({"pebble": {
        "listenAddress": api,
        "managementListenAddress": management,
        "httpPort": http, "certificate": "api.pem", "privateKey": "api.key",
        "keyAlgorithm": "ecdsa",
        "profiles": {"default": {"description": "Locker", "validityPeriod": 36}}
    }});
    fs::write(dir.join("pebble.json"), serde_json::to_vec(&config)?)?;
    // Only DNS. Locker must answer every HTTP challenge itself.
    let resolver = service(
        "pebble-challtestsrv",
        &[
            "-dnsserver",
            &dns,
            "-management",
            &dns_admin,
            "-defaultIPv6=",
            "-http01=",
            "-https01=",
            "-tlsalpn01=",
            "-doh=",
        ],
        dir,
    )?;
    let mut server = service(
        "pebble",
        &["-config", "pebble.json", "-dnsserver", &dns],
        dir,
    )?;
    let roots = RootCerts::new_with_certs(&[Certificate::from_pem(cert.as_bytes())?]);
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .unversioned_rustls_crypto_provider(provider())
                .root_certs(roots.clone())
                .build(),
        )
        .proxy(None)
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(2)))
        .build()
        .into();
    let url = format!("https://{management}/roots/0");
    let deadline = Instant::now() + Duration::from_secs(10);
    let root = loop {
        match agent.get(&url).call() {
            Ok(mut r) => break r.body_mut().read_to_vec()?,
            Err(e) => {
                ensure!(
                    Instant::now() < deadline && server.0.try_wait()?.is_none(),
                    "Pebble startup: {e}"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    };
    let mut store = rustls::RootCertStore::empty();
    store.add(CertificateDer::from_pem_slice(&root)?)?;
    let client = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_root_certificates(store)
        .with_no_client_auth();
    AUTHORITY
        .set((api, roots))
        .map_err(|_| anyhow::anyhow!("duplicate test CA"))?;
    Ok((
        resolver,
        server,
        tokio_rustls::TlsConnector::from(Arc::new(client)),
    ))
}

async fn voters(dir: &Path) -> Result<(Vec<Member>, PathBuf, Arc<Transport>)> {
    let mut deployment = deployment(&NIGHT.replace("desk.localhost", HOST).replace(
        "tls = \"local\"",
        "tls = \"staging\"\naccept_acme_terms = true",
    ));
    deployment.bundle.files.insert(
        "desk.py".into(),
        include_str!("../../../../examples/night-shift/desk.py").into(),
    );
    let mut listeners = BTreeMap::new();
    for (name, addr) in &mut deployment.cluster.peers {
        let listener = TcpListener::bind((LOCAL, 0)).await?;
        *addr = listener.local_addr()?;
        listeners.insert(name.clone(), listener);
    }
    let ingress = deployment.cluster.ingress.as_mut().unwrap();
    ingress.http = Some(socket()?);
    ingress.https = Some(socket()?);
    for addr in ingress.gateways.values_mut() {
        *addr = socket()?;
    }
    let keys = dir.join("keys");
    identity::create(&keys, "relay", &deployment.cluster)?;
    let path = keys.join("operator.locker-id");
    let operator = Transport::open(&path, true, None)?;
    let nodes: Vec<_> = listeners
        .into_iter()
        .map(|(name, listener)| {
            simulated_node(dir, &name, &format!("{name}.locker-ticket"), listener)
        })
        .collect();
    eventually(|| {
        nodes.iter().all(|n| {
            let state = n.state.read().unwrap();
            state.leader.is_some() && state.capacities().len() == 3
        })
    })
    .await;
    resize(&operator, deployment, "night").await;
    eventually(|| {
        nodes
            .iter()
            .all(|n| n.state.read().unwrap().world.active.is_some())
    })
    .await;
    Ok((nodes, path, operator))
}

// One runtime per gateway so dropping the issuer closes its sockets and
// cancels its renewal task. The front listener forwards raw streams.
fn launch(file: &Path, member: Option<&str>) -> Result<(Runtime, Ingress)> {
    let rt = runtime()?;
    let config = rt.block_on(async {
        let t = Transport::open(file, true, None)?;
        let mut initial = contact(&t, &Request::Status, &mut None).await?;
        let Reply::Status {
            ingress: Some(plan),
            ..
        } = &mut initial
        else {
            bail!("no ingress");
        };
        if member.is_some() {
            // Separate hosts can bind the same ports. Here the mesh uses
            // the enrolled private sockets, avoiding SO_REUSEPORT on Windows.
            plan.config.http = Some((LOCAL, 0).into());
            plan.config.https = Some((LOCAL, 0).into());
        }
        let config = plan.config.clone();
        gateway::start(t, &config, initial, file, member.map(str::to_owned)).await?;
        Ok::<_, anyhow::Error>(config)
    })?;
    Ok((rt, config))
}

async fn probe(client: &tokio_rustls::TlsConnector, addr: SocketAddr) -> Result<(String, String)> {
    let socket = TcpStream::connect(addr).await?;
    let mut tls = client.connect(ServerName::try_from(HOST)?, socket).await?;
    let leaf = digest(&tls.get_ref().1.peer_certificates().unwrap()[0]);
    // A mismatched authority exercises real SNI, TLS and gateway dispatch
    // without forwarding an HTTP request to a synthetic worker.
    let request = "GET / HTTP/1.1\r\nHost: wrong.locker.test\r\nConnection: close\r\n\r\n";
    tls.write_all(request.as_bytes()).await?;
    let mut data = String::new();
    tls.read_to_string(&mut data).await?;
    ensure!(data.starts_with("HTTP/1.1 421 "), "wrong host not rejected");
    let name = data
        .lines()
        .find_map(|line| line.strip_prefix("x-locker-gateway: "))
        .context("missing gateway header")?;
    Ok((name.into(), leaf))
}

async fn observe(
    client: &tokio_rustls::TlsConnector,
    addr: SocketAddr,
    expected: &[&str],
    old: Option<&str>,
) -> Result<String> {
    let mut served = BTreeMap::new();
    let mut requests = 0;
    let mut saw_old = false;
    let start = Instant::now();
    loop {
        let (gateway, leaf) =
            tokio::time::timeout(Duration::from_secs(3), probe(client, addr)).await??;
        requests += 1;
        ensure!(
            expected.contains(&gateway.as_str()),
            "unexpected gateway {gateway}"
        );
        if Some(leaf.as_str()) == old {
            saw_old = true;
        } else {
            ensure!(
                old.is_none() || saw_old,
                "survivor never served the prior certificate"
            );
            served.insert(gateway, leaf.clone());
            if served.len() == expected.len() {
                ensure!(served.values().all(|v| *v == leaf), "different leaves");
                eprintln!(
                    "verified {requests} TLS connections via {expected:?} in {:?}",
                    start.elapsed()
                );
                return Ok(leaf);
            }
        }
        ensure!(
            start.elapsed() < Duration::from_secs(40),
            "renewal or gateway timeout"
        );
        sleep(Duration::from_millis(150)).await;
    }
}

#[test]
#[ignore = "requires pebble and pebble-challtestsrv v2.10.3 on PATH"]
fn shared_http01_renews_after_issuer_loss() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let rt = runtime()?;
    let (_nodes, file, operator) = rt.block_on(voters(dir.path()))?;
    let (_front, config) = launch(&file, None)?;
    let https = config.https.unwrap();
    let (dns, ca, client) = authority(dir.path(), config.http.unwrap().port())?;
    let mut workers = BTreeMap::new();
    let members = ["north", "south"];
    for name in members {
        workers.insert(name, launch(&file, Some(name))?.0);
    }
    let certificate = || rt.block_on(coordination::certificate(&operator));
    let start = Instant::now();
    loop {
        let cert = certificate()?;
        if cert.generation == 1 {
            ensure!(cert.challenges.is_empty(), "challenge remained active");
            break;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(20),
            "initial issuance timeout"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    // Wait for both 500ms sync loops to adopt the Raft commit.
    std::thread::sleep(Duration::from_secs(1));
    let first = rt.block_on(observe(&client, https, &members, None))?;
    let account = |name: &str| {
        file.with_extension("ingress")
            .join(name)
            .join("Staging-account.json")
    };
    let (issuer, survivor) = if account("north").exists() {
        ("north", "south")
    } else {
        ("south", "north")
    };
    ensure!(!account(survivor).exists(), "two issuers");
    let original = fs::read(account(issuer))?;
    drop(workers.remove(issuer));
    eprintln!("stopped {issuer} before automatic renewal");
    let renewed = rt.block_on(observe(&client, https, &[survivor], Some(&first)))?;
    ensure!(
        fs::read(account(survivor))? == original,
        "account not recovered"
    );
    workers.insert(issuer, launch(&file, Some(issuer))?.0);
    std::thread::sleep(Duration::from_secs(1));
    let restored = rt.block_on(observe(&client, https, &members, None))?;
    ensure!(restored == renewed, "rejoin changed the certificate");
    // No live gateway or issuing CA remains. New runtimes can only
    // recover the shared leaf and key from the committed encrypted bundle.
    drop(ca);
    drop(dns);
    workers.clear();
    for name in members {
        workers.insert(name, launch(&file, Some(name))?.0);
    }
    std::thread::sleep(Duration::from_secs(1));
    let offline = rt.block_on(observe(&client, https, &members, None))?;
    ensure!(offline == renewed, "offline restart lost the shared leaf");
    eprintln!("both gateways recovered with the issuer offline");
    let cert = certificate()?;
    ensure!(
        cert.generation == 2 && cert.challenges.is_empty(),
        "unexpected final state"
    );
    Ok(())
}

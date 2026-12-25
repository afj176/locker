//! Exercise the actual HTTP adapter and ACME client against a loopback
//! authority. The fixture signs only this test's ephemeral certificate request.
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};

#[test]
fn loopback_http01_order_installs_issued_chain() {
    crate::cluster::fleet::runtime()
        .unwrap()
        .block_on(exercise());
}

async fn exercise() {
    let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = server.local_addr().unwrap();
    let keys = Keys::default();
    let probe = keys.clone();
    let signed = Arc::new(RwLock::new(String::new()));
    let mock = tokio::spawn(async move {
        while let Ok((stream, _)) = server.accept().await {
            let probe = probe.clone();
            let signed = signed.clone();
            tokio::spawn(async move {
                let router = service_fn(move |req: HttpRequest<Incoming>| {
                    let probe = probe.clone();
                    let signed = signed.clone();
                    async move { answer(req, addr, probe, signed).await }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), router)
                    .await;
            });
        }
    });
    let agent = ureq::Agent::config_builder()
        .proxy(None)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(3)))
        .build()
        .into();
    let (account, _) = Account::builder_with_http(Box::new(Client(agent)))
        .create(
            &NewAccount {
                contact: &[],
                terms_of_service_agreed: true,
                only_return_existing: false,
            },
            format!("http://{addr}/directory"),
            None,
        )
        .await
        .unwrap();
    let names = BTreeSet::from(["desk.example.org".to_owned()]);
    let material = timeout(
        Duration::from_secs(10),
        order(&account, &names, &keys, None),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(material.prepare(&names).unwrap().renew > now());
    mock.abort();
}

async fn answer(
    req: HttpRequest<Incoming>,
    addr: SocketAddr,
    probe: Keys,
    signed: Arc<RwLock<String>>,
) -> Result<Response<Full<Bytes>>, std::convert::Infallible> {
    let url = |p: &str| format!("http://{addr}/{p}");
    let challenge = json!({
        "type": "http-01", "token": "ticket", "status": "pending", "url": url("challenge")
    });
    let state = |s: &str| {
        json!({
            "status": s, "finalize": url("finalize"), "authorizations": [url("auth")],
            "certificate": url("chain")
        })
    };
    let mut reply = Response::builder().header("replay-nonce", "bG9ja2Vy");
    let body = match req.uri().path() {
        "/directory" => json!({
            "newNonce": url("nonce"), "newAccount": url("accounts"), "newOrder": url("orders")
        })
        .to_string(),
        "/nonce" => String::new(),
        "/accounts" => {
            reply = reply.status(201).header("location", url("account"));
            "{}".to_owned()
        }
        "/orders" => {
            reply = reply.status(201).header("location", url("order"));
            state("pending").to_string()
        }
        "/auth" => json!({
            "status": "pending", "identifier": {"type":"dns","value":"desk.example.org"},
            "challenges": [challenge]
        })
        .to_string(),
        "/challenge" => {
            let token = probe.challenge("desk.example.org", "ticket").unwrap();
            assert!(token.starts_with("ticket."));
            assert!(probe.challenge("other.example.org", "ticket").is_none());
            challenge.to_string()
        }
        "/order" => {
            let ready = signed.read().unwrap().is_empty();
            state(if ready { "ready" } else { "valid" }).to_string()
        }
        "/finalize" => {
            let bytes = req.into_body().collect().await.unwrap().to_bytes();
            let jose: Value = serde_json::from_slice(&bytes).unwrap();
            let payload = URL_SAFE_NO_PAD
                .decode(jose["payload"].as_str().unwrap())
                .unwrap();
            let body: Value = serde_json::from_slice(&payload).unwrap();
            let csr = URL_SAFE_NO_PAD
                .decode(body["csr"].as_str().unwrap())
                .unwrap();
            let mut request =
                rcgen::CertificateSigningRequestParams::from_der(&csr.into()).unwrap();
            let mut ca = CertificateParams::new(Vec::new()).unwrap();
            ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            let issuer =
                rcgen::CertifiedIssuer::self_signed(ca, KeyPair::generate().unwrap()).unwrap();
            request.params.not_after = OffsetDateTime::now_utc() + time::Duration::days(30);
            request.params.not_before = OffsetDateTime::now_utc() - time::Duration::minutes(1);
            *signed.write().unwrap() = request.signed_by(&issuer).unwrap().pem() + &issuer.pem();
            state("valid").to_string()
        }
        "/chain" => signed.read().unwrap().clone(),
        _ => panic!("unexpected ACME request"),
    };
    Ok(reply.body(Full::new(Bytes::from(body))).unwrap())
}

use super::*;
use http_body_util::BodyExt;
use instant_acme::{
    Account, AuthorizationStatus, BodyWrapper, BytesResponse, ChallengeType, Error, HttpClient,
    Identifier, NewAccount, NewOrder, OrderStatus, RetryPolicy,
};

// Reuse Locker's HTTPS transport and embedded roots on minimal guests.
struct Client(ureq::Agent);
impl HttpClient for Client {
    fn request(
        &self,
        req: HttpRequest<BodyWrapper<Bytes>>,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<BytesResponse, Error>> + Send>> {
        let agent = self.0.clone();
        Box::pin(async move {
            let (head, body) = req.into_parts();
            let bytes = body.collect().await.unwrap().to_bytes();
            tokio::task::spawn_blocking(move || {
                let request = HttpRequest::from_parts(head, bytes.as_ref());
                let (head, mut body) = agent
                    .run(request)
                    .map_err(|e| Error::Other(Box::new(e)))?
                    .into_parts();
                let bytes = body
                    .with_config()
                    .limit(1024 * 1024)
                    .read_to_vec()
                    .map_err(|e| Error::Other(Box::new(e)))?;
                Ok(BytesResponse::from(Response::from_parts(
                    head,
                    Full::new(Bytes::from(bytes)),
                )))
            })
            .await
            .map_err(|e| Error::Other(Box::new(e)))?
        })
    }
}

pub(super) async fn issue(
    dir: &Path,
    names: &BTreeSet<String>,
    mode: Tls,
    keys: &Keys,
    lease: Option<(&Transport, &str)>,
) -> Result<Material> {
    #[cfg(not(test))]
    let directory = match mode {
        Tls::Staging => instant_acme::LetsEncrypt::Staging,
        Tls::LetsEncrypt => instant_acme::LetsEncrypt::Production,
        Tls::Local => bail!("local certificates do not use ACME"),
    }
    .url()
    .to_owned();
    let path = dir.join(format!("{mode:?}-account.json"));
    let tls = ureq::tls::TlsConfig::builder().unversioned_rustls_crypto_provider(provider());
    let agent = ureq::Agent::config_builder();
    #[cfg(test)]
    let (directory, tls, agent) = {
        let (url, roots) = crate::cluster::fleet::tests::pebble::endpoint(mode, names)?;
        (url, tls.root_certs(roots), agent.proxy(None))
    };
    let agent = agent
        .tls_config(tls.build())
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(25)))
        .build()
        .into();
    let builder = Account::builder_with_http(Box::new(Client(agent)));
    let account = if path.try_exists()? {
        builder
            .from_credentials(serde_json::from_slice(&fs::read(path)?)?)
            .await?
    } else {
        let (account, credentials) = builder
            .create(
                &NewAccount {
                    contact: &[],
                    terms_of_service_agreed: true,
                    only_return_existing: false,
                },
                directory,
                None,
            )
            .await?;
        save(&path, &serde_json::to_vec(&credentials)?)?;
        account
    };
    order(&account, names, keys, lease).await
}

async fn order(
    account: &Account,
    names: &BTreeSet<String>,
    keys: &Keys,
    lease: Option<(&Transport, &str)>,
) -> Result<Material> {
    let identifiers: Vec<_> = names.iter().cloned().map(Identifier::Dns).collect();
    let mut order = account.new_order(&NewOrder::new(&identifiers)).await?;
    let mut authorizations = order.authorizations();
    while let Some(result) = authorizations.next().await {
        let mut auth = result?;
        match auth.status {
            AuthorizationStatus::Valid => continue,
            AuthorizationStatus::Pending => {}
            s => bail!("authorization failed {s:?}"),
        }
        let mut challenge = auth
            .challenge(ChallengeType::Http01)
            .context("HTTP-01 challenge unavailable")?;
        let host = challenge.identifier().to_string();
        ensure!(names.contains(&host), "unexpected certificate domain");
        let answer = challenge.key_authorization().as_str().to_owned();
        let token = challenge.token.clone();
        if let Some((t, owner)) = lease {
            let action = coordination::Action::Challenge {
                owner: owner.to_owned(),
                host,
                token,
                answer,
            };
            ensure!(
                coordination::submit(t, action).await?,
                "certificate lease expired"
            );
        } else {
            keys.tokens.write().unwrap().insert((host, token), answer);
        }
        challenge.set_ready().await?;
    }
    ensure!(
        order.poll_ready(&RetryPolicy::default()).await? == OrderStatus::Ready,
        "order not ready"
    );
    let key = order.finalize().await?;
    let chain = order.poll_certificate(&RetryPolicy::default()).await?;
    Ok(Material { chain, key })
}

#[cfg(test)]
mod tests;

//! Pulling from a registry over verified HTTPS. The registry is the host in
//! the image's name, and it says where its tokens come from. Nothing inside an
//! image chooses either.
use crate::{
    Digest, MAX_METADATA, read_limited,
    reference::{HUB, Reference},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

const ACCEPT: &str = concat!(
    "application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, ",
    "application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json"
);

/// A sign-in kept for one registry. The secret is a password or, better, an
/// access token that can only read packages.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Login {
    pub username: String,
    pub secret: String,
}

impl Login {
    fn basic(&self) -> String {
        format!(
            "Basic {}",
            base64(format!("{}:{}", self.username, self.secret).as_bytes())
        )
    }
}

fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, byte)| n | u32::from(*byte) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                TABLE[(n >> (18 - 6 * i)) as usize & 63] as char
            } else {
                '='
            });
        }
    }
    out
}

/// Sign-ins live beside the image cache, readable by this account only. A
/// container cannot see them: its files are the image and the project's mounts.
fn logins_file() -> Result<PathBuf> {
    Ok(crate::cache_root()?
        .parent()
        .context("missing Locker directory")?
        .join("registries.json"))
}

pub fn logins() -> Result<BTreeMap<String, Login>> {
    let path = logins_file()?;
    let file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e).with_context(|| format!("opening {}", path.display())),
    };
    ensure!(
        file.metadata()?.permissions().mode() & 0o077 == 0,
        "{} is readable by other accounts. Remove it and sign in again",
        path.display()
    );
    serde_json::from_slice(&read_limited(file, 1 << 20)?)
        .with_context(|| format!("reading {}", path.display()))
}

/// Keep or forget the sign-in for one registry.
pub fn remember(registry: &str, login: Option<Login>) -> Result<bool> {
    let mut all = logins()?;
    let known = match login {
        Some(login) => all.insert(registry.to_owned(), login).is_some(),
        None => all.remove(registry).is_some(),
    };
    let path = logins_file()?;
    let dir = path.parent().context("missing Locker directory")?;
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(dir)?;
    // Written whole under another name, so a reader never sees half a file.
    let partial = path.with_extension("json.new");
    let _ = fs::remove_file(&partial);
    let mut file = fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&partial)?;
    file.write_all(&serde_json::to_vec_pretty(&all)?)?;
    file.sync_all()?;
    fs::rename(partial, path)?;
    Ok(known)
}

/// How a registry asks to be asked, from its `WWW-Authenticate` header.
#[derive(Debug, PartialEq)]
enum Challenge {
    /// Fetch a token from `realm` for `service`, then send it as a bearer.
    Bearer { realm: String, service: String },
    /// Send the sign-in with every request.
    Basic,
}

fn challenge(header: &str) -> Option<Challenge> {
    let (scheme, rest) = header.trim().split_once(' ').unwrap_or((header.trim(), ""));
    if scheme.eq_ignore_ascii_case("basic") {
        return Some(Challenge::Basic);
    }
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    // key="value" pairs. A value may hold commas, as a scope list does.
    let mut fields = BTreeMap::new();
    let mut rest = rest.trim_start();
    while let Some((key, tail)) = rest.split_once('=') {
        let (value, tail) = match tail.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"')?,
            None => tail.split_once(',').unwrap_or((tail, "")),
        };
        fields.insert(key.trim().to_ascii_lowercase(), value.to_owned());
        rest = tail.trim_start_matches([',', ' ']);
    }
    Some(Challenge::Bearer {
        realm: fields.remove("realm")?,
        service: fields.remove("service").unwrap_or_default(),
    })
}

/// A query value, with everything outside the plain characters escaped.
fn query(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~:/".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub struct Registry {
    agent: ureq::Agent,
    registry: String,
    base: String,
    /// The `Authorization` value for this repository, if the registry wants one.
    authorization: Option<String>,
}

fn agent() -> ureq::Agent {
    #[expect(
        deprecated,
        reason = "ring is the compact musl provider here, without post-quantum TLS"
    )]
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .max_redirects(5)
        .redirect_auth_headers(ureq::config::RedirectAuthHeaders::Never)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .timeout_global(Some(Duration::from_secs(600)))
        .build()
        .into()
}

/// The host that answers for a registry's name.
fn endpoint(registry: &str) -> &str {
    if registry == HUB {
        "registry-1.docker.io"
    } else {
        registry
    }
}

/// Ask `registry` how it wants to be asked. Docker Hub's answer is fixed here,
/// as it always was. `None`: it serves without a sign-in.
fn ask(agent: &ureq::Agent, registry: &str) -> Result<Option<Challenge>> {
    if registry == HUB {
        return Ok(Some(Challenge::Bearer {
            realm: "https://auth.docker.io/token".into(),
            service: "registry.docker.io".into(),
        }));
    }
    let response = agent
        .get(format!("https://{}/v2/", endpoint(registry)))
        .config()
        .http_status_as_error(false)
        .build()
        .call()
        .with_context(|| format!("contacting {registry}"))?;
    if response.status() != 401 {
        ensure!(
            response.status().is_success(),
            "{registry} is not an image registry (HTTP {})",
            response.status().as_u16()
        );
        return Ok(None);
    }
    let header = response
        .headers()
        .get("www-authenticate")
        .and_then(|value| value.to_str().ok())
        .with_context(|| format!("{registry} did not say how to sign in"))?;
    Ok(Some(challenge(header).with_context(|| {
        format!("{registry} asks for a sign-in Locker does not know")
    })?))
}

/// A token from the registry's token service, with the sign-in if there is
/// one: to pull from `repo`, or with no repository to check the sign-in itself.
fn token(
    agent: &ureq::Agent,
    registry: &str,
    realm: &str,
    service: &str,
    repo: Option<&str>,
    login: Option<&Login>,
) -> Result<String> {
    let mut url = format!(
        "{realm}{}service={}",
        if realm.contains('?') { '&' } else { '?' },
        query(service)
    );
    if let Some(repo) = repo {
        url.push_str(&format!(
            "&scope={}",
            query(&format!("repository:{repo}:pull"))
        ));
    }
    let mut request = agent.get(&url).config().http_status_as_error(false).build();
    if let Some(login) = login {
        request = request.header("Authorization", login.basic());
    }
    let response = request
        .call()
        .with_context(|| format!("requesting a pull token for {registry}"))?;
    let status = response.status();
    if status == 401 || status == 403 {
        // A registry answers the same for a missing image and a private one.
        match (login, repo) {
            (Some(login), Some(repo)) => bail!(
                "{registry} refused {} for {repo}. Check the image name and what the token may read, or run locker login {registry} again",
                login.username
            ),
            (Some(login), None) => {
                bail!("{registry} refused the sign-in for {}", login.username)
            }
            (None, _) => {
                bail!("not found, or private. For a private image, run locker login {registry}")
            }
        }
    }
    ensure!(
        status.is_success(),
        "{registry} token service answered HTTP {}",
        status.as_u16()
    );
    #[derive(Deserialize)]
    struct Token {
        token: Option<String>,
        access_token: Option<String>,
    }
    let token: Token =
        serde_json::from_slice(&read_limited(response.into_body().into_reader(), 65536)?)?;
    token
        .token
        .or(token.access_token)
        .filter(|token| !token.is_empty())
        .with_context(|| format!("{registry} returned no pull token"))
}

/// Check a sign-in against its registry before it is kept.
pub fn verify(registry: &str, login: &Login) -> Result<()> {
    let agent = agent();
    match ask(&agent, registry)? {
        Some(Challenge::Bearer { realm, service }) => {
            let token = token(&agent, registry, &realm, &service, None, Some(login))?;
            // The token must open the registry itself, as it will for a pull.
            let response = agent
                .get(format!("https://{}/v2/", endpoint(registry)))
                .header("Authorization", format!("Bearer {token}"))
                .config()
                .http_status_as_error(false)
                .build()
                .call()
                .with_context(|| format!("contacting {registry}"))?;
            ensure!(
                response.status() != 401 && response.status() != 403,
                "{registry} refused the sign-in for {}",
                login.username
            );
            Ok(())
        }
        Some(Challenge::Basic) => {
            let response = agent
                .get(format!("https://{}/v2/", endpoint(registry)))
                .header("Authorization", login.basic())
                .config()
                .http_status_as_error(false)
                .build()
                .call()
                .with_context(|| format!("contacting {registry}"))?;
            ensure!(
                response.status().is_success(),
                "{registry} refused the sign-in for {}",
                login.username
            );
            Ok(())
        }
        None => bail!("{registry} serves its images without a sign-in"),
    }
}

impl Registry {
    pub fn login(image: &Reference) -> Result<Self> {
        let agent = agent();
        let registry = image.registry.as_str();
        let login = logins()?.remove(registry);
        let authorization = match ask(&agent, registry)? {
            None => None,
            Some(Challenge::Basic) => Some(
                login
                    .with_context(|| {
                        format!("{registry} needs a sign-in. Run locker login {registry}")
                    })?
                    .basic(),
            ),
            Some(Challenge::Bearer { realm, service }) => {
                let token = token(
                    &agent,
                    registry,
                    &realm,
                    &service,
                    Some(&image.repo),
                    login.as_ref(),
                )?;
                Some(format!("Bearer {token}"))
            }
        };
        Ok(Self {
            agent,
            registry: registry.to_owned(),
            base: format!("https://{}/v2/{}", endpoint(registry), image.repo),
            authorization,
        })
    }

    fn get(&self, url: &str, accept: Option<&str>) -> Result<ureq::http::Response<ureq::Body>> {
        let mut request = self
            .agent
            .get(url)
            .config()
            .http_status_as_error(false)
            .build();
        if let Some(accept) = accept {
            request = request.header("Accept", accept);
        }
        if let Some(value) = &self.authorization {
            request = request.header("Authorization", value);
        }
        let response = request.call()?;
        let status = response.status();
        // A registry answers the same for a missing image and a private one.
        ensure!(
            status != 401 && status != 403,
            "not found, or private. For a private image, run locker login {}",
            self.registry
        );
        ensure!(status != 404, "not found in the registry");
        ensure!(
            status.is_success(),
            "registry answered HTTP {}",
            status.as_u16()
        );
        Ok(response)
    }

    pub fn manifest(&self, selector: &str) -> Result<(Digest, Vec<u8>)> {
        let url = format!("{}/manifests/{selector}", self.base);
        let response = self
            .get(&url, Some(ACCEPT))
            .with_context(|| format!("fetching manifest {selector}"))?;
        // The header is optional. The bytes identify themselves either way.
        let named = response
            .headers()
            .get("docker-content-digest")
            .map(|value| -> Result<Digest> {
                Digest::try_from(value.to_str()?.to_owned()).map_err(anyhow::Error::msg)
            })
            .transpose()?;
        let bytes = read_limited(response.into_body().into_reader(), MAX_METADATA)?;
        let digest = named.unwrap_or_else(|| Digest::of(&bytes));
        digest.verify(&bytes)?;
        Ok((digest, bytes))
    }

    pub fn blob(&self, digest: &Digest, size: u64) -> Result<impl Read + use<>> {
        let url = format!("{}/blobs/{digest}", self.base);
        let response = self
            .get(&url, None)
            .with_context(|| format!("downloading {digest}"))?;
        if let Some(value) = response.headers().get("content-length") {
            ensure!(
                value.to_str()?.parse::<u64>()? == size,
                "registry content length mismatch for {digest}"
            );
        }
        Ok(response.into_body().into_reader())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_challenges_registries_send() {
        let bearer = |realm: &str, service: &str| {
            Some(Challenge::Bearer {
                realm: realm.into(),
                service: service.into(),
            })
        };
        assert_eq!(
            challenge(
                r#"Bearer realm="https://ghcr.io/token",service="ghcr.io",scope="repository:user/image:pull""#
            ),
            bearer("https://ghcr.io/token", "ghcr.io")
        );
        // A scope list has commas inside its quotes.
        assert_eq!(
            challenge(
                r#"bearer scope="repository:a/b:pull,push", realm="https://gitlab.com/jwt/auth", service="container_registry""#
            ),
            bearer("https://gitlab.com/jwt/auth", "container_registry")
        );
        assert_eq!(
            challenge(r#"Bearer realm="https://quay.io/v2/auth""#),
            bearer("https://quay.io/v2/auth", "")
        );
        assert_eq!(
            challenge(r#"Basic realm="https://123.dkr.ecr.us-east-1.amazonaws.com/""#),
            Some(Challenge::Basic)
        );
        for unknown in [
            "Negotiate",
            "Bearer service=\"x\"",
            "Bearer realm=\"open",
            "",
        ] {
            assert_eq!(challenge(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn encodes_sign_ins_and_query_values() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("pat:s3cret/+", "cGF0OnMzY3JldC8r"),
        ] {
            assert_eq!(base64(plain.as_bytes()), encoded);
        }
        let login = Login {
            username: "pat".into(),
            secret: "s3cret".into(),
        };
        assert_eq!(login.basic(), "Basic cGF0OnMzY3JldA==");
        assert_eq!(query("repository:org/app:pull"), "repository:org/app:pull");
        assert_eq!(query("Docker registry&x=1"), "Docker%20registry%26x%3D1");
    }
}

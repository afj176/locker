//! Docker Hub's anonymous pull flow. Do not accept registry or token URLs from image data.
use crate::{Digest, MAX_METADATA, read_limited, reference::Reference};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{io::Read, sync::Arc, time::Duration};

const ACCEPT: &str = concat!(
    "application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, ",
    "application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json"
);
pub struct Hub {
    agent: ureq::Agent,
    base: String,
    token: String,
}

impl Hub {
    pub fn login(image: &Reference) -> Result<Self> {
        #[expect(
            deprecated,
            reason = "ring is the compact musl provider here, without post-quantum TLS"
        )]
        let tls = ureq::tls::TlsConfig::builder()
            .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .https_only(true)
            .max_redirects(5)
            .redirect_auth_headers(ureq::config::RedirectAuthHeaders::Never)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_per_read(Some(Duration::from_secs(60)))
            .timeout_global(Some(Duration::from_secs(600)))
            .build()
            .into();
        let url = format!(
            "https://auth.docker.io/token?service=registry.docker.io&scope=repository:{}:pull",
            image.repo
        );
        #[derive(Deserialize)]
        struct Token {
            token: String,
        }
        let response = agent
            .get(&url)
            .call()
            .context("requesting an anonymous Docker Hub pull token")?;
        let token: Token =
            serde_json::from_slice(&read_limited(response.into_body().into_reader(), 65536)?)?;
        Ok(Self {
            agent,
            base: format!("https://registry-1.docker.io/v2/{}", image.repo),
            token: token.token,
        })
    }

    pub fn manifest(&self, selector: &str) -> Result<(Digest, Vec<u8>)> {
        let url = format!("{}/manifests/{selector}", self.base);
        let response = self
            .agent
            .get(&url)
            .header("Accept", ACCEPT)
            .header("Authorization", format!("Bearer {}", self.token))
            .call()
            .with_context(|| format!("fetching manifest {selector}"))?;
        let digest = Digest::try_from(
            response
                .headers()
                .get("docker-content-digest")
                .context("registry omitted Docker-Content-Digest")?
                .to_str()?
                .to_owned(),
        )
        .map_err(anyhow::Error::msg)?;
        let bytes = read_limited(response.into_body().into_reader(), MAX_METADATA)?;
        digest.verify(&bytes)?;
        Ok((digest, bytes))
    }

    pub fn blob(&self, digest: &Digest, size: u64) -> Result<impl Read + use<>> {
        let url = format!("{}/blobs/{digest}", self.base);
        let response = self
            .agent
            .get(&url)
            .header("Authorization", format!("Bearer {}", self.token))
            .call()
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

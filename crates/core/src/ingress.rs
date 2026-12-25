//! Public route policy. Credentials and private key material never enter a workload.
use super::Project;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Tls {
    #[default]
    Local,
    Staging,
    LetsEncrypt,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Ingress {
    /// Private authenticated endpoints. Public sockets stay on http and https.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub gateways: BTreeMap<String, SocketAddr>,
    pub http: Option<SocketAddr>,
    pub https: Option<SocketAddr>,
    #[serde(default)]
    pub tls: Tls,
    /// Increment to request a fresh shared leaf before scheduled renewal.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tls_revision: u32,
    #[serde(default)]
    pub accept_acme_terms: bool,
    #[serde(default)]
    pub redirect_https: bool,
    pub routes: Vec<Route>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub host: String,
    #[serde(default = "root")]
    pub path: String,
    pub service: String,
    pub canary: Option<String>,
    #[serde(default)]
    pub canary_percent: u8,
    pub rate_per_second: Option<u32>,
    pub burst: Option<u32>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn root() -> String {
    "/".into()
}

pub fn hostname(host: &str) -> bool {
    host.len() <= 253
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        && host
            .rsplit('.')
            .next()
            .is_some_and(|s| s.bytes().any(|b| b.is_ascii_lowercase()))
}

impl Ingress {
    pub fn hosts(&self) -> BTreeSet<String> {
        self.routes.iter().map(|r| r.host.clone()).collect()
    }

    pub fn validate(&self, project: &Project) -> Result<()> {
        let services = &project.workload().services;
        let mut ports: BTreeSet<_> = services
            .values()
            .flat_map(|s| s.ports.iter().map(|p| p.host))
            .collect();
        ensure!(
            self.http.is_some() || self.https.is_some(),
            "set an http or https socket address"
        );
        for addr in self.http.iter().chain(&self.https) {
            ensure!(
                addr.port() != 0 && ports.insert(addr.port()),
                "ingress requires distinct unused ports"
            );
        }
        if !self.gateways.is_empty() {
            ensure!(
                (2..=16).contains(&self.gateways.len()),
                "configure 2–16 named ingress gateways"
            );
            let mut addresses = BTreeSet::new();
            for (name, addr) in &self.gateways {
                ensure!(
                    crate::valid_name(name)
                        && addr.port() != 0
                        && !ports.contains(&addr.port())
                        && !addr.ip().is_multicast()
                        && !addr.ip().is_unspecified()
                        && addresses.insert(addr),
                    "gateway {name} needs a unique reachable endpoint on a private port"
                );
            }
        }
        ensure!(
            self.tls_revision == 0 || (self.https.is_some() && !self.gateways.is_empty()),
            "tls_revision requires shared HTTPS"
        );
        let both = self.http.is_some() && self.https.is_some();
        ensure!(
            !self.redirect_https || both,
            "redirect_https requires http and https"
        );
        ensure!(
            self.tls == Tls::Local || (both && self.accept_acme_terms),
            "ACME requires HTTP and HTTPS listeners and explicit accept_acme_terms"
        );
        ensure!(
            (1..=128).contains(&self.routes.len()) && self.hosts().len() <= 50,
            "expected 1–128 routes on up to 50 hosts"
        );
        let mut seen = BTreeSet::new();
        for r in &self.routes {
            ensure!(
                hostname(&r.host),
                "expected a lowercase DNS host without a port"
            );
            if self.tls != Tls::Local {
                ensure!(
                    r.host.contains('.')
                        && !matches!(
                            r.host.rsplit('.').next(),
                            Some("localhost" | "local" | "test" | "invalid" | "example")
                        ),
                    "ACME requires public domain names"
                );
            }
            ensure!(
                r.path == "/"
                    || (r.path.len() <= 512
                        && r.path.starts_with('/')
                        && r.path[1..].split('/').all(|p| !matches!(p, "" | "." | "..")
                            && p.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b)))),
                "use a canonical absolute route prefix without a trailing slash"
            );
            ensure!(seen.insert((&r.host, &r.path)), "duplicate host and path");
            ensure!(
                r.canary_percent <= 100
                    && (r.canary_percent == 0 || r.canary.is_some())
                    && r.canary.as_ref() != Some(&r.service),
                "invalid canary service or percentage"
            );
            ensure!(
                r.rate_per_second.is_some() || r.burst.is_none(),
                "burst requires rate_per_second"
            );
            for n in r.rate_per_second.iter().chain(&r.burst) {
                ensure!(
                    (1..=100_000).contains(n),
                    "rate and burst must be in 1..100000"
                );
            }
            for name in std::iter::once(&r.service).chain(&r.canary) {
                let s = services
                    .get(name)
                    .with_context(|| format!("unknown HTTP service {name}"))?;
                ensure!(
                    s.ports.len() == 1,
                    "HTTP service {name} needs one published port"
                );
                if r.canary.is_some() {
                    ensure!(
                        s.healthcheck.is_some() && s.volumes.is_empty(),
                        "canary releases require two stateless health-checked services"
                    );
                }
            }
        }
        Ok(())
    }
}

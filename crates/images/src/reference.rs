use crate::Digest;
use anyhow::{Result, ensure};

/// Docker Hub, under the name its images are cached by.
pub const HUB: &str = "docker.io";

pub struct Reference {
    /// The registry's host, with a port if it has one. [`HUB`] for Docker Hub.
    pub registry: String,
    pub repo: String,
    pub selector: String,
    pub pin: Option<Digest>,
}

/// A host name as it appears before the first `/` of an image name, in lower
/// case with an optional port. No address of this machine: a registry is
/// reached over verified HTTPS.
pub fn valid_registry(host: &str) -> bool {
    let (name, port) = host.split_once(':').unwrap_or((host, "443"));
    name.len() <= 253
        && name.contains('.')
        && port.parse::<u16>().is_ok_and(|port| port > 0)
        && name.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
        // An IP address has no name for a certificate to vouch for.
        && name.split('.').any(|label| label.bytes().any(|c| c.is_ascii_lowercase()))
}

/// The registry a name typed by a person means, for signing in and out.
pub fn registry(name: &str) -> Result<String> {
    let host = name.trim_end_matches('/');
    if matches!(host, HUB | "index.docker.io" | "registry-1.docker.io") {
        return Ok(HUB.into());
    }
    ensure!(
        valid_registry(host),
        "expected a registry host such as ghcr.io"
    );
    Ok(host.into())
}

impl Reference {
    pub fn parse(raw: &str) -> Result<Self> {
        // Docker's rule: the part before the first slash is a registry when it
        // has a dot or a port. Otherwise the whole name is a Docker Hub one.
        let (registry, raw) = match raw.split_once('/') {
            Some((first, rest)) if first.contains(['.', ':']) || first == "localhost" => {
                let host = registry(first).map_err(|_| {
                    anyhow::anyhow!(
                        "{first} is not a registry Locker can pull from. Use its host name, such as ghcr.io"
                    )
                })?;
                (host, rest)
            }
            _ => (HUB.to_owned(), raw),
        };
        let (repo, selector, pin) = if let Some((name, digest)) = raw.split_once('@') {
            let pin = Digest::try_from(digest.to_owned()).map_err(anyhow::Error::msg)?;
            (name, digest, Some(pin))
        } else {
            let (name, tag) = raw.rsplit_once(':').unwrap_or((raw, "latest"));
            ensure!(
                (1..=128).contains(&tag.len())
                    && !tag.starts_with(['.', '-'])
                    && tag
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c)),
                "invalid image tag"
            );
            (name, tag, None)
        };
        let repo = if registry == HUB && !repo.contains('/') {
            format!("library/{repo}")
        } else {
            repo.to_owned()
        };
        ensure!(repo.len() <= 255, "image name is too long");
        for part in repo.split('/') {
            ensure!(
                part.as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                    && part
                        .as_bytes()
                        .last()
                        .is_some_and(u8::is_ascii_alphanumeric)
                    && part.bytes().all(|c| c.is_ascii_lowercase()
                        || c.is_ascii_digit()
                        || b"_-.".contains(&c)),
                "invalid image repository name"
            );
        }
        Ok(Self {
            registry,
            repo,
            selector: selector.to_owned(),
            pin,
        })
    }
    pub fn name(&self) -> String {
        format!(
            "{}/{}{}{}",
            self.registry,
            self.repo,
            if self.pin.is_some() { "@" } else { ":" },
            self.selector
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_names_and_pins() {
        assert_eq!(
            Reference::parse("alpine").unwrap().name(),
            "docker.io/library/alpine:latest"
        );
        assert_eq!(
            Reference::parse("docker.io/foo/app:V1").unwrap().name(),
            "docker.io/foo/app:V1"
        );
        // Every spelling of Docker Hub is cached under one name.
        for hub in ["index.docker.io/redis:8", "registry-1.docker.io/redis:8"] {
            assert_eq!(
                Reference::parse(hub).unwrap().name(),
                "docker.io/library/redis:8"
            );
        }
        let pin = Digest::of(b"test");
        assert_eq!(
            Reference::parse(&format!("busybox@{pin}")).unwrap().pin,
            Some(pin)
        );
        for invalid in [
            "",
            "bad/../obj",
            "a?scope=other",
            "a:b:c",
            "test:",
            "x@sha256:abc",
            "x@y",
            "/name",
            "user//repo",
        ] {
            assert!(Reference::parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn other_registries_keep_their_host_and_the_whole_repository() {
        for (given, registry, repo, name) in [
            (
                "ghcr.io/org/app:1.2",
                "ghcr.io",
                "org/app",
                "ghcr.io/org/app:1.2",
            ),
            (
                "quay.io/prometheus/node-exporter",
                "quay.io",
                "prometheus/node-exporter",
                "quay.io/prometheus/node-exporter:latest",
            ),
            // No library/ outside Docker Hub, and a port is not a tag.
            (
                "registry.example.com:5000/tool",
                "registry.example.com:5000",
                "tool",
                "registry.example.com:5000/tool:latest",
            ),
            (
                "mcr.microsoft.com/dotnet/runtime:9.0",
                "mcr.microsoft.com",
                "dotnet/runtime",
                "mcr.microsoft.com/dotnet/runtime:9.0",
            ),
        ] {
            let image = Reference::parse(given).unwrap();
            assert_eq!(
                (image.registry.as_str(), image.repo.as_str(), image.name()),
                (registry, repo, name.to_owned())
            );
        }
        let pin = Digest::of(b"test");
        let pinned = Reference::parse(&format!("ghcr.io/org/app@{pin}")).unwrap();
        assert_eq!(pinned.pin, Some(pin));
        for invalid in [
            // This machine and bare addresses have no certificate to check.
            "localhost/app",
            "localhost:5000/app",
            "127.0.0.1:5000/app",
            "10.0.0.8/app",
            "ghcr.io/",
            "ghcr.io/Org/app",
            "user@ghcr.io/app",
            "ghcr.io:0/app",
            "ghcr.io:port/app",
            "-bad.io/app",
            "https://ghcr.io/org/app",
        ] {
            assert!(Reference::parse(invalid).is_err(), "{invalid}");
        }
        assert_eq!(registry("index.docker.io").unwrap(), HUB);
        assert_eq!(registry("ghcr.io/").unwrap(), "ghcr.io");
        assert!(registry("ghcr").is_err());
    }
}

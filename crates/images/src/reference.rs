use crate::Digest;
use anyhow::{Result, ensure};

pub struct Reference {
    pub repo: String,
    pub selector: String,
    pub pin: Option<Digest>,
}

impl Reference {
    pub fn parse(raw: &str) -> Result<Self> {
        let raw = raw
            .strip_prefix("docker.io/")
            .or_else(|| raw.strip_prefix("index.docker.io/"))
            .unwrap_or(raw);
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
        let repo = if repo.contains('/') {
            repo.to_owned()
        } else {
            format!("library/{repo}")
        };
        let first = repo.split('/').next().unwrap();
        ensure!(
            !first.contains('.') && first != "localhost" && repo.len() <= 255,
            "only public Docker Hub repositories are supported"
        );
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
                "invalid Docker Hub repository name"
            );
        }
        Ok(Self {
            repo,
            selector: selector.to_owned(),
            pin,
        })
    }
    pub fn name(&self) -> String {
        format!(
            "docker.io/{}{}{}",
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
            "ghcr.io/a/b",
            "x@sha256:abc",
            "x@y",
            "/name",
            "user//repo",
        ] {
            assert!(Reference::parse(invalid).is_err(), "{invalid}");
        }
    }
}

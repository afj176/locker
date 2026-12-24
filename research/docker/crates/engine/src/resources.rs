use std::collections::BTreeSet;

use anyhow::{Context, Result, ensure};
use bollard::{
    Docker,
    errors::Error,
    models::{NetworkCreateRequest, VolumeCreateRequest},
    query_parameters::{CreateImageOptions, InspectImageOptions},
};
use futures_util::{StreamExt, TryStreamExt, stream};
use locker_core::Project;

use crate::{LIMIT, spec};

fn optional<T>(result: Result<T, Error>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(Error::DockerResponseServerError {
            status_code: 404, ..
        }) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub async fn network_id(api: &Docker, p: &Project) -> Result<Option<String>> {
    let name = spec::network(p);
    let Some(net) = optional(api.inspect_network(&name, None).await)? else {
        return Ok(None);
    };
    ensure!(
        net.labels
            .as_ref()
            .and_then(|l| l.get(spec::PROJECT))
            .map(String::as_str)
            == Some(p.name())
            && net.name.as_deref() == Some(name.as_str()),
        "network {name} is already used outside this project"
    );
    Ok(Some(net.id.context("engine returned no network ID")?))
}

pub async fn create_network(api: &Docker, p: &Project) -> Result<String> {
    let result = api
        .create_network(NetworkCreateRequest {
            name: spec::network(p),
            driver: Some("bridge".into()),
            labels: Some(spec::labels(p)),
            ..Default::default()
        })
        .await?;
    Ok(result.id)
}

pub async fn ensure_volumes(api: &Docker, p: &Project) -> Result<()> {
    let names: BTreeSet<_> = p
        .services()
        .values()
        .flat_map(|svc| &svc.volumes)
        .map(|v| spec::scoped(p, &v.name))
        .collect();
    for name in names {
        let volume = match optional(api.inspect_volume(&name).await)? {
            Some(v) => v,
            None => {
                api.create_volume(VolumeCreateRequest {
                    name: Some(name.clone()),
                    labels: Some(spec::labels(p)),
                    ..Default::default()
                })
                .await?
            }
        };
        ensure!(
            volume.labels.get(spec::PROJECT).map(String::as_str) == Some(p.name()),
            "volume {name} is already used outside this project"
        );
    }
    Ok(())
}

pub async fn ensure_images(
    api: &Docker,
    images: BTreeSet<&str>,
    report: &impl Fn(crate::Event<'_>),
) -> Result<()> {
    stream::iter(images)
        .map(|image| async move {
            if optional(api.inspect_image(image, None::<InspectImageOptions>).await)?.is_none() {
                report(crate::Event::Pulling(image));
                let (repo, tag) = split_reference(image);
                let mut pull = api.create_image(
                    Some(CreateImageOptions {
                        from_image: Some(repo.to_owned()),
                        tag: Some(tag.to_owned()),
                        ..Default::default()
                    }),
                    None,
                    None,
                );
                while pull
                    .try_next()
                    .await
                    .with_context(|| format!("pulling {image}"))?
                    .is_some()
                {}
            }
            Ok::<_, anyhow::Error>(())
        })
        .buffer_unordered(LIMIT)
        .try_collect::<Vec<_>>()
        .await?;
    Ok(())
}

// Passing an empty tag can pull all tags. A colon in a registry address is not a tag.
fn split_reference(image: &str) -> (&str, &str) {
    if let Some(pair) = image.split_once('@') {
        return pair;
    }
    match image.rsplit_once(':') {
        Some((repo, tag)) if !tag.contains('/') => (repo, tag),
        _ => (image, "latest"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handles_registries_tags_and_digests() {
        assert_eq!(
            split_reference("localhost:5000/dev/app"),
            ("localhost:5000/dev/app", "latest")
        );
        assert_eq!(
            split_reference("localhost:5000/app:v2"),
            ("localhost:5000/app", "v2")
        );
        assert_eq!(split_reference("image@sha256:abc"), ("image", "sha256:abc"));
    }
}

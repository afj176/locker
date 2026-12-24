//! Read-only preview. No bootstrap, network setup, leases, pulls or publication.
use super::{response, services::Supervisor, state, supervisor_reply};
use anyhow::{Result, ensure};
use locker_core::{
    PREVIEW_LIMIT,
    changes::{self, PreviewRequest, Resolution, Snapshot},
};
use locker_images::{cache_root, read_limited, reference::Reference, store::Store};
use std::{
    collections::BTreeMap,
    env,
    io::{self, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    time::Duration,
};

pub(super) fn run() -> Result<()> {
    let bytes = read_limited(io::stdin(), PREVIEW_LIMIT)?;
    let input: PreviewRequest = serde_json::from_slice(&bytes)?;
    input.bundle.validate()?;
    let name = input.bundle.project.name();
    match env::set_current_dir(state(name)?).and_then(|_| UnixStream::connect("control")) {
        Ok(mut stream) => {
            stream.set_write_timeout(Some(Duration::from_secs(20)))?;
            stream.write_all(b"pv8\n")?;
            stream.write_all(&bytes)?;
            stream.shutdown(Shutdown::Write)?;
            supervisor_reply(response(stream), name)
        }
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            println!("{}", compare(None, input)?);
            Ok(())
        }
        Err(err) => Err(err.into()),
    }
}

pub(super) fn compare(
    supervisor: Option<&mut Supervisor>,
    input: PreviewRequest,
) -> Result<String> {
    let PreviewRequest {
        bundle,
        builds,
        policy,
    } = input;
    bundle.validate()?;
    ensure!(
        matches!(policy.as_str(), "never" | "missing" | "always"),
        "invalid pull policy"
    );
    let project = &bundle.project;
    let services = &project.workload().services;
    let store = Store::inspect(cache_root()?);
    let mut resolved = BTreeMap::new();
    let mut images = BTreeMap::new();
    // An output can also be consumed as an image by another service.
    for (name, resolution) in builds {
        let Some(service) = services.get(&name).filter(|s| s.build.is_some()) else {
            anyhow::bail!("unexpected build result");
        };
        resolved.insert(Reference::parse(&service.image)?.name(), resolution);
    }
    for (name, spec) in services {
        let image = Reference::parse(&spec.image)?;
        let canonical = image.name();
        if !resolved.contains_key(&canonical) {
            ensure!(spec.build.is_none(), "missing build preview");
            let status = if policy == "always" {
                Resolution::Pull
            } else if let Some(row) = store.peek_image(&image)? {
                Resolution::Known(row.manifest.to_string())
            } else if policy == "never" {
                Resolution::MissingImage
            } else {
                Resolution::Pull
            };
            resolved.insert(canonical.clone(), status);
        }
        images.insert(name.clone(), resolved[&canonical].clone());
    }
    let desired = Snapshot {
        project,
        files: &bundle.files,
        images,
    };
    let active = supervisor.is_some();
    let mut plan = if let Some(control) = supervisor {
        control.compare(desired)?
    } else {
        changes::plan(None, desired, &BTreeMap::new())?
    };
    if active && project.has_binds() && bundle.bind_root != env::args().nth(3) {
        plan.blockers.push(
            "a different bind root requires down and up to attach the Windows directory".into(),
        );
    }
    Ok(serde_json::to_string(&plan)?)
}

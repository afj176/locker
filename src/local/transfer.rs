//! Portable, image-based projects. The sender resolves configuration locally.
//! The destination rechecks both the normalized bytes and the live preview.
use crate::{PROJECT, bundle_project, linux_command, query};
use anyhow::{Result, ensure};
use locker_core::{
    BUNDLE_LIMIT, Bundle,
    changes::{ChangePlan, PreviewRequest},
};
use serde_json::json;
use std::{
    io::{self, Read, Write},
    path::Path,
    process::Stdio,
};

fn portable(bundle: &Bundle) -> Result<()> {
    bundle.validate()?;
    bundle.project.validate_execution()?;
    ensure!(
        bundle.bind_root.is_none()
            && bundle
                .project
                .workload()
                .services
                .values()
                .all(|s| s.build.is_none()),
        "Remote machines need image-based services. Replace local builds and bind mounts with published images, project files or named volumes."
    );
    Ok(())
}

pub(super) fn pack(file: &Path) -> Result<u8> {
    let (bundle, cluster, _) = bundle_project(file, None, None, true)?;
    ensure!(
        cluster.is_none(),
        "Choose a standalone project or open its cluster"
    );
    portable(&bundle)?;
    let bytes = serde_json::to_vec(&bundle)?;
    ensure!(bytes.len() as u64 <= BUNDLE_LIMIT, "Project exceeds 2 MiB");
    io::stdout().write_all(&bytes)?;
    Ok(0)
}

pub(super) fn receive(expect: Option<String>) -> Result<u8> {
    let mut bytes = Vec::new();
    io::stdin().take(BUNDLE_LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= BUNDLE_LIMIT, "Project exceeds 2 MiB");
    let bundle: Bundle = serde_json::from_slice(&bytes)?;
    portable(&bundle)?;
    ensure!(
        !crate::cluster::active(bundle.project.name())?,
        "A cluster owns this project name"
    );
    let request = PreviewRequest {
        bundle,
        builds: Default::default(),
        policy: "missing".into(),
    };
    let plan: ChangePlan =
        serde_json::from_slice(&query(&["preview"], &serde_json::to_vec(&request)?)?)?;
    let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
    digest.update(&bytes);
    digest.update(&serde_json::to_vec(&plan)?);
    let review = base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        digest.finish(),
    );
    if let Some(expected) = expect {
        ensure!(
            expected == review && plan.blockers.is_empty(),
            "Remote plan changed or blocked. Preview again."
        );
        let mut child = linux_command(PROJECT, true)?
            .args(["batch", "missing"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        let sent = (|| -> io::Result<()> {
            let mut input = child.stdin.take().unwrap();
            input.write_all(&[0; 8])?;
            input.write_all(&(bytes.len() as u32).to_le_bytes())?;
            input.write_all(&bytes)
        })();
        ensure!(child.wait()?.success(), "Remote deployment failed");
        sent?;
        println!("{}", json!({"project":plan.project,"applied":true}));
    } else {
        println!("{}", json!({"plan":plan,"review":review}));
    }
    Ok(0)
}

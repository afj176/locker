//! Linux image manager. Replace this process with the runtime after resolution,
//! so network connections and downloader threads are gone before namespace setup.
#[cfg(target_os = "linux")]
fn run() -> anyhow::Result<()> {
    use anyhow::{Context, bail, ensure};
    use locker_images::{cache_root, reference::Reference, store::Store};
    use std::{env, os::unix::process::CommandExt, process::Command};
    let store = Store::open(cache_root()?)?;
    let mut args = env::args_os().skip(1);
    let text = |s: Option<std::ffi::OsString>| {
        s.and_then(|v| v.into_string().ok())
            .context("missing or invalid image argument")
    };
    match text(args.next())?.as_str() {
        "images" => {
            println!("{:<44} LINUX/{} MANIFEST", "IMAGE", locker_images::ARCH);
            for row in store.list()? {
                println!("{:<44} {}", row.name, row.manifest);
            }
        }
        op @ ("pull" | "verify") => {
            let image = Reference::parse(&text(args.next())?)?;
            let row = if op == "pull" {
                store.pull(&image)?
            } else {
                store.cached(&image, true)?.context("image is not cached")?
            };
            println!(
                "{}  verified\n  source    {}\n  {:<10}{}",
                row.name,
                row.source,
                locker_images::ARCH,
                row.manifest
            );
        }
        action @ ("run" | "run-online") => {
            let option = text(args.next())?;
            // Clients from earlier releases pass the policy here and expect read-only roots.
            let (read_only, policy) = match option.as_str() {
                "ro" | "rw" => (option == "ro", text(args.next())?),
                _ => (true, option),
            };
            let hostname = text(args.next())?;
            let image = Reference::parse(&text(args.next())?)?;
            ensure!(
                matches!(policy.as_str(), "always" | "missing" | "never"),
                "invalid pull policy"
            );
            let entry = match policy.as_str() {
                "always" => store.pull(&image)?,
                _ => match store.cached(&image, false)? {
                    Some(row) => row,
                    None if policy == "never" => {
                        bail!("{} is not cached and --pull never is active", image.name())
                    }
                    None => store.pull(&image)?,
                },
            };
            let mut runtime = Command::new(locker_images::sibling("locker-runtime-v1")?);
            if action == "run-online" {
                runtime.arg("--online");
            }
            if !read_only {
                runtime.arg("--writable");
            }
            runtime
                .arg("--image")
                .arg(entry.manifest.to_string())
                .arg(hostname)
                .args(args);
            return Err(runtime.exec()).context("starting Locker runtime");
        }
        _ => bail!("expected pull, verify, images or run"),
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    if let Err(e) = run() {
        eprintln!("locker: {e:#}");
        return 125.into();
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("Use the Locker CLI to run the Linux image manager.");
    125.into()
}

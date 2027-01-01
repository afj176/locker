//! Linux image manager. Replace this process with the runtime after resolution,
//! so network connections and downloader threads are gone before namespace setup.

/// One line from standard input: the token or password for a sign-in. It is
/// never an argument, so it stays out of process lists and shell history. At a
/// terminal the typing is hidden.
#[cfg(target_os = "linux")]
fn secret(prompt: &str) -> anyhow::Result<String> {
    use anyhow::{Context, ensure};
    use std::io::{BufRead, IsTerminal, Read, Write};
    struct Hidden(libc::termios);
    impl Drop for Hidden {
        fn drop(&mut self) {
            // SAFETY: restores the settings read from this same terminal.
            unsafe { libc::tcsetattr(0, libc::TCSANOW, &self.0) };
            eprintln!();
        }
    }
    let stdin = std::io::stdin();
    let _hidden = if stdin.is_terminal() {
        eprint!("{prompt}");
        std::io::stderr().flush()?;
        // SAFETY: plain reads and writes of terminal settings for descriptor 0.
        unsafe {
            let mut now = std::mem::zeroed::<libc::termios>();
            if libc::tcgetattr(0, &mut now) == 0 {
                let before = now;
                now.c_lflag &= !libc::ECHO;
                libc::tcsetattr(0, libc::TCSANOW, &now);
                Some(Hidden(before))
            } else {
                None
            }
        }
    } else {
        None
    };
    let mut line = String::new();
    stdin
        .lock()
        .take(1 << 16)
        .read_line(&mut line)
        .context("reading the token or password")?;
    let line = line.trim_end_matches(['\r', '\n']);
    ensure!(!line.is_empty(), "no token or password was given");
    Ok(line.to_owned())
}

#[cfg(target_os = "linux")]
fn run() -> anyhow::Result<()> {
    use anyhow::{Context, bail, ensure};
    use locker_images::{
        cache_root,
        reference::{Reference, registry},
        registry::{Login, logins, remember, verify},
        store::Store,
    };
    use std::{env, os::unix::process::CommandExt, process::Command};
    let mut args = env::args_os().skip(1);
    let text = |s: Option<std::ffi::OsString>| {
        s.and_then(|v| v.into_string().ok())
            .context("missing or invalid image argument")
    };
    let op = text(args.next())?;
    // Sign-ins are kept beside the image cache and need no lock on it.
    match op.as_str() {
        "login" => {
            let registry = registry(&text(args.next())?)?;
            let username = text(args.next())?;
            ensure!(
                !username.is_empty()
                    && username.len() <= 255
                    && !username.contains(':')
                    && !username.chars().any(char::is_control),
                "expected a user name"
            );
            let login = Login {
                secret: secret(&format!("Token or password for {username} at {registry}: "))?,
                username,
            };
            // A sign-in the registry refuses is never kept.
            verify(&registry, &login)?;
            remember(&registry, Some(login))?;
            println!("Signed in to {registry}");
            return Ok(());
        }
        "logout" => {
            let registry = registry(&text(args.next())?)?;
            if remember(&registry, None)? {
                println!("Signed out of {registry}");
            } else {
                println!("No sign-in was kept for {registry}");
            }
            return Ok(());
        }
        "logins" => {
            for (registry, login) in logins()? {
                println!("{registry:<32} {}", login.username);
            }
            return Ok(());
        }
        _ => {}
    }
    let store = Store::open(cache_root()?)?;
    match op.as_str() {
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
        _ => bail!("expected pull, verify, images, run, login, logout or logins"),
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

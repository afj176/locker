//! Per-project coordinator. WSL's privileged setup path is fixed and terminates
//! before opening any project input. The rest runs as the Locker account.
#[cfg(target_os = "linux")]
#[path = "../project/mod.rs"]
mod project;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    match project::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("locker: {error:#}");
            125.into()
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("Use the Locker CLI to manage Linux projects.");
    125.into()
}

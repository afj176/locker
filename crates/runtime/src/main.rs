//! Locker's single-threaded Linux runtime. All namespace changes happen here.
#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    match linux::run() {
        Ok(status) => status.into(),
        Err(error) => {
            eprintln!("locker-runtime: {error:#}");
            125.into()
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("Build locker-runtime for Linux. Use the locker CLI from Windows.");
    125.into()
}

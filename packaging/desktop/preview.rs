//! Design preview for the Desktop setup window. It installs nothing.
//!
//!     rustc --edition=2024 packaging/desktop/preview.rs -o target/setup-preview.exe
//!     target/setup-preview.exe [fail | restart | hold STEP]
#[path = "window.rs"]
mod window;
use std::{env, io, process::ExitCode, thread::sleep, time::Duration};

const NOTES: [&str; 5] = [
    "Checking the Desktop checksum and WebView2…",
    "Enabling WSL2. Windows may ask for administrator approval and a restart.",
    "Unpacking Locker's private WSL2 guest...",
    "Checking container isolation…",
    r"Installed C:\Users\you\AppData\Local\Locker\package\bin\locker.exe",
];

fn main() -> ExitCode {
    let mode = env::args().nth(1).unwrap_or_default();
    let hold = env::args().nth(2).and_then(|step| step.parse::<usize>().ok());
    window::run("0.0.0", move |progress| {
        for (index, note) in NOTES.into_iter().enumerate() {
            // WSL2 was turned on just now, so the runtime waits for a restart.
            if mode == "restart" && index == 2 {
                continue;
            }
            progress.step(index);
            sleep(Duration::from_millis(350));
            progress.note(note);
            if mode == "hold" && hold == Some(index) {
                sleep(Duration::from_secs(3600));
            }
            sleep(Duration::from_millis(1100));
            if mode == "fail" && index == 2 {
                return Err(io::Error::other(
                    "WSL2 import failed. Check virtualization and reboot if WSL was just installed. Existing distributions are never replaced.\n\nThe requested operation could not be completed because the virtual disk system is unavailable.",
                ));
            }
        }
        if mode == "restart" {
            progress.later();
        }
        Ok(())
    })
    .unwrap_or(ExitCode::FAILURE)
}

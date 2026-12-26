//! Run a stand-in machine for trying the apps without a server:
//!
//!     cargo run -p locker-remote-core --example fake-machine
//!     cargo run -p locker-remote-core --example fake-machine -- bare
//!
//! `bare` answers like a machine where Locker is not installed. The Android
//! emulator reaches it at 10.0.2.2, the iOS simulator at 127.0.0.1, on port
//! 2222 with any account name. Each run has a new host key, and nothing is
//! kept after it exits.
#[path = "../tests/support/mod.rs"]
mod support;

use russh::keys::HashAlg;

#[tokio::main]
async fn main() {
    let (port, key, world) = support::machine(2222).await;
    if std::env::args().nth(1).as_deref() == Some("bare") {
        world.lock().unwrap().installed = false;
    }
    println!("Stand-in machine on 127.0.0.1:{port}");
    println!(
        "Host key  {}",
        key.public_key().fingerprint(HashAlg::Sha256)
    );
    println!("Password  {}", support::PASSWORD);
    std::future::pending::<()>().await
}

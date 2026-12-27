//! An operator's connection to a Locker cluster.
//!
//! `locker fleet console`, the cluster nodes and the phone apps all open the
//! same pinned connections with the same identity files, so that code lives
//! here once. Nothing in this crate starts a process, parses a command line or
//! needs the container runtime, and it builds for Android and iOS.
pub mod console;
mod identity;
mod roster;
#[cfg(feature = "testing")]
pub mod testing;
pub mod wire;

pub use identity::{Identity, Pool, Stream, Transport};
#[cfg(feature = "enroll")]
pub use identity::{create, private_file};
pub use roster::{Additions, Peer, Roster};
pub use wire::{Answer, Ask, Outcome, admin, contact};

/// The pin of a certificate, and the name of anything else that is content addressed.
pub fn digest(bytes: &[u8]) -> String {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    URL_SAFE_NO_PAD.encode(ring::digest::digest(&ring::digest::SHA256, bytes))
}

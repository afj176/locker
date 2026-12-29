//! One SSH session per operation. A phone has no OpenSSH configuration, so each
//! machine pins the exact host key its owner approved, and the app signs in
//! with a key that never leaves the device.
//!
//! A session with the demo machine is the one exception: it runs the same
//! command lines against sample data inside the app, with no connection.
use crate::demo;
use anyhow::{Context, Result, anyhow, ensure};
use russh::{
    ChannelMsg, Disconnect, client,
    keys::{
        Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate,
        ssh_key::LineEnding,
    },
};
use std::{
    fmt,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::time::timeout;

/// The same launcher Locker Desktop runs over OpenSSH. Operands follow as
/// single validated tokens. It takes the first `locker` of three places: the
/// one Desktop installed in the account, the one the `.run` installer put on
/// the account's PATH, then the one a system package installed for everyone.
const LOCKER: &str = r#"unset LOCKER_FLEET_IDENTITY; bin="$HOME/.locker/engine/current/locker"; if [ ! -x "$bin" ]; then bin="$HOME/.local/bin/locker"; fi; if [ ! -x "$bin" ]; then bin=/usr/bin/locker; fi; LOCKER_NO_UPDATE=1 exec "$bin""#;
/// The key arrives on stdin. Nothing from the phone becomes shell syntax.
const AUTHORIZE: &str = r#"umask 077; key=$(cat); [ -n "$key" ] || exit 1; mkdir -p "$HOME/.ssh" && file="$HOME/.ssh/authorized_keys" && touch "$file" || exit 1; grep -qxF -- "$key" "$file" && exit 0; [ -z "$(tail -c1 "$file")" ] || echo >> "$file"; printf '%s\n' "$key" >> "$file""#;
const COMMENT: &str = "locker-remote";
const OUTPUT: usize = 8 * 1024 * 1024;
const ERRORS: usize = 64 * 1024;

/// Why a connection could not be used. The app chooses its next screen by kind.
#[derive(Debug, PartialEq)]
pub enum Failure {
    /// No route, no listener or no answer in time.
    Unreachable(String),
    /// The machine presented a different key from the pinned one.
    Changed(String),
    /// The machine does not accept this device's key yet.
    Key,
    Password,
    /// The account has no Locker command line.
    Missing,
}

impl Failure {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unreachable(_) => "unreachable",
            Self::Changed(_) => "changed",
            Self::Key => "key",
            Self::Password => "password",
            Self::Missing => "missing",
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(reason) => write!(f, "Could not reach the machine. {reason}"),
            Self::Changed(print) => write!(
                f,
                "The machine now presents a different key, {print}. Forget it and add it again only if you changed that key yourself."
            ),
            Self::Key => f.write_str("The machine does not accept this device's key yet."),
            Self::Password => f.write_str("The machine did not accept that password."),
            Self::Missing => {
                f.write_str("Locker is not installed for this account on the machine.")
            }
        }
    }
}

impl std::error::Error for Failure {}

pub struct Target<'a> {
    pub address: &'a str,
    pub port: u16,
    pub user: &'a str,
    pub host_key: &'a PublicKey,
}

pub enum Login<'a> {
    Key(&'a PrivateKey),
    Password(&'a str),
}

struct Check {
    expected: Option<PublicKey>,
    seen: Arc<Mutex<Option<PublicKey>>>,
}

impl client::Handler for Check {
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // Host certificates are not pinned. The server falls back to its plain key.
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        *self.seen.lock().unwrap() = Some(key.clone());
        Ok(self
            .expected
            .as_ref()
            .is_some_and(|pin| pin.key_data() == key.key_data()))
    }
}

pub fn generate() -> Result<PrivateKey> {
    let mut key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?;
    key.set_comment(COMMENT);
    Ok(key)
}

pub fn encode(key: &PrivateKey) -> Result<String> {
    Ok(key.to_openssh(LineEnding::LF)?.to_string())
}

pub fn decode(text: &str) -> Result<PrivateKey> {
    PrivateKey::from_openssh(text).context("Unreadable device key")
}

/// The line a person adds to `authorized_keys`.
pub fn public_line(key: &PublicKey) -> Result<String> {
    Ok(key.to_openssh()?)
}

pub fn parse_public(line: &str) -> Result<PublicKey> {
    PublicKey::from_openssh(line).context("Unreadable host key")
}

pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

fn config() -> Arc<client::Config> {
    let mut config = client::Config::default();
    config.inactivity_timeout = Some(Duration::from_secs(40));
    config.keepalive_interval = Some(Duration::from_secs(5));
    config.keepalive_max = 2;
    Arc::new(config)
}

/// Why a connection could not be opened, for the person holding the phone.
fn refusal(error: &russh::Error) -> String {
    use std::io::ErrorKind as Kind;
    let russh::Error::IO(error) = error else {
        return error.to_string();
    };
    match error.kind() {
        Kind::ConnectionRefused => "Nothing is listening for SSH on that port.".into(),
        Kind::TimedOut => "It did not answer in time.".into(),
        Kind::HostUnreachable | Kind::NetworkUnreachable => {
            "This device has no route to that address.".into()
        }
        Kind::ConnectionReset | Kind::ConnectionAborted | Kind::UnexpectedEof => {
            "The connection closed before SSH started.".into()
        }
        _ if error.to_string().contains("lookup") => "That name could not be found.".into(),
        _ => error.to_string(),
    }
}

async fn dial(
    address: &str,
    port: u16,
    expected: Option<PublicKey>,
) -> (Result<client::Handle<Check>, Failure>, Option<PublicKey>) {
    // The demo machine is answered inside the app. Its name is never looked up.
    if demo::is(address) {
        let nowhere = "The demo machine is not on a network.".into();
        return (Err(Failure::Unreachable(nowhere)), None);
    }
    let seen = Arc::new(Mutex::new(None));
    let check = Check {
        expected,
        seen: seen.clone(),
    };
    let result = match timeout(
        Duration::from_secs(8),
        client::connect(config(), (address, port), check),
    )
    .await
    {
        Ok(Ok(handle)) => Ok(handle),
        Ok(Err(e)) => Err(Failure::Unreachable(refusal(&e))),
        Err(_) => Err(Failure::Unreachable("No answer in 8 seconds.".into())),
    };
    let seen = seen.lock().unwrap().take();
    (result, seen)
}

/// Read a machine's host key without signing in, so its owner can compare it.
pub async fn probe(address: &str, port: u16) -> Result<PublicKey> {
    match dial(address, port, None).await {
        (_, Some(key)) => Ok(key),
        (Err(e), None) => Err(e.into()),
        (Ok(_), None) => Err(anyhow!("The machine offered no host key")),
    }
}

pub struct Session(Link);

enum Link {
    Ssh(client::Handle<Check>),
    /// The sample machine inside the app. Nothing is connected.
    Demo(Arc<Mutex<demo::Machine>>),
}

/// Run one command and collect what it printed and how it ended.
async fn run(
    handle: &mut client::Handle<Check>,
    command: &str,
    body: &[u8],
    seconds: u64,
) -> Result<(Vec<u8>, Vec<u8>, Option<u32>)> {
    let run = async {
        let mut channel = handle.channel_open_session().await?;
        channel.exec(true, command).await?;
        if !body.is_empty() {
            channel.data(body).await?;
        }
        channel.eof().await?;
        let (mut out, mut err, mut code) = (Vec::new(), Vec::new(), None);
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Data { data } => {
                    out.extend_from_slice(&data);
                    ensure!(out.len() <= OUTPUT, "Remote response too large");
                }
                ChannelMsg::ExtendedData { data, .. } if err.len() < ERRORS => {
                    err.extend_from_slice(&data)
                }
                ChannelMsg::ExitStatus { exit_status } => code = Some(exit_status),
                _ => {}
            }
        }
        Ok((out, err, code))
    };
    timeout(Duration::from_secs(seconds), run)
        .await
        .map_err(|_| anyhow!("SSH timed out. Check the remote state before retrying."))?
}

/// What a finished command means: its output, or why it failed.
fn outcome(out: Vec<u8>, err: &[u8], code: Option<u32>) -> Result<Vec<u8>> {
    if code == Some(127) {
        return Err(Failure::Missing.into());
    }
    ensure!(
        code == Some(0),
        "The machine reported a problem. {}",
        String::from_utf8_lossy(err)
            .trim()
            .chars()
            .take(700)
            .collect::<String>()
    );
    Ok(out)
}

impl Session {
    pub async fn open(target: &Target<'_>, login: Login<'_>) -> Result<Self> {
        let pin = target.host_key.clone();
        let mut handle = match dial(target.address, target.port, Some(pin)).await {
            (Ok(handle), _) => handle,
            (Err(_), Some(seen)) if seen.key_data() != target.host_key.key_data() => {
                return Err(Failure::Changed(fingerprint(&seen)).into());
            }
            (Err(e), _) => return Err(e.into()),
        };
        let (accepted, denied) = match login {
            Login::Key(key) => {
                let hash = handle.best_supported_rsa_hash().await?.flatten();
                let key = PrivateKeyWithHashAlg::new(Arc::new(key.clone()), hash);
                (
                    handle.authenticate_publickey(target.user, key).await?,
                    Failure::Key,
                )
            }
            Login::Password(password) => (
                handle.authenticate_password(target.user, password).await?,
                Failure::Password,
            ),
        };
        if !accepted.success() {
            let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
            return Err(denied.into());
        }
        Ok(Self(Link::Ssh(handle)))
    }

    /// The demo machine in place of a connection. It answers after a moment,
    /// as a machine across a network would, so the waiting screens show too.
    pub async fn demo(machine: Arc<Mutex<demo::Machine>>) -> Self {
        tokio::time::sleep(Duration::from_millis(300)).await;
        Self(Link::Demo(machine))
    }

    /// Run the remote Locker command line with fixed, validated operands.
    pub async fn locker(&mut self, args: &[&str], body: &[u8], seconds: u64) -> Result<Vec<u8>> {
        let mut command = LOCKER.to_owned();
        for token in args {
            ensure!(
                !token.is_empty()
                    && token.len() <= 160
                    && *token != "."
                    && *token != ".."
                    && token
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
                "Invalid remote operand"
            );
            command.push(' ');
            command.push_str(token);
        }
        let (out, err, code) = match &mut self.0 {
            Link::Ssh(handle) => run(handle, &command, body, seconds).await?,
            Link::Demo(machine) => {
                let mut machine = machine.lock().unwrap_or_else(PoisonError::into_inner);
                let (out, err, code) = machine.locker(args);
                (out, err.into_bytes(), Some(code))
            }
        };
        outcome(out, &err, code)
    }

    /// Let this device's key sign in from now on. Used once, after a password login.
    pub async fn authorize(&mut self, device: &PublicKey) -> Result<()> {
        let line = public_line(device)?;
        ensure!(
            !line.contains(['\n', '\r']) && line.len() <= 1024,
            "Unexpected device key"
        );
        // The demo machine has no accounts. It lets every device in.
        let Link::Ssh(handle) = &mut self.0 else {
            return Ok(());
        };
        let (out, err, code) = run(handle, AUTHORIZE, line.as_bytes(), 12).await?;
        outcome(out, &err, code).map(drop)
    }

    pub async fn close(self) {
        if let Link::Ssh(handle) = self.0 {
            let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LOCKER;

    /// Where a system package puts the command. See scripts/linux-packages.py.
    const PACKAGED: &str = "bin=/usr/bin/locker;";

    #[test]
    fn the_launcher_names_a_packaged_locker_last() {
        let places = [
            r#"bin="$HOME/.locker/engine/current/locker";"#,
            r#"bin="$HOME/.local/bin/locker";"#,
            PACKAGED,
            r#"exec "$bin""#,
        ];
        let found: Vec<_> = places.iter().map(|place| LOCKER.find(place)).collect();
        assert!(found.iter().all(Option::is_some), "{found:?}");
        assert!(found.is_sorted(), "{found:?}");
        assert_eq!(LOCKER.matches(PACKAGED).count(), 1);
        // Operands are appended after it, so it must end ready for them.
        assert!(LOCKER.ends_with(r#"exec "$bin""#));
    }

    /// The launcher itself, run by a real shell against three stand-in copies
    /// that say which one they are. Only the system path is replaced by one
    /// inside the test folder, since a test cannot write to /usr/bin.
    #[cfg(unix)]
    #[test]
    fn the_launcher_runs_the_first_locker_it_finds() {
        use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let system = dir.path().join("usr/bin/locker");
        let launcher = LOCKER.replace(PACKAGED, &format!("bin=\"{}\";", system.display()));
        let copy = |path: &Path, name: &str, mode: u32| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let script = format!(
                "#!/bin/sh\necho \"{name} $# $1 $2 $LOCKER_NO_UPDATE ${{LOCKER_FLEET_IDENTITY-unset}}\"\n"
            );
            fs::write(path, script).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        let run = || {
            let done = Command::new("sh")
                .arg("-c")
                .arg(format!("{launcher} local list"))
                .env("HOME", &home)
                .env("LOCKER_FLEET_IDENTITY", "someone")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&done.stdout).trim().to_owned();
            (done.status.code(), said)
        };
        // No copy anywhere is the exit code the app reads as "not installed".
        assert_eq!(run().0, Some(127));
        copy(&system, "package", 0o755);
        assert_eq!(run(), (Some(0), "package 2 local list 1 unset".into()));
        // A file that cannot run is passed over.
        let bin = home.join(".local/bin/locker");
        copy(&bin, "installer", 0o644);
        assert_eq!(run().1, "package 2 local list 1 unset");
        copy(&bin, "installer", 0o755);
        assert_eq!(run().1, "installer 2 local list 1 unset");
        copy(
            &home.join(".locker/engine/current/locker"),
            "desktop",
            0o755,
        );
        assert_eq!(run().1, "desktop 2 local list 1 unset");
    }
}

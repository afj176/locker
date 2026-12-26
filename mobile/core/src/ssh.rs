//! One SSH session per operation. A phone has no OpenSSH configuration, so each
//! machine pins the exact host key its owner approved, and the app signs in
//! with a key that never leaves the device.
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
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::timeout;

/// The same launcher Locker Desktop runs over OpenSSH. Operands follow as
/// single validated tokens.
const LOCKER: &str = r#"unset LOCKER_FLEET_IDENTITY; bin="$HOME/.locker/engine/current/locker"; if [ ! -x "$bin" ]; then bin="$HOME/.local/bin/locker"; fi; LOCKER_NO_UPDATE=1 exec "$bin""#;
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

pub struct Session(client::Handle<Check>);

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
        Ok(Self(handle))
    }

    async fn exec(&mut self, command: &str, body: &[u8], seconds: u64) -> Result<Vec<u8>> {
        let run = async {
            let mut channel = self.0.channel_open_session().await?;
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
        let (out, err, code) = timeout(Duration::from_secs(seconds), run)
            .await
            .map_err(|_| anyhow!("SSH timed out. Check the remote state before retrying."))??;
        if code == Some(127) {
            return Err(Failure::Missing.into());
        }
        ensure!(
            code == Some(0),
            "The machine reported a problem. {}",
            String::from_utf8_lossy(&err)
                .trim()
                .chars()
                .take(700)
                .collect::<String>()
        );
        Ok(out)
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
        self.exec(&command, body, seconds).await
    }

    /// Let this device's key sign in from now on. Used once, after a password login.
    pub async fn authorize(&mut self, device: &PublicKey) -> Result<()> {
        let line = public_line(device)?;
        ensure!(
            !line.contains(['\n', '\r']) && line.len() <= 1024,
            "Unexpected device key"
        );
        self.exec(AUTHORIZE, line.as_bytes(), 12).await.map(drop)
    }

    pub async fn close(self) {
        let _ = self.0.disconnect(Disconnect::ByApplication, "", "en").await;
    }
}

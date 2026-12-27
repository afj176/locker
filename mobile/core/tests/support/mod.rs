//! A stand-in Linux machine: an in-process SSH server that answers the Locker
//! commands the apps send. Shared by the tests and the `fake-machine` example.
use russh::{
    Channel, ChannelId,
    keys::{Algorithm, PrivateKey, PublicKey},
    server::{self, Auth, Msg, Server as _, Session, VerifiedPublicKey},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
};
use tokio::net::TcpListener;

pub const PASSWORD: &str = "correct horse";

pub struct World {
    pub authorized: Vec<PublicKey>,
    pub installed: bool,
    pub state: &'static str,
    pub pid: u64,
    pub commands: Vec<String>,
}

#[derive(Clone)]
struct Host {
    world: Arc<Mutex<World>>,
    pending: HashMap<ChannelId, (String, Vec<u8>)>,
}

impl server::Server for Host {
    type Handler = Self;
    fn new_client(&mut self, _: Option<SocketAddr>) -> Self {
        self.clone()
    }
}

impl Host {
    /// Returns stdout, stderr and the exit code for one remote command.
    fn answer(&self, command: &str, input: &[u8]) -> (Vec<u8>, &'static str, u32) {
        let mut world = self.world.lock().unwrap();
        if command.contains("authorized_keys") {
            let line = String::from_utf8_lossy(input);
            world
                .authorized
                .push(PublicKey::from_openssh(line.trim()).unwrap());
            return (vec![], "", 0);
        }
        let Some((_, args)) = command.split_once(r#"exec "$bin" "#) else {
            return (vec![], "unexpected command", 1);
        };
        assert!(command.starts_with("unset LOCKER_FLEET_IDENTITY;"));
        if !world.installed {
            return (vec![], "sh: exec: locker: not found", 127);
        }
        world.commands.push(args.to_owned());
        let pid = if world.state == "stopped" {
            Value::Null
        } else {
            world.pid.into()
        };
        match args {
            "local list" => (
                json!({"version":1,"images":[{}, {}],"volumes":[{"project":"shop","name":"data"}],
                    "projects":[{"project":"shop","legacy":false,"unavailable":false,"instances":[
                        {"name":"web","image":"nginx:1.29","state":world.state,"pid":pid,
                         "memory_bytes":7340032,"tasks":5,"restarts":0,"tools":"desk-abcdefghijklmnopqrstuvwx"}]}]})
                .to_string()
                .into_bytes(),
                "",
                0,
            ),
            "service stop web -p shop" => {
                world.state = "stopped";
                (vec![], "", 0)
            }
            "service start web -p shop" => {
                world.state = "running";
                world.pid += 1;
                (vec![], "", 0)
            }            "service restart web -p shop" if world.state == "running" => {
                world.pid += 1;
                (vec![], "", 0)
            }
            "inspect -p shop --logs" => (
                json!({"project":"shop","instances":[{"name":"web","pid":pid,
                    "tools":"desk-abcdefghijklmnopqrstuvwx","log":"ready on :8080\n","log_end":15,"log_error":null}]})
                .to_string()
                .into_bytes(),
                "",
                0,
            ),
            _ => (vec![], "unknown locker command", 2),
        }
    }
}

impl server::Handler for Host {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        _: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let known = self.world.lock().unwrap().authorized.clone();
        Ok(
            if known
                .iter()
                .any(|k| k.key_data() == key.public_key.key_data())
            {
                Auth::Accept
            } else {
                Auth::reject()
            },
        )
    }

    async fn auth_password(&mut self, _: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(if password == PASSWORD {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        _: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.pending.insert(
            channel,
            (String::from_utf8_lossy(data).into_owned(), vec![]),
        );
        session.channel_success(channel)
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some((_, input)) = self.pending.get_mut(&channel) {
            input.extend_from_slice(data);
        }
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Some((command, input)) = self.pending.remove(&channel) else {
            return Ok(());
        };
        let (out, err, code) = self.answer(&command, &input);
        session.data(channel, out)?;
        if !err.is_empty() {
            session.extended_data(channel, 1, err.as_bytes().to_vec())?;
        }
        session.exit_status_request(channel, code)?;
        session.eof(channel)?;
        session.close(channel)
    }
}

/// Start a machine on a loopback port, or on any free one for 0. Returns its
/// port, host key and state.
pub async fn machine(port: u16) -> (u16, PrivateKey, Arc<Mutex<World>>) {
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let mut config = server::Config::default();
    config.keys = vec![key.clone()];
    config.auth_rejection_time = std::time::Duration::ZERO;
    let world = Arc::new(Mutex::new(World {
        authorized: vec![],
        installed: true,
        state: "running",
        pid: 4100,
        commands: vec![],
    }));
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut host = Host {
        world: world.clone(),
        pending: HashMap::new(),
    };
    tokio::spawn(async move {
        let _ = host.run_on_socket(Arc::new(config), &listener).await;
    });
    (port, key, world)
}

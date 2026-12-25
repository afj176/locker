//! Select a gateway before consuming client bytes. Only the authenticated
//! operator tunnel can carry the original peer address into a second process.
use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::TcpStream,
};

pub(super) async fn bind(addr: SocketAddr, shared: bool) -> Result<TcpListener> {
    #[cfg(target_os = "linux")]
    if shared {
        use socket2::{Domain, Socket, Type};
        let socket = Socket::new(Domain::for_address(addr), Type::STREAM, None)?;
        socket.set_reuse_address(true)?;
        socket.set_reuse_port(true)?;
        socket.set_nonblocking(true)?;
        socket.bind(&addr.into())?;
        socket.listen(512)?;
        return Ok(TcpListener::from_std(socket.into())?);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = shared;
    Ok(TcpListener::bind(addr).await?)
}

async fn next(listener: &TcpListener) -> (TcpStream, SocketAddr) {
    loop {
        if let Ok((io, peer)) = listener.accept().await {
            let _ = io.set_nodelay(true);
            return (io, peer);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

impl Gateway {
    fn available(&self, secure: bool) -> bool {
        (!secure || self.keys.acceptor().is_some()) && !self.table.read().unwrap().rules.is_empty()
    }

    pub(super) async fn listen(self: Arc<Self>, listener: TcpListener, secure: bool) {
        let cursor = AtomicUsize::new(0);
        let capacity = Arc::new(Semaphore::new(256));
        let retry = Arc::new(std::sync::Mutex::new(BTreeMap::<SocketAddr, Instant>::new()));
        let peers: Vec<_> = self
            .config
            .gateways
            .iter()
            .map(|(n, a)| (n.clone(), *a))
            .collect();
        loop {
            let (mut client, peer) = next(&listener).await;
            let Ok(permit) = capacity.clone().try_acquire_owned() else {
                continue;
            };
            let g = self.clone();
            let turn = cursor.fetch_add(1, Ordering::Relaxed);
            let retry = retry.clone();
            let mut order = peers.clone();
            if !order.is_empty() {
                order.rotate_left(turn % peers.len());
                // Probe recently failed endpoints last. Never skip a recovered
                // endpoint if all of the preferred choices have also failed.
                let failed = retry.lock().unwrap();
                let now = Instant::now();
                order.sort_by_key(|(_, addr)| failed.get(addr).is_some_and(|next| *next > now));
            }
            tokio::spawn(async move {
                let _permit = permit;
                if g.config.gateways.is_empty() {
                    return g.accept(client, peer, secure).await;
                }
                for (name, addr) in &order {
                    if Some(name) == g.member.as_ref() {
                        if g.available(secure)
                            && let Ok(slot) = g.connections.clone().try_acquire_owned()
                        {
                            let _slot = slot;
                            return g.clone().accept(client, peer, secure).await;
                        }
                        continue;
                    }
                    let handshake = async {
                        let mut remote = g.t.connect_gateway(*addr).await?;
                        let frame = serde_json::to_vec(&(peer, secure, name))?;
                        remote.write_u16(frame.len() as u16).await?;
                        remote.write_all(&frame).await?;
                        remote.flush().await?;
                        ensure!(remote.read_u8().await? == 1, "gateway unavailable");
                        Ok::<_, anyhow::Error>(remote)
                    };
                    if let Ok(Ok(mut remote)) = timeout(Duration::from_millis(450), handshake).await
                    {
                        retry.lock().unwrap().remove(addr);
                        let _ = copy_bidirectional(&mut client, &mut remote).await;
                        return;
                    }
                    retry
                        .lock()
                        .unwrap()
                        .insert(*addr, Instant::now() + Duration::from_millis(750));
                }
            });
        }
    }

    pub(super) async fn inbound(self: Arc<Self>, listener: TcpListener) {
        loop {
            let (io, _) = next(&listener).await;
            let Ok(slot) = self.connections.clone().try_acquire_owned() else {
                continue;
            };
            let g = self.clone();
            tokio::spawn(async move {
                let _slot = slot;
                let hello = async {
                    let mut stream = g.t.server().accept(io).await?;
                    ensure!(
                        g.t.identify(stream.get_ref().1.peer_certificates())? == "operator",
                        "operator required"
                    );
                    let len = stream.read_u16().await? as usize;
                    ensure!(len <= 512, "invalid gateway header");
                    let mut frame = vec![0; len];
                    stream.read_exact(&mut frame).await?;
                    let (peer, secure, name): (SocketAddr, bool, String) =
                        serde_json::from_slice(&frame)?;
                    ensure!(
                        Some(&name) == g.member.as_ref() && g.available(secure),
                        "gateway unavailable"
                    );
                    ensure!(
                        if secure {
                            g.config.https.is_some()
                        } else {
                            g.config.http.is_some()
                        },
                        "listener disabled"
                    );
                    stream.write_u8(1).await?;
                    stream.flush().await?;
                    Ok::<_, anyhow::Error>((stream, peer, secure))
                };
                if let Ok(Ok((stream, peer, secure))) = timeout(Duration::from_secs(3), hello).await
                {
                    g.accept(stream, peer, secure).await;
                }
            });
        }
    }
}

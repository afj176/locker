//! The gateway owns the external listeners. Each request gets an independent
//! authenticated stream through the fleet's readiness and balancing path.
mod mesh;
mod policy;
mod proxy;
#[cfg(test)]
mod tests;
mod tls;
use super::*;
use http_body_util::Full;
use hyper::{
    Request as HttpRequest, Response, StatusCode,
    body::{Bytes, Incoming},
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use locker_core::ingress::Ingress;
use std::{
    net::SocketAddr,
    sync::{
        RwLock,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::Semaphore,
    time::timeout,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Snapshot {
    pub(super) config: Ingress,
    ports: BTreeMap<String, u16>,
}

pub(super) fn snapshot(d: &Deployment) -> Option<Box<Snapshot>> {
    let config = d.cluster.ingress.as_ref()?;
    let ports = config
        .routes
        .iter()
        .flat_map(|r| std::iter::once(&r.service).chain(&r.canary))
        .map(|name| {
            (
                name.clone(),
                d.bundle.project.workload().services[name].ports[0].host,
            )
        })
        .collect();
    Some(Box::new(Snapshot {
        config: config.clone(),
        ports,
    }))
}

type Answer = Response<proxy::Body>;

pub(super) struct Gateway {
    t: Arc<Transport>,
    config: Ingress,
    table: RwLock<policy::Table>,
    keys: tls::Keys,
    member: Option<String>,
    requests: Arc<Semaphore>,
    connections: Arc<Semaphore>,
    turn: AtomicUsize,
}

impl Gateway {
    pub(super) fn compatible(&self, c: &Ingress) -> bool {
        c.gateways == self.config.gateways
            && c.http == self.config.http
            && c.https == self.config.https
            && c.tls == self.config.tls
            && c.redirect_https == self.config.redirect_https
            && c.hosts().is_subset(&self.config.hosts())
    }
    pub fn install(&self, plan: Option<Box<Snapshot>>) {
        // An updated fleet cannot enable a new local socket or order a
        // certificate for a new name behind this operator's back.
        let plan = plan.filter(|s| self.compatible(&s.config));
        if let Some(next) = &plan {
            self.keys.set_revision(next.config.tls_revision);
        }
        let mut table = self.table.write().unwrap();
        if plan.is_none() && !table.rules.is_empty() {
            eprintln!(
                "Locker / routes withdrawn. Check the deployment and restart ingress after listener or domain changes."
            );
        }
        table.replace(plan);
    }

    async fn serve<I: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        self: Arc<Self>,
        io: I,
        peer: SocketAddr,
        sni: Option<String>,
        h2: bool,
    ) {
        let service = service_fn(move |request| {
            let gateway = self.clone();
            let name = sni.clone();
            async move {
                let mut reply = timeout(
                    Duration::from_secs(30),
                    gateway.handle(request, peer.ip(), name.as_deref()),
                )
                .await
                .unwrap_or_else(|_| proxy::error(StatusCode::GATEWAY_TIMEOUT));
                if let Some(name) = &gateway.member {
                    reply
                        .headers_mut()
                        .insert("x-locker-gateway", name.parse().unwrap());
                }
                Ok::<_, std::convert::Infallible>(reply)
            }
        });
        if h2 {
            let mut http =
                hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new());
            http.max_concurrent_streams(64).max_header_list_size(32768);
            let _ = http.serve_connection(TokioIo::new(io), service).await;
            return;
        }
        let mut http = hyper::server::conn::http1::Builder::new();
        http.timer(TokioTimer::new())
            .header_read_timeout(Duration::from_secs(15))
            .max_buf_size(32768);
        let _ = http
            .serve_connection(TokioIo::new(io), service)
            .with_upgrades()
            .await;
    }

    async fn accept<I: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        self: Arc<Self>,
        io: I,
        peer: SocketAddr,
        secure: bool,
    ) {
        if !secure {
            return self.serve(io, peer, None, false).await;
        }
        let Some(acceptor) = self.keys.acceptor() else {
            return;
        };
        if let Ok(Ok(stream)) = timeout(Duration::from_secs(8), acceptor.accept(io)).await
            && let Some(name) = stream
                .get_ref()
                .1
                .server_name()
                .map(str::to_ascii_lowercase)
        {
            let h2 = stream.get_ref().1.alpn_protocol() == Some(b"h2");
            self.serve(stream, peer, Some(name), h2).await;
        }
    }
}

pub(super) async fn start(
    t: Arc<Transport>,
    config: &Ingress,
    initial: Reply,
    operator: &Path,
    member: Option<String>,
) -> Result<Arc<Gateway>> {
    let Reply::Status {
        ingress: Some(plan),
        ..
    } = initial
    else {
        bail!("deploy the ingress policy with locker up first")
    };
    ensure!(
        &plan.config == config,
        "ingress settings differ from the active fleet. Run locker up first"
    );
    let relay = if let Some(name) = &member {
        let addr = config
            .gateways
            .get(name)
            .context("unknown ingress gateway name")?;
        Some(
            TcpListener::bind(addr)
                .await
                .with_context(|| format!("binding private endpoint {addr}"))?,
        )
    } else {
        None
    };
    let mut sockets = vec![];
    for (addr, secure) in [(config.http, false), (config.https, true)] {
        if let Some(addr) = addr {
            sockets.push((
                mesh::bind(addr, !config.gateways.is_empty())
                    .await
                    .with_context(|| format!("binding ingress {addr}"))?,
                secure,
            ));
        }
    }
    let keys = if config.gateways.is_empty() {
        tls::start(config, operator)?
    } else if let Some(name) = &member {
        tls::shared(t.clone(), config, operator, name).await?
    } else {
        tls::Keys::default()
    };
    let g = Arc::new(Gateway {
        t,
        config: config.clone(),
        table: Default::default(),
        keys,
        member,
        requests: Arc::new(Semaphore::new(48)),
        connections: Arc::new(Semaphore::new(256)),
        turn: AtomicUsize::new(0),
    });
    g.install(Some(plan));
    if let Some(listener) = relay {
        eprintln!(
            "Locker / {}   private gateway {}",
            g.member.as_ref().unwrap(),
            listener.local_addr()?
        );
        tokio::spawn(g.clone().inbound(listener));
    }
    for (listener, secure) in sockets {
        eprintln!(
            "Locker / {}   {}",
            if secure { "HTTPS" } else { "HTTP" },
            listener.local_addr()?
        );
        tokio::spawn(g.clone().listen(listener, secure));
    }
    Ok(g)
}

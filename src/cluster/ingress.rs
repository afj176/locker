//! Stable TCP listeners survive changes in membership. A connection holds a
//! reference to exactly one generation until both directions finish.
use super::{Live, lease::Endpoint};
use anyhow::{Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    runtime::{Builder, Runtime},
    sync::Semaphore,
    task::JoinHandle,
    time::timeout,
};

type Routes = Arc<RwLock<BTreeMap<u16, Vec<Arc<Endpoint>>>>>;
pub(super) struct Ingress {
    tasks: BTreeMap<u16, JoinHandle<()>>,
    table: Routes,
    limit: Arc<Semaphore>,
    pool: Runtime,
}

impl Ingress {
    pub fn new() -> Result<Self> {
        Ok(Self {
            tasks: BTreeMap::new(),
            table: Routes::default(),
            limit: Arc::new(Semaphore::new(1024)),
            pool: Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()?,
        })
    }

    pub fn reserve(&mut self, ports: &BTreeSet<u16>) -> Result<()> {
        let mut new = vec![];
        for &port in ports {
            if !self.tasks.contains_key(&port) {
                let listener = self
                    .pool
                    .block_on(TcpListener::bind((Ipv4Addr::LOCALHOST, port)))
                    .with_context(|| format!("reserving 127.0.0.1:{port}"))?;
                new.push((port, listener));
            }
        }
        for (port, listener) in new {
            self.tasks.insert(
                port,
                self.pool.spawn(forward(
                    listener,
                    port,
                    self.table.clone(),
                    self.limit.clone(),
                )),
            );
        }
        Ok(())
    }

    pub fn publish(&self, live: &Live) {
        let mut map = BTreeMap::<_, Vec<_>>::new();
        for lease in live.values() {
            for &port in lease.endpoint.ports.keys() {
                map.entry(port).or_default().push(lease.endpoint.clone());
            }
        }
        *self.table.write().unwrap() = map;
    }
    pub fn retain(&mut self, ports: &BTreeSet<u16>) {
        self.tasks.retain(|p, task| {
            if ports.contains(p) {
                return true;
            }
            task.abort();
            false
        });
    }
}

async fn forward(listener: TcpListener, port: u16, table: Routes, limit: Arc<Semaphore>) {
    let mut cursor = 0usize;
    loop {
        let Ok((mut client, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            continue;
        };
        let endpoints = {
            let routes = table.read().unwrap();
            let Some(members) = routes.get(&port) else {
                continue;
            };
            let mut list: Vec<_> = members.iter().filter(|e| e.ready()).cloned().collect();
            let n = list.len();
            if n == 0 {
                continue;
            }
            list.rotate_left(cursor % n);
            cursor = cursor.wrapping_add(1);
            list
        };
        tokio::spawn(async move {
            let _permit = permit;
            let mut candidates = endpoints.into_iter();
            while let Some(endpoint) = candidates.next() {
                let addr = (Ipv4Addr::LOCALHOST, endpoint.ports[&port]);
                if let Ok(Ok(mut worker)) =
                    timeout(Duration::from_secs(1), TcpStream::connect(addr)).await
                {
                    drop(candidates);
                    let _ = client.set_nodelay(true);
                    let _ = worker.set_nodelay(true);
                    // After any bytes may have crossed, never replay the request.
                    let _ = copy_bidirectional(&mut client, &mut worker).await;
                    drop(endpoint);
                    return;
                }
            }
        });
    }
}

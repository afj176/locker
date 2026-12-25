//! Namespace handles and per-network service discovery. Addresses never depend
//! on the sorted position of a service in a revised Compose file.
use super::link;
use anyhow::{Context, Result, ensure};
use locker_core::Project;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io,
    net::Ipv4Addr,
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::Command,
    sync::atomic::{AtomicU32, Ordering},
    thread,
};

#[derive(Default)]
pub struct Bridges {
    networks: BTreeMap<String, u8>,
    paused: BTreeSet<String>,
    endpoints: BTreeSet<Ipv4Addr>,
    services: BTreeMap<String, u8>,
}

#[derive(Default)]
pub struct Topology(
    BTreeMap<String, BTreeMap<String, Ipv4Addr>>,
    BTreeSet<String>,
);

impl Bridges {
    pub fn paused(&self) -> &BTreeSet<String> {
        &self.paused
    }

    pub fn toggle(&mut self, topology: &Topology, name: &str, pause: bool) -> Result<()> {
        ensure!(
            topology.0.values().any(|nets| nets.contains_key(name)),
            "unknown project bridge"
        );
        ensure!(
            self.paused.contains(name) != pause,
            "bridge state changed, refresh first"
        );
        link::set_bridge(self.networks[name], !pause)?;
        if pause {
            self.paused.insert(name.into());
        } else {
            self.paused.remove(name);
        }
        Ok(())
    }

    pub fn prepare(
        &mut self,
        project: &Project,
        old: Option<&Topology>,
        keep: &BTreeSet<String>,
    ) -> Result<Topology> {
        let mut topo = Topology::default();
        if !project.bridged() {
            return Ok(topo);
        }
        link::no_forwarding()?;
        let endpoints = project
            .workload()
            .services
            .iter()
            .filter(|(_, s)| s.pooled() && !s.ports.is_empty());
        for (name, spec) in project.services().iter().chain(endpoints) {
            let vip = project.workload().services.contains_key(name) && spec.pooled();
            // Keep the live address until its replacement passes readiness.
            // Two banks per instance suffice for arbitrarily many updates.
            let alternate = !vip
                && spec.pooled()
                && (old.is_some_and(|o| o.1.contains(name))
                    ^ (old.is_some_and(|o| o.0.contains_key(name)) && !keep.contains(name)));
            if alternate {
                topo.1.insert(name.clone());
            }
            let key = if vip {
                format!("{name}.vip")
            } else if alternate {
                format!("{name}.alt")
            } else {
                name.clone()
            };
            let next = self.services.len() + 2;
            let id = if let Some(id) = self.services.get(&key) {
                *id
            } else {
                ensure!(next <= 254, "project address pool full");
                self.services.insert(key, next as u8);
                next as u8
            };
            let mut nets: Vec<&str> = spec.networks.keys().map(String::as_str).collect();
            if nets.is_empty() && !spec.isolated {
                nets.push("default");
            }
            let mut addresses = BTreeMap::new();
            for net in nets {
                let num = if let Some(num) = self.networks.get(net) {
                    *num
                } else {
                    ensure!(self.networks.len() < 254, "project network pool full");
                    let num = self.networks.len() as u8 + 1;
                    link::bridge(num)?;
                    self.networks.insert(net.into(), num);
                    num
                };
                let ip = Ipv4Addr::new(10, 219, num, id);
                if vip && !self.endpoints.contains(&ip) {
                    link::address(&format!("br{num}"), ip)?;
                    self.endpoints.insert(ip);
                }
                addresses.insert(net.into(), ip);
            }
            topo.0.insert(name.clone(), addresses);
        }
        Ok(topo)
    }
}
impl Topology {
    pub fn addresses(&self, name: &str) -> Option<&BTreeMap<String, Ipv4Addr>> {
        self.0.get(name)
    }

    pub fn endpoints(&self, service: &str) -> impl Iterator<Item = Ipv4Addr> + '_ {
        self.0
            .get(service)
            .into_iter()
            .flat_map(|nets| nets.values().copied())
    }
    pub fn summary(&self, name: &str) -> String {
        self.0
            .get(name)
            .map(|nets| {
                nets.iter()
                    .map(|(net, addr)| format!("{net}={addr}"))
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default()
    }
    pub fn target(&self, name: &str) -> Ipv4Addr {
        self.0
            .get(name)
            .and_then(|m| m.values().next().copied())
            .unwrap_or(Ipv4Addr::LOCALHOST)
    }
    pub fn hosts(&self, project: &Project, viewer: &str) -> Result<String> {
        use std::fmt::Write;
        let mut hosts = String::from("127.0.0.1 localhost\n");
        let mut records = BTreeMap::<&str, (&str, BTreeSet<Ipv4Addr>)>::new();
        for (name, spec) in project.services() {
            if self.0.is_empty() {
                writeln!(hosts, "127.0.0.1 {name}")?;
                continue;
            }
            let service = project.logical(name);
            for (net, ip) in &self.0[name] {
                if !self.0[viewer].contains_key(net) {
                    continue;
                }
                let endpoint = if spec.pooled() && !spec.ports.is_empty() {
                    self.0[service][net]
                } else {
                    *ip
                };
                if spec.pooled() {
                    writeln!(hosts, "{ip} {name}")?;
                }
                for alias in std::iter::once(service).chain(
                    spec.networks
                        .get(net)
                        .into_iter()
                        .flatten()
                        .map(String::as_str),
                ) {
                    let (owner, ips) = records.entry(alias).or_insert((service, BTreeSet::new()));
                    ensure!(
                        *owner == service,
                        "ambiguous network alias {alias} visible to {viewer}"
                    );
                    if ips.is_empty() || (spec.pooled() && spec.ports.is_empty()) {
                        ips.insert(endpoint);
                    }
                }
            }
        }
        for (alias, (_, ips)) in records {
            for ip in ips {
                writeln!(hosts, "{ip} {alias}")?;
            }
        }
        Ok(hosts)
    }

    pub fn attach(&self, name: &str, online: bool) -> Result<(Option<File>, Option<File>)> {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let Some(nets) = self.0.get(name) else {
            ensure!(!online, "missing private network");
            return Ok((None, None));
        };
        let ns = thread::spawn(|| -> io::Result<File> {
            // SAFETY: only this temporary thread enters a new network namespace.
            if unsafe { libc::unshare(libc::CLONE_NEWNET) } < 0 {
                return Err(io::Error::last_os_error());
            }
            File::open("/proc/thread-self/ns/net")
        })
        .join()
        .ok()
        .context("network setup thread exited")??;
        let ips: Vec<_> = nets.values().copied().collect();
        for (i, ip) in ips.iter().enumerate() {
            let host = format!("v{}", NEXT.fetch_add(1, Ordering::Relaxed));
            link::pair(&host, &format!("eth{i}"), *ip, ns.as_raw_fd())?;
        }
        let handle = ns.try_clone()?;
        let tap = thread::spawn(move || -> Result<_> {
            enter(&handle)?;
            link::configure(&ips)?;
            online.then(link::uplink).transpose()
        })
        .join()
        .ok()
        .context("interface setup thread exited")??;
        Ok((Some(ns), tap))
    }
}

fn enter(file: &File) -> io::Result<()> {
    // SAFETY: the descriptor is held open and the kernel verifies its type.
    if unsafe { libc::setns(file.as_raw_fd(), libc::CLONE_NEWNET) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
pub fn join(cmd: &mut Command, ns: Option<&File>) -> Result<()> {
    if let Some(ns) = ns {
        let handle = ns.try_clone()?;
        // SAFETY: setns is a Linux syscall on an already open namespace FD.
        unsafe {
            cmd.pre_exec(move || enter(&handle));
        }
    }
    Ok(())
}

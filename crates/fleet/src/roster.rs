//! Public, replicated membership. IDs are monotonically allocated, including
//! when an old name is enrolled again. Only the operator writes private tickets.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, net::SocketAddr};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    pub id: u64,
    pub addr: SocketAddr,
    pub pin: String,
    pub ca: Vec<u8>,
    pub voter: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roster {
    pub epoch: u64,
    pub genesis: u64,
    pub serial: u64,
    pub members: BTreeMap<String, Peer>,
}

pub type Additions = BTreeMap<String, Peer>;

impl Roster {
    pub fn voters(&self) -> impl Iterator<Item = &String> {
        self.members.iter().filter(|(_, p)| p.voter).map(|(n, _)| n)
    }
    pub fn config(&self) -> (Vec<u64>, Vec<u64>) {
        let (v, l): (Vec<_>, Vec<_>) = self.members.values().partition(|p| p.voter);
        (
            v.iter().map(|p| p.id).collect(),
            l.iter().map(|p| p.id).collect(),
        )
    }
    pub fn addresses(&self) -> BTreeMap<String, SocketAddr> {
        self.members
            .iter()
            .map(|(n, p)| (n.clone(), p.addr))
            .collect()
    }
    pub fn check_peers(&self, peers: &BTreeMap<String, SocketAddr>) -> Result<()> {
        ensure!(
            !peers.is_empty(),
            "native deployment requires cluster.peers"
        );
        for (n, addr) in peers {
            ensure!(
                locker_core::valid_name(n) && n != "operator",
                "Invalid peer name"
            );
            if let Some(p) = self.members.get(n) {
                ensure!(
                    p.addr == *addr,
                    "drain and remove {n} before changing its address"
                );
            } else {
                ensure!(
                    self.members.values().all(|p| p.addr != *addr),
                    "drain the old occupant of {addr} before reuse"
                );
            }
        }
        Ok(())
    }
}

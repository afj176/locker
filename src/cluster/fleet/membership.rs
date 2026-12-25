//! Public, replicated membership. IDs are monotonically allocated, including
//! when an old name is enrolled again. Only the operator writes private tickets.
use super::*;
use schedule::Budget;
use std::net::SocketAddr;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Peer {
    pub id: u64,
    pub addr: SocketAddr,
    pub pin: String,
    pub ca: Vec<u8>,
    pub voter: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Roster {
    pub epoch: u64,
    pub genesis: u64,
    pub serial: u64,
    pub members: BTreeMap<String, Peer>,
}

pub(super) type Additions = BTreeMap<String, Peer>;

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
    pub fn majority(&self, s: &state::Data) -> bool {
        self.voters().filter(|n| s.health(n).is_some()).count() > self.voters().count() / 2
    }
    pub fn live(&self, s: &state::Data) -> BTreeMap<String, Budget> {
        self.voters()
            .filter_map(|n| {
                let h = s.health(n)?;
                let mut b = h.budget;
                b.resident = s.last_storage != 0 && h.synced >= s.last_storage;
                b.standby_risk = s.risk(n, h);
                Some((n.clone(), b))
            })
            .collect()
    }
    pub fn addresses(&self) -> BTreeMap<String, SocketAddr> {
        self.members
            .iter()
            .map(|(n, p)| (n.clone(), p.addr))
            .collect()
    }
    pub fn check_target(&self, spec: &Cluster) -> Result<()> {
        self.check_peers(&spec.peers)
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
    pub fn check_additions(&self, spec: &Cluster, add: &Additions) -> Result<()> {
        let missing = spec.peers.keys().filter(|n| !self.members.contains_key(*n));
        ensure!(
            missing.eq(add.keys()),
            "ticket list differs from membership plan"
        );
        let mut pins: BTreeSet<_> = self.members.values().map(|p| &p.pin).collect();
        for (i, (n, p)) in add.iter().enumerate() {
            ensure!(
                p.id == self.serial + i as u64 + 1
                    && !p.voter
                    && p.addr == spec.peers[n]
                    && pins.insert(&p.pin)
                    && p.pin.len() == 43
                    && p.ca.len() < 2048,
                "invalid invitation for {n}"
            );
            rustls::RootCertStore::empty()
                .add(rustls::pki_types::CertificateDer::from(p.ca.clone()))?;
        }
        Ok(())
    }
    pub fn actions(&self, spec: &Cluster) -> BTreeMap<String, &'static str> {
        let mut changes = BTreeMap::new();
        for (name, p) in &self.members {
            if !spec.peers.contains_key(name) {
                changes.insert(
                    name.clone(),
                    if p.voter {
                        "drain and remove"
                    } else {
                        "cancel invitation"
                    },
                );
            } else if !p.voter {
                changes.insert(name.clone(), "await join");
            }
        }
        for n in spec.peers.keys().filter(|n| !self.members.contains_key(*n)) {
            changes.insert(n.clone(), "invite");
        }
        changes
    }
}

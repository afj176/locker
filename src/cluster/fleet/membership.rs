//! Public, replicated membership. IDs are monotonically allocated, including
//! when an old name is enrolled again. Only the operator writes private tickets.
//! The membership itself is in the `locker-fleet` crate. What a node concludes
//! from it and from the state of its peers is here.
use super::*;
pub(super) use locker_fleet::{Additions, Roster};
use schedule::Budget;

pub(super) trait Members {
    fn majority(&self, s: &state::Data) -> bool;
    fn live(&self, s: &state::Data) -> BTreeMap<String, Budget>;
    fn check_target(&self, spec: &Cluster) -> Result<()>;
    fn check_additions(&self, spec: &Cluster, add: &Additions) -> Result<()>;
    fn actions(&self, spec: &Cluster) -> BTreeMap<String, &'static str>;
}

impl Members for Roster {
    fn majority(&self, s: &state::Data) -> bool {
        self.voters().filter(|n| s.health(n).is_some()).count() > self.voters().count() / 2
    }
    fn live(&self, s: &state::Data) -> BTreeMap<String, Budget> {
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
    fn check_target(&self, spec: &Cluster) -> Result<()> {
        self.check_peers(&spec.peers)
    }
    fn check_additions(&self, spec: &Cluster, add: &Additions) -> Result<()> {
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
    fn actions(&self, spec: &Cluster) -> BTreeMap<String, &'static str> {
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

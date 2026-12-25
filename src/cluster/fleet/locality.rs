//! The committed preference order is shared by writes, repair and collection.
//! A missing domain is its own failure domain. Disk telemetry is only live
//! admission information and never changes replay or authorizes deletion.
use super::*;

pub(super) fn order(c: &Cluster) -> Vec<String> {
    let mut names: Vec<_> = c.peers.keys().cloned().collect();
    names.sort_by_key(|n| std::cmp::Reverse(c.storage_nodes.get(n).map_or(0, |s| s.priority)));
    let mut first = Vec::new();
    let mut extra = Vec::new();
    let mut seen = BTreeSet::new();
    for n in names {
        let domain = c
            .storage_nodes
            .get(&n)
            .and_then(|s| s.domain.as_deref())
            .unwrap_or(&n);
        if seen.insert(domain.to_owned()) {
            first.push(n);
        } else {
            extra.push(n);
        }
    }
    first.extend(extra);
    first
}

pub(super) fn ranked(w: &state::World, roster: &membership::Roster) -> Vec<String> {
    let mut voters: Vec<_> = roster.voters().cloned().collect();
    if !w.storage_order.is_empty() {
        voters.sort_by_key(|n| {
            w.storage_order
                .iter()
                .position(|p| p == n)
                .unwrap_or(usize::MAX)
        });
    }
    voters
}

pub(super) fn enough(b: &schedule::Budget, min: u64) -> bool {
    min == 0 || (!b.pressure && b.disk_mib.is_some_and(|m| m >= min))
}
pub(super) fn candidates(
    c: &Cluster,
    live: Option<&BTreeMap<String, schedule::Budget>>,
) -> Vec<String> {
    let mut available = order(c);
    available.retain(|n| {
        c.storage_nodes
            .get(n)
            .and_then(|d| d.capacity_mib)
            .is_none_or(|m| m >= c.storage_policy.min_free_mib)
    });
    if let Some(live) = live {
        available.retain(|n| {
            live.get(n)
                .is_some_and(|b| enough(b, c.storage_policy.min_free_mib))
        });
    }
    available.truncate(c.storage_policy.replicas.unwrap_or(available.len()));
    available
}
pub(super) fn allowed(s: &state::Data, n: &str) -> bool {
    let floor = s.world.policy.min_free_mib;
    floor == 0 || s.health(n).is_some_and(|h| enough(&h.budget, floor))
}

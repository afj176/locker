//! Deterministic reservations. Treat limits as the default request and keep
//! an existing feasible placement ahead of a marginally better new one.
use super::{Cluster, Placement, Project, Slot, slots};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub(super) struct Budget {
    pub cpu: u32,
    pub ram: u32,
    pub free: u32,
    #[serde(default)]
    pub disk_mib: Option<u64>,
    #[serde(default)]
    pub resident: bool,
    #[serde(skip)]
    pub standby_risk: u8,
    #[serde(default)]
    pub pressure: bool,
}
impl Budget {
    pub fn detect() -> Self {
        let mem = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let mb = |key: &str| {
            mem.lines()
                .find_map(|l| l.strip_prefix(key))
                .and_then(|s| s.split_whitespace().next()?.parse::<u64>().ok())
                .map(|n| (n / 1024).min(u32::MAX as u64) as u32)
                .unwrap_or(0)
        };
        let mut cpu = std::thread::available_parallelism().map_or(1, usize::from) as u32 * 1000;
        let mut ram = mb("MemTotal:");
        let mut free = mb("MemAvailable:");
        if let Ok(cg) = std::fs::read_to_string("/proc/self/cgroup")
            && let Some(path) = cg.lines().find_map(|l| l.strip_prefix("0::/"))
        {
            let root = std::path::Path::new("/sys/fs/cgroup");
            let dir = root.join(path);
            for parent in dir.ancestors().take_while(|p| p.starts_with(root)) {
                let read =
                    |name: &str| std::fs::read_to_string(parent.join(name)).unwrap_or_default();
                let value = |name: &str| read(name).trim().parse::<u64>().ok();
                if let Some(limit) = value("memory.max") {
                    ram = ram.min((limit / 1048576).min(u32::MAX as u64) as u32);
                    free = free.min(
                        (limit.saturating_sub(value("memory.current").unwrap_or(0)) / 1048576)
                            .min(u32::MAX as u64) as u32,
                    );
                }
                if let Some((max, period)) = read("cpu.max").trim().split_once(' ')
                    && let (Ok(max), Ok(period)) = (max.parse::<u64>(), period.parse::<u64>())
                    && period > 0
                {
                    cpu = cpu.min((max.saturating_mul(1000) / period).min(u32::MAX as u64) as u32);
                }
            }
        }
        Self {
            cpu,
            ram,
            free,
            ..Default::default()
        }
    }
}
struct Host {
    name: String,
    labels: BTreeSet<String>,
    max: Budget,
    slots: u16,
    cpu: u32,
    ram: u32,
    new_ram: u32,
    used: u16,
}
struct Task {
    slot: Slot,
    eligible: Vec<usize>,
    local: BTreeSet<usize>,
    recovery: BTreeMap<usize, u8>,
    cpu: u32,
    ram: u32,
}
fn ratio(n: u32, d: u32) -> u64 {
    u64::from(n) * 1_000_000 / u64::from(d.max(1))
}

pub(super) fn place(
    project: &Project,
    spec: &Cluster,
    live: Option<&BTreeMap<String, Budget>>,
    keep: &Placement,
) -> Result<Placement> {
    assign(project, spec, live, keep, Mode::Place)
}
pub(super) fn balanced(
    project: &Project,
    spec: &Cluster,
    live: Option<&BTreeMap<String, Budget>>,
    keep: &Placement,
) -> Result<Placement> {
    assign(project, spec, live, keep, Mode::Balance)
}

pub(super) fn maintain(
    project: &Project,
    spec: &Cluster,
    live: &BTreeMap<String, Budget>,
    keep: &Placement,
) -> Result<Placement> {
    assign(project, spec, Some(live), keep, Mode::Maintain)
}

pub(super) fn recover(
    spec: &super::state::Revision,
    live: &BTreeMap<String, Budget>,
    state: &super::state::Data,
) -> Result<Placement> {
    let d = &spec.deployment;
    assign(
        &d.bundle.project,
        &d.cluster,
        Some(live),
        &spec.placement(),
        Mode::Repair(state),
    )
}

enum Mode<'a> {
    Repair(&'a super::state::Data),
    Place,
    Balance,
    Maintain,
}

fn assign(
    project: &Project,
    spec: &Cluster,
    live: Option<&BTreeMap<String, Budget>>,
    keep: &Placement,
    mode: Mode<'_>,
) -> Result<Placement> {
    let mut hosts = hosts(spec, live);
    assign_tasks(project, spec, live, keep, mode, &mut hosts)
}
fn hosts(spec: &Cluster, live: Option<&BTreeMap<String, Budget>>) -> Vec<Host> {
    let mut hosts = Vec::new();
    for (name, &slots) in &spec.nodes {
        let cap = spec.capacity.get(name).cloned().unwrap_or_default();
        let mut max = if let Some(stats) = live {
            let Some(actual) = stats.get(name) else {
                continue;
            };
            *actual
        } else {
            Budget {
                cpu: u32::MAX,
                ram: u32::MAX,
                free: u32::MAX,
                ..Default::default()
            }
        };
        max.cpu = max.cpu.min(cap.cpu_millis.unwrap_or(u32::MAX));
        max.ram = max.ram.min(cap.memory_mb.unwrap_or(u32::MAX));
        hosts.push(Host {
            name: name.clone(),
            labels: cap.labels,
            max,
            slots,
            cpu: 0,
            ram: 0,
            new_ram: 0,
            used: 0,
        });
    }
    hosts
}

fn resources(project: &Project, spec: &Cluster, slot: &Slot) -> (locker_core::Resources, u32, u32) {
    let s = &project.workload().services[&slot.service];
    spec.reservation(&slot.service, s)
}

// Warm processes are soft reservations. Active tasks always have first
// claim. Use the same slot, label, disk and CPU/RAM limits as a promotion.
pub(super) fn standbys(
    project: &Project,
    spec: &Cluster,
    live: Option<&BTreeMap<String, Budget>>,
    placement: &Placement,
) -> BTreeMap<String, Vec<String>> {
    let count = spec.storage_policy.warm_standbys;
    let mut out = BTreeMap::new();
    if count == 0 {
        return out;
    }
    let mut pool = hosts(spec, live);
    for (slot, node) in placement {
        if let Some(h) = pool.iter_mut().find(|h| &h.name == node) {
            let (_, cpu, ram) = resources(project, spec, slot);
            h.used += 1;
            h.cpu = h.cpu.saturating_add(cpu);
            h.ram = h.ram.saturating_add(ram);
        }
    }
    let mut order = super::locality::order(spec);
    if spec.storage_policy.predictive_standbys
        && let Some(stats) = live
    {
        // Stable sorting preserves the configured storage and domain order for peers at equal risk.
        order.sort_by_key(|n| stats.get(n).map_or(u8::MAX, |b| b.standby_risk));
    }
    for (slot, writer) in placement {
        let Some(v) = project.workload().services[&slot.service].volumes.first() else {
            continue;
        };
        let (req, cpu, ram) = resources(project, spec, slot);
        let mut names = Vec::new();
        for name in &order {
            if writer == name {
                continue;
            }
            let Some(h) = pool.iter_mut().find(|h| &h.name == name) else {
                continue;
            };
            if !req.labels.is_subset(&h.labels)
                || h.used >= h.slots
                || cpu > h.max.cpu.saturating_sub(h.cpu)
                || ram > h.max.ram.saturating_sub(h.ram)
                || ram > h.max.free.saturating_sub(h.new_ram)
                || live.is_some()
                    && !super::locality::enough(&h.max, spec.storage_policy.min_free_mib)
                || spec
                    .storage_nodes
                    .get(name)
                    .and_then(|d| d.capacity_mib)
                    .is_some_and(|c| c < spec.storage_policy.min_free_mib)
            {
                continue;
            }
            h.used += 1;
            h.cpu += cpu;
            h.ram += ram;
            h.new_ram += ram;
            names.push(name.clone());
            if names.len() == count {
                break;
            }
        }
        out.insert(v.name.clone(), names);
    }
    out
}

fn assign_tasks(
    project: &Project,
    spec: &Cluster,
    live: Option<&BTreeMap<String, Budget>>,
    keep: &Placement,
    mode: Mode<'_>,
    hosts: &mut [Host],
) -> Result<Placement> {
    let owners = super::locality::candidates(spec, live);
    if !spec.storage.is_empty() && spec.storage_policy.min_free_mib != 0 {
        ensure!(
            owners.len() >= spec.storage_policy.replicas.unwrap_or_default(),
            "not enough voters above the {} MiB storage floor",
            spec.storage_policy.min_free_mib
        );
    }
    let mut tasks = vec![];
    for slot in slots(project) {
        let s = &project.workload().services[&slot.service];
        let (req, cpu, ram) = resources(project, spec, &slot);
        let eligible: Vec<_> = hosts
            .iter()
            .enumerate()
            .filter(|(_, h)| {
                req.labels.is_subset(&h.labels) && cpu <= h.max.cpu && ram <= h.max.ram
            })
            .map(|(i, _)| i)
            .collect();
        if spec.global.contains(&slot.service) {
            // Reserve a fixed task before searching for places for movable replicas.
            // Reuse the number on every surviving node, even if a new member
            // sorts before it. A repair can drop lost assignments but never
            // add a new task outside a health-checked rollout.
            let existing: BTreeMap<_, _> = keep
                .iter()
                .filter(|(k, _)| k.service == slot.service)
                .map(|(k, n)| (n, k.number))
                .collect();
            let reserved: BTreeSet<_> = eligible
                .iter()
                .filter_map(|&i| existing.get(&hosts[i].name).copied())
                .collect();
            let mut unused = (1..=64).filter(|id| !reserved.contains(id));
            for i in eligible {
                let number = match existing.get(&hosts[i].name) {
                    Some(&n) => n,
                    None if matches!(mode, Mode::Repair(_)) => continue,
                    None => unused.next().expect("validated roster fits the slot limit"),
                };
                tasks.push(Task {
                    slot: Slot {
                        service: slot.service.clone(),
                        number,
                    },
                    eligible: vec![i],
                    local: BTreeSet::new(),
                    recovery: BTreeMap::new(),
                    cpu,
                    ram,
                });
            }
            continue;
        }
        ensure!(
            !eligible.is_empty(),
            "no eligible node for {} ({} mCPU, {} MiB, labels {:?})",
            slot.service,
            cpu,
            ram,
            req.labels
        );
        // A healed peer should not force a second writer outage just to
        // improve locality. Continue balancing other tasks and evacuate
        // writers under disk pressure. Explicit plans still use all hosts.
        let eligible = if matches!(mode, Mode::Maintain)
            && !s.volumes.is_empty()
            && let Some(&i) = eligible.iter().find(|&&i| {
                keep.get(&slot) == Some(&hosts[i].name)
                    && super::locality::enough(&hosts[i].max, spec.storage_policy.min_free_mib)
            }) {
            vec![i]
        } else {
            eligible
        };
        let local = if spec.storage_policy.prefer_local && !s.volumes.is_empty() {
            eligible
                .iter()
                .copied()
                .filter(|&i| owners.contains(&hosts[i].name))
                .collect()
        } else {
            BTreeSet::new()
        };
        let mut recovery = BTreeMap::new();
        if let Mode::Repair(state) = mode
            && let Some(v) = s.volumes.first()
            && let Some(previous) = state.world.writer(&v.name)
            && !hosts.iter().any(|h| h.name == previous.node)
        {
            for &i in &eligible {
                if let Some(h) = state.health(&hosts[i].name) {
                    let damaged = h.storage.repairing
                        || h.storage.unresolved > 0
                        || h.storage.last_error.is_some();
                    let warm = h.warm.contains(&previous.key);
                    let unavailable =
                        !super::locality::enough(&h.budget, spec.storage_policy.min_free_mib);
                    let rank = if unavailable {
                        6
                    } else if damaged {
                        4
                    } else if h.synced > 0 {
                        0
                    } else {
                        2
                    };
                    let risk = if spec.storage_policy.predictive_standbys {
                        hosts[i].max.standby_risk.min(7)
                    } else {
                        0
                    };
                    recovery.insert(i, (rank + u8::from(!warm)) * 8 + risk);
                }
            }
        }
        tasks.push(Task {
            recovery,
            local,
            slot,
            eligible,
            cpu,
            ram,
        });
    }
    tasks.sort_by_key(|t| (t.eligible.len(), std::cmp::Reverse((t.ram, t.cpu))));
    let mut out = Placement::new();
    let mut remaining = 25000;
    ensure!(
        search(&tasks, hosts, keep, &mut out, &mut remaining),
        "no feasible placement found within the search budget. Check slots, available memory, CPU and labels"
    );
    if matches!(mode, Mode::Balance | Mode::Maintain) && !keep.is_empty() {
        improve(&tasks, hosts, keep, &mut out);
    }
    Ok(out)
}

fn search(
    tasks: &[Task],
    hosts: &mut [Host],
    keep: &Placement,
    out: &mut Placement,
    remaining: &mut u32,
) -> bool {
    let Some((t, rest)) = tasks.split_first() else {
        return true;
    };
    if *remaining == 0 {
        return false;
    }
    *remaining -= 1;
    let mut choices = vec![];
    for &i in &t.eligible {
        let h = &hosts[i];
        let moved = keep.get(&t.slot) != Some(&h.name);
        if h.used == h.slots
            || t.cpu > h.max.cpu - h.cpu
            || t.ram > h.max.ram - h.ram
            || (moved && t.ram > h.max.free.saturating_sub(h.new_ram))
        {
            continue;
        }
        let siblings = out
            .iter()
            .filter(|(slot, n)| slot.service == t.slot.service && **n == h.name)
            .count();
        let pressure = ratio(h.cpu + t.cpu, h.max.cpu)
            .max(ratio(h.ram + t.ram, h.max.ram))
            .max(ratio(u32::from(h.used + 1), u32::from(h.slots)));
        let remote = !t.local.is_empty() && !t.local.contains(&i);
        let cold = !t.local.is_empty() && !h.max.resident;
        choices.push((
            t.recovery.get(&i).copied().unwrap_or_default(),
            remote,
            moved,
            cold,
            siblings,
            pressure,
            h.used,
            i,
        ));
    }
    choices.sort();
    for (_, _, moved, _, _, _, _, i) in choices {
        let h = &mut hosts[i];
        h.used += 1;
        h.cpu += t.cpu;
        h.ram += t.ram;
        if moved {
            h.new_ram += t.ram;
        }
        out.insert(t.slot.clone(), h.name.clone());
        if search(rest, hosts, keep, out, remaining) {
            return true;
        }
        out.remove(&t.slot);
        let h = &mut hosts[i];
        h.used -= 1;
        h.cpu -= t.cpu;
        h.ram -= t.ram;
        if moved {
            h.new_ram -= t.ram;
        }
    }
    false
}

// Start with the feasible sticky placement. Each move strictly reduces the
// number of sibling pairs on the same host or (at equal spread) the sum of
// squared normalized loads. Live free RAM gates admission, never the score.
fn cost(cpu: u32, ram: u32, used: u16, h: &Host) -> i64 {
    [
        ratio(cpu, h.max.cpu),
        ratio(ram, h.max.ram),
        ratio(used.into(), h.slots.into()),
    ]
    .into_iter()
    .map(|r| (r * r) as i64)
    .sum()
}

fn improve(tasks: &[Task], hosts: &mut [Host], keep: &Placement, out: &mut Placement) {
    let mut counts = vec![BTreeMap::<&str, i32>::new(); hosts.len()];
    for t in tasks {
        let i = t
            .eligible
            .iter()
            .copied()
            .find(|&i| hosts[i].name == out[&t.slot])
            .unwrap();
        *counts[i].entry(&t.slot.service).or_default() += 1;
    }
    // Bound work even for complicated multi-service plans.
    for _ in 0..4 {
        let mut changed = false;
        for t in tasks {
            let name = t.slot.service.as_str();
            let i = t
                .eligible
                .iter()
                .copied()
                .find(|&i| hosts[i].name == out[&t.slot])
                .unwrap();
            let src = &hosts[i];
            let saved = cost(src.cpu, src.ram, src.used, src)
                - cost(src.cpu - t.cpu, src.ram - t.ram, src.used - 1, src);
            let mut best = (0, 0, i);
            for &j in &t.eligible {
                let dst = &hosts[j];
                if i == j
                    || (t.local.contains(&i) && !t.local.contains(&j))
                    || dst.used == dst.slots
                    || t.cpu > dst.max.cpu - dst.cpu
                    || t.ram > dst.max.ram - dst.ram
                    || (keep.get(&t.slot) != Some(&dst.name)
                        && t.ram > dst.max.free.saturating_sub(dst.new_ram))
                {
                    continue;
                }
                let spread = counts[i][name] - 1 - counts[j].get(name).copied().unwrap_or(0);
                let gain = saved + cost(dst.cpu, dst.ram, dst.used, dst)
                    - cost(dst.cpu + t.cpu, dst.ram + t.ram, dst.used + 1, dst);
                if (spread, gain) > (best.0, best.1) {
                    best = (spread, gain, j);
                }
            }
            let j = best.2;
            if j == i {
                continue;
            }
            changed = true;
            *counts[i].get_mut(name).unwrap() -= 1;
            *counts[j].entry(name).or_default() += 1;
            let src = &mut hosts[i];
            src.cpu -= t.cpu;
            src.ram -= t.ram;
            src.used -= 1;
            if keep.get(&t.slot) != Some(&src.name) {
                src.new_ram -= t.ram;
            }
            let dst = &mut hosts[j];
            dst.cpu += t.cpu;
            dst.ram += t.ram;
            dst.used += 1;
            if keep.get(&t.slot) != Some(&dst.name) {
                dst.new_ram += t.ram;
            }
            out.insert(t.slot.clone(), dst.name.clone());
        }
        if !changed {
            break;
        }
    }
}

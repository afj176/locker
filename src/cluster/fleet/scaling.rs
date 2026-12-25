//! The leader observes smoothed connection demand. The journal records a
//! count and a feasible assignment, never a locally measured load sample.
use super::*;
use locker_core::{Autoscale, Workload};
use state::{Change, Data, Revision};

pub(super) fn resize(project: &Project, sizes: &BTreeMap<String, u16>) -> Result<Project> {
    let mut services = project.workload().services.clone();
    for (name, n) in sizes {
        services
            .get_mut(name)
            .context("unknown scaled service")?
            .replicas = *n;
    }
    let next = Project::try_from(Workload::new(project.name(), services))?;
    next.validate_execution()?;
    Ok(next)
}

// A reapply or release change preserves warm capacity, constrained by the
// updated bounds. Removing the policy restores the explicit replicas count.
pub fn carry(d: &mut Deployment, old: &Deployment) -> Result<()> {
    let mut sizes = BTreeMap::new();
    for (name, p) in &d.cluster.autoscale {
        if old.cluster.autoscale.contains_key(name)
            && let Some(s) = old.bundle.project.workload().services.get(name)
        {
            let n = s.replicas.clamp(p.min, p.max);
            if d.bundle.project.workload().services[name].replicas != n {
                sizes.insert(name.clone(), n);
            }
        }
    }
    if !sizes.is_empty() {
        d.bundle.project = resize(&d.bundle.project, &sizes)?;
        d.cluster.validate(&d.bundle.project)?;
    }
    Ok(())
}

pub fn scaled(d: &Deployment, name: &str, n: u16) -> Result<Deployment> {
    let p = d
        .cluster
        .autoscale
        .get(name)
        .context("missing scaling policy")?;
    ensure!((p.min..=p.max).contains(&n), "out of bounds scale");
    let project = resize(&d.bundle.project, &BTreeMap::from([(name.to_owned(), n)]))?;
    d.cluster.validate(&project)?;
    Ok(Deployment {
        cluster: d.cluster.clone(),
        bundle: Bundle {
            project,
            files: d.bundle.files.clone(),
            bind_root: d.bundle.bind_root.clone(),
        },
    })
}

fn demand(s: &Data, r: &Revision, name: &str) -> u64 {
    r.tasks
        .iter()
        .filter(|t| t.slot.service == name)
        .map(|t| traffic::aggregate(s, t).demand_milli)
        .fold(0, u64::saturating_add)
}

fn desired(p: &Autoscale, current: u16, load: u64) -> u16 {
    let target = u64::from(p.target_connections) * 1000;
    let next = load.div_ceil(target).clamp(p.min.into(), p.max.into()) as u16;
    // Leave headroom on a reduction. Don't oscillate at a boundary.
    if next < current && load * 5 > u64::from(next) * target * 4 {
        current
    } else {
        next
    }
}

#[derive(Default)]
pub(super) struct Controller {
    revision: (u64, u64),
    windows: BTreeMap<String, (bool, Instant)>,
}

impl Controller {
    fn observe(
        &mut self,
        name: &str,
        current: u16,
        next: u16,
        p: &Autoscale,
        now: Instant,
    ) -> bool {
        if current == next {
            self.windows.remove(name);
            return false;
        }
        let up = next > current;
        let window = self.windows.entry(name.to_owned()).or_insert((up, now));
        if window.0 != up {
            *window = (up, now);
        }
        let delay = if up {
            p.scale_up_seconds
        } else {
            p.scale_down_seconds
        };
        now.duration_since(window.1) >= Duration::from_secs(delay)
    }

    pub fn decide(
        &mut self,
        s: &Data,
        r: &Revision,
        live: &BTreeMap<String, schedule::Budget>,
        voters: usize,
    ) -> Result<Option<Change>> {
        let d = &r.deployment;
        let revision = (s.term, s.world.index);
        if self.revision != revision {
            self.revision = revision;
            self.windows.clear();
        }
        if d.cluster.autoscale.is_empty() {
            return Ok(None);
        }
        if r.tasks.iter().any(|t| !s.ready(t))
            || live
                .keys()
                .any(|n| s.health(n).is_none_or(|h| h.applied < s.world.index))
        {
            self.windows.clear();
            return Ok(None);
        }
        let now = Instant::now();
        for (name, p) in &d.cluster.autoscale {
            let current = d.bundle.project.workload().services[name].replicas;
            let mut next = desired(p, current, demand(s, r, name));
            if next < current && live.len() < voters {
                next = current;
            }
            if !self.observe(name, current, next, p, now) {
                continue;
            }
            self.windows.remove(name);
            let keep = r.placement();
            // Admit as many replicas as fit without displacing healthy tasks.
            loop {
                let candidate = scaled(d, name, next)?;
                if let Ok(dest) =
                    schedule::place(&candidate.bundle.project, &d.cluster, Some(live), &keep)
                    && dest
                        .iter()
                        .all(|(slot, n)| keep.get(slot).is_none_or(|old| old == n))
                {
                    return Ok(Some(Change::Scale(
                        name.clone(),
                        next,
                        dest.into_iter().collect(),
                    )));
                }
                if next <= current + 1 {
                    break;
                }
                next -= 1;
            }
        }
        Ok(None)
    }
}

pub fn report(s: &Data, json: bool) -> Result<String> {
    let w = &s.world;
    let mut services = BTreeMap::new();
    let mut text = String::new();
    if let Some(active) = &w.active {
        let d = &active.deployment;
        for (name, svc) in &d.bundle.project.workload().services {
            if svc.ports.is_empty() {
                continue;
            }
            let load = demand(s, active, name);
            let p = d.cluster.autoscale.get(name);
            let ready = active
                .tasks
                .iter()
                .filter(|t| t.slot.service == *name && s.ready(t))
                .count();
            let replicas = active
                .tasks
                .iter()
                .filter(|t| t.slot.service == *name)
                .count() as u16;
            let target = p.map_or(replicas, |p| desired(p, replicas, load));
            if json {
                let rows:Vec<_> = active.tasks.iter().filter(|t|t.slot.service==*name).map(|t|serde_json::json!({
                    "replica":t.slot.number,"node":t.node,"ready":s.ready(t),"traffic":traffic::aggregate(s,t)
                })).collect();
                services.insert(name,serde_json::json!({"replicas":replicas,"global":d.cluster.global.contains(name),"ready":ready,"balance":d.cluster.balance,
                    "demand_milli":load,"suggested":target,"autoscale":p,"backends":rows}));
            } else {
                text.push_str(&format!(
                    "\n  {name}   {:?}   {ready}/{} ready   {:.2} connections   suggested {target}",
                    d.cluster.balance,
                    replicas,
                    load as f64 / 1000.
                ));
            }
        }
    }
    let ingress = w
        .active
        .as_ref()
        .and_then(|r| r.deployment.cluster.ingress.as_ref());
    if json {
        Ok(serde_json::to_string_pretty(
            &serde_json::json!({"leader":s.leader,"term":s.term,"revision":w.index,"deployment_id":w.id,
            "ingress":ingress,"controls":1,"balance":w.active.as_ref().map(|r|r.deployment.cluster.balance),
            "certificate_generation":w.ledger.cert.generation,
            "pending":w.next.is_some() || w.goal.is_some() || w.draining, "promoted":w.promoted,"error":w.error,"services":services}),
        )?)
    } else {
        if let Some(edge) = ingress {
            for route in &edge.routes {
                text.push_str(&format!(
                    "\n  {}{} -> {}",
                    route.host, route.path, route.service
                ));
                if let Some(candidate) = &route.canary {
                    text.push_str(&format!(
                        "   {candidate} {}% configured",
                        route.canary_percent
                    ));
                }
            }
        }
        Ok(format!("Locker / traffic{text}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fleet(replicas: u16, demand: u64) -> Data {
        let mut d = super::super::tests::deployment(
            &include_str!("../../../examples/rush-hour/locker.toml")
                .replace("replicas = 2", &format!("replicas = {replicas}")),
        );
        d.cluster.availability = None;
        let placement =
            schedule::place(&d.bundle.project, &d.cluster, None, &Placement::new()).unwrap();
        let mut s = Data::default();
        for node in d.cluster.peers.keys() {
            let mut h = state::Health::default();
            h.budget.cpu = 100;
            h.budget.free = 512;
            h.budget.ram = 512;
            s.record_health(node, h);
        }
        s.world
            .apply(Change::Begin(
                "blue".into(),
                Box::new(d),
                placement.into_iter().collect(),
            ))
            .unwrap();
        for _ in 0..replicas {
            s.world.apply(Change::Promote).unwrap();
        }
        for t in s.world.routes(8097) {
            let h = &mut s.stats.get_mut(&t.node).unwrap().1;
            h.ready.insert(t.key.clone());
            h.traffic.entry(t.key).or_default().demand_milli = demand;
        }
        s
    }

    #[test]
    fn a_new_term_restarts_the_window_and_a_partial_increase_preserves_placement() {
        let mut s = fleet(2, 5000);
        let active = s.world.active.as_ref().unwrap();
        let live = s.capacities();
        let mut c = Controller::default();
        let decide = |c: &mut Controller, s: &Data| c.decide(s, active, &live, 3).unwrap();
        assert!(decide(&mut c, &s).is_none());
        c.windows.get_mut("web").unwrap().1 -= Duration::from_secs(4);
        s.term += 1;
        assert!(decide(&mut c, &s).is_none());
        c.windows.get_mut("web").unwrap().1 -= Duration::from_secs(4);
        // Demand calls for four replicas, but only three fit at 100 mCPU per voter.
        let Some(Change::Scale(name, 3, dest)) = decide(&mut c, &s) else {
            panic!("expected a partial increase")
        };
        assert_eq!(name, "web");
        assert_eq!(dest.len(), 3);
        assert!(
            active
                .placement()
                .into_iter()
                .all(|entry| dest.contains(&entry))
        );
    }

    #[test]
    fn a_missing_idle_voter_cancels_a_pending_reduction() {
        let s = fleet(3, 0);
        let active = s.world.active.as_ref().unwrap();
        let live = s.capacities();
        let mut c = Controller::default();
        assert!(c.decide(&s, active, &live, 3).unwrap().is_none());
        c.windows.get_mut("web").unwrap().1 -= Duration::from_secs(4);
        // Simulate a fourth voter whose clients may still be generating load.
        assert!(c.decide(&s, active, &live, 4).unwrap().is_none());
        assert!(c.windows.is_empty());
        assert!(c.decide(&s, active, &live, 3).unwrap().is_none());
    }

    #[test]
    fn requires_sustained_load_and_headroom_to_shrink() {
        let p = Autoscale {
            min: 2,
            max: 4,
            target_connections: 2,
            scale_up_seconds: 1,
            scale_down_seconds: 4,
        };
        assert_eq!(desired(&p, 2, 4000), 2);
        assert_eq!(desired(&p, 2, 4001), 3);
        assert_eq!(desired(&p, 2, u64::MAX), 4);
        assert_eq!(desired(&p, 3, 3500), 3);
        assert_eq!(desired(&p, 4, 0), 2);
        let mut c = Controller::default();
        let now = Instant::now();
        let mut tick =
            |time: u64, next: u16| c.observe("web", 3, next, &p, now + Duration::from_secs(time));
        assert!(!tick(0, 4));
        assert!(!tick(1, 3));
        assert!(!tick(2, 4));
        assert!(tick(3, 4));
        assert!(!tick(4, 2));
        assert!(!tick(7, 2));
        assert!(tick(8, 2));
    }
}

use super::*;
use locker_core::ingress::Route;
use std::sync::Mutex;

#[derive(Default)]
struct State {
    clients: BTreeMap<IpAddr, Bucket>,
    credit: u16,
    failures: u8,
    paused: Option<Instant>,
}

struct Bucket {
    tokens: f64,
    seen: Instant,
}

pub(super) struct Rule {
    pub route: Route,
    pub stable: u16,
    pub canary: Option<u16>,
    state: Mutex<State>,
}

impl Rule {
    pub fn new(route: Route, ports: &BTreeMap<String, u16>) -> Self {
        Self {
            stable: ports[&route.service],
            canary: route.canary.as_ref().map(|s| ports[s]),
            route,
            state: Mutex::default(),
        }
    }

    pub fn matches(&self, host: &str, path: &str) -> bool {
        let prefix = &self.route.path;
        host == self.route.host
            && (prefix == "/"
                || path
                    .strip_prefix(prefix)
                    .is_some_and(|tail| tail.is_empty() || tail.starts_with('/')))
    }

    // One token per admitted request, keyed by the actual peer, never X-Forwarded-For.
    #[cfg(test)]
    pub fn choose(&self, ip: IpAddr, now: Instant) -> Option<u16> {
        self.select(ip, now, true)
    }

    pub fn select(&self, ip: IpAddr, now: Instant, local: bool) -> Option<u16> {
        let mut s = self.state.lock().unwrap();
        if local && let Some(rate) = self.route.rate_per_second {
            let burst = f64::from(self.route.burst.unwrap_or(rate));
            if s.clients.len() >= 4096 && !s.clients.contains_key(&ip) {
                s.clients
                    .retain(|_, b| now.saturating_duration_since(b.seen).as_secs() < 300);
                if s.clients.len() >= 4096 {
                    return None;
                }
            }
            let b = s.clients.entry(ip).or_insert(Bucket {
                tokens: burst,
                seen: now,
            });
            b.tokens = (b.tokens
                + now.saturating_duration_since(b.seen).as_secs_f64() * f64::from(rate))
            .min(burst);
            b.seen = b.seen.max(now);
            if b.tokens < 1.0 {
                return None;
            }
            b.tokens -= 1.0;
        }
        if let Some(port) = self.canary {
            if s.paused.is_some_and(|until| now < until) {
                return Some(self.stable);
            }
            s.credit += u16::from(self.route.canary_percent);
            if s.credit >= 100 {
                s.credit -= 100;
                return Some(port);
            }
        }
        Some(self.stable)
    }

    pub fn result(&self, success: bool, now: Instant) {
        let mut s = self.state.lock().unwrap();
        if s.paused.is_some_and(|until| now < until) {
            return;
        }
        if success {
            s.failures = 0;
            s.paused = None;
        } else {
            s.failures += 1;
            if s.failures >= 3 {
                eprintln!(
                    "Locker / {}{}   canary paused for 30s",
                    self.route.host, self.route.path
                );
                s.paused = Some(now + Duration::from_secs(30));
                s.failures = 0;
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Table {
    snapshot: Option<Box<Snapshot>>,
    pub rules: Vec<Arc<Rule>>,
}

impl Table {
    pub fn replace(&mut self, next: Option<Box<Snapshot>>) {
        if next == self.snapshot {
            return;
        }
        let mut rules = Vec::new();
        if let Some(plan) = &next {
            for r in &plan.config.routes {
                let rule = Rule::new(r.clone(), &plan.ports);
                let keep = self.rules.iter().find(|old| {
                    old.route == rule.route
                        && old.stable == rule.stable
                        && old.canary == rule.canary
                });
                rules.push(keep.cloned().unwrap_or_else(|| Arc::new(rule)));
            }
            rules.sort_by_key(|r| std::cmp::Reverse(r.route.path.len()));
        }
        self.rules = rules;
        self.snapshot = next;
    }
}

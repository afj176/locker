//! One receive budget per voter across every volume and pass. A 64 KiB
//! bucket permits one large page without spending idle credit on a burst.
use super::*;
use locker_core::StoragePolicy;

pub(super) const BURST: usize = 64 * 1024;
const NANOS: u128 = 1_000_000_000;

#[derive(Default)]
pub(super) struct Budget {
    // Byte-nanoseconds retain fractional credit on fast connections.
    tokens: u128,
    rate: u32,
    last: Option<Instant>,
}

impl Budget {
    fn request(&mut self, rate: u32, bytes: usize, now: Instant) -> Duration {
        debug_assert!(bytes <= BURST);
        if rate == 0 {
            self.last = None;
            self.tokens = 0;
            return Duration::ZERO;
        }
        let per_second = u128::from(rate) << 20;
        let elapsed = self
            .last
            .replace(now)
            .map_or(0, |t| now.duration_since(t).as_nanos());
        if self.rate != rate {
            self.rate = rate;
            self.tokens = 0;
        } else {
            self.tokens = (self.tokens + elapsed * per_second).min(BURST as u128 * NANOS);
        }
        let cost = bytes as u128 * NANOS;
        if cost > self.tokens {
            Duration::from_nanos((cost - self.tokens).div_ceil(per_second) as u64)
        } else {
            self.tokens -= cost;
            Duration::ZERO
        }
    }

    // Reserve before issuing requests. No storage mutex, Raft state guard or
    // connection is held across a sleep. Charge full pages even for short tails.
    pub async fn acquire(&mut self, rate: u32, bytes: usize) -> Duration {
        let start = Instant::now();
        loop {
            let wait = self.request(rate, bytes, Instant::now());
            if wait.is_zero() {
                return start.elapsed();
            }
            tokio::time::sleep(wait).await;
        }
    }
}

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Priority {
    #[default]
    Fixed,
    Idle,
    Normal,
    Yielding,
    Urgent,
}

pub(super) fn floor(p: &StoragePolicy) -> u32 {
    p.recovery_min_mib_per_sec
        .unwrap_or_else(|| (p.repair_mib_per_sec / 4).max(1))
}

// The leader observes acknowledged data writes, including the data path
// and Raft. A short hold lets followers see a spike between heartbeats.
pub(super) fn observe(s: &mut state::Data, elapsed: Duration) {
    let us = elapsed.as_micros().min(60_000_000) as u64;
    let average = &mut s.maintenance.write_ewma_us;
    *average = if *average == 0 {
        us
    } else {
        (*average * 7 + us) / 8
    };
    if us > s.world.policy.write_target_us.saturating_mul(2) {
        s.write_spike = Some(Instant::now());
    }
}

fn choose(
    p: &StoragePolicy,
    live: usize,
    voters: usize,
    writing: bool,
    slow: bool,
) -> (Priority, u32) {
    let max = p.repair_mib_per_sec;
    if !p.adaptive_recovery || max == 0 {
        return (Priority::Fixed, max);
    }
    let quorum = voters / 2 + 1;
    if live <= quorum.max(p.replicas.unwrap_or(quorum)) {
        return (Priority::Urgent, max);
    }
    if !writing {
        return (Priority::Idle, max);
    }
    if slow {
        return (Priority::Yielding, floor(p));
    }
    (Priority::Normal, max)
}

pub(super) fn rate(s: &mut state::Data, t: &Transport) -> u32 {
    let roster = t.directory();
    let live = roster
        .voters()
        .filter(|n| s.health(n).is_some() && locality::allowed(s, n))
        .count();
    let policy = &s.world.policy;
    let writing = s
        .last_write
        .is_some_and(|at| at.elapsed() < Duration::from_millis(300));
    let slow = s
        .leader
        .as_ref()
        .and_then(|n| {
            if *n == t.id.name {
                Some(&s.maintenance)
            } else {
                s.health(n).map(|h| &h.storage)
            }
        })
        .is_some_and(|m| m.write_ewma_us > policy.write_target_us || m.slow_writes);
    let (priority, rate) = choose(policy, live, roster.voters().count(), writing, slow);
    let m = &mut s.maintenance;
    if priority != m.recovery_priority {
        m.priority_changes += 1;
    }
    m.recovery_priority = priority;
    m.recovery_rate_mib = rate;
    if priority == Priority::Yielding {
        m.limited_batches += 1;
    }
    if priority == Priority::Urgent {
        m.urgent_batches += 1;
    }
    rate
}

// Recalculate between chunks. Keep making progress even if writes never stop.
// The short sleeps apply only to full checks, never incremental catch-up.
pub(super) fn window(policy: &StoragePolicy, age: Option<Duration>) -> (usize, Duration) {
    let (limit, pause) = match age.filter(|_| policy.adaptive_scrub) {
        Some(d) if d < Duration::from_millis(75) => (8, 6),
        Some(d) if d < Duration::from_millis(250) => (16, 3),
        _ => (
            policy.scrub_batch,
            if policy.adaptive_scrub { 1 } else { 2 },
        ),
    };
    (policy.scrub_batch.min(limit), Duration::from_millis(pause))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovery_adapts_to_write_latency_and_remaining_voters() {
        let mut p = StoragePolicy {
            replicas: Some(3),
            recovery_min_mib_per_sec: Some(4),
            ..Default::default()
        };
        assert_eq!(choose(&p, 5, 5, true, false), (Priority::Normal, 32));
        assert_eq!(choose(&p, 5, 5, true, true), (Priority::Yielding, 4));
        assert_eq!(choose(&p, 5, 5, false, true), (Priority::Idle, 32));
        assert_eq!(choose(&p, 3, 5, true, true), (Priority::Urgent, 32));
        p.adaptive_recovery = false;
        assert_eq!(choose(&p, 3, 5, true, true), (Priority::Fixed, 32));
    }
    #[test]
    fn single_budget_across_passes_limits_burst_and_reprices() {
        let mut b = Budget::default();
        let start = Instant::now();
        let wait = Duration::from_micros(62_500);
        assert_eq!(b.request(1, BURST, start), wait);
        assert!(b.request(1, BURST, start + wait).is_zero());
        assert_eq!(b.request(1, BURST, start + wait), wait);
        let later = start + Duration::from_secs(5);
        assert!(b.request(1, BURST, later).is_zero());
        assert_eq!(b.request(1, BURST, later), wait);
        assert_eq!(b.request(2, BURST, later), wait / 2);
        assert!(b.request(0, BURST, later).is_zero());
    }

    #[test]
    fn scrub_recovers_speed_after_write_burst_and_respects_user_limit() {
        let mut p = StoragePolicy::default();
        let busy = window(&p, Some(Duration::ZERO));
        let warm = window(&p, Some(Duration::from_millis(100)));
        let idle = window(&p, Some(Duration::from_secs(1)));
        assert!(busy.0 < warm.0 && warm.0 < idle.0);
        assert!(busy.1 > warm.1 && warm.1 > idle.1);
        assert_eq!(idle, window(&p, None));
        p.scrub_batch = 1;
        assert_eq!(window(&p, Some(Duration::ZERO)).0, 1);
        p.adaptive_scrub = false;
        assert_eq!(window(&p, Some(Duration::ZERO)), window(&p, None));
    }
}

//! Local, monotonic observations only. A suspicion can steer a soft reservation,
//! but can never grant a lease, change Raft membership or lower a write quorum.
use super::*;
use locker_core::StoragePolicy;

pub fn floor(limit: u64) -> u64 {
    (limit / 2).max(300)
}

pub fn cadence(p: &StoragePolicy) -> Duration {
    Duration::from_millis(p.failover_ms) / if p.adaptive_failover { 12 } else { 8 }
}

#[derive(Default)]
pub(super) struct Window {
    previous: Option<Instant>,
    limit: u64,
    count: u32,
    mean: u64,
    deviation: u64,
    peak: u64,
    disruption: Option<Instant>,
}

impl Window {
    // Account for both report spacing and echo age. A slow echo consumes
    // some of the expiry budget before we even receive the report.
    pub fn record(&mut self, sent: Instant, now: Instant, p: &StoragePolicy) {
        let period = cadence(p).as_millis() as u64;
        let limit = p.failover_ms;
        if self.limit != limit {
            *self = Self {
                limit,
                ..Default::default()
            };
        }
        let gap = self
            .previous
            .replace(now)
            .map_or(period, |last| now.duration_since(last).as_millis() as u64);
        let age = now.duration_since(sent).as_millis() as u64;
        let cost = gap.saturating_add(age).min(limit);
        if gap >= 3 * period || age >= 3 * period {
            self.disruption = Some(now);
        }
        if self.count == 0 {
            self.mean = cost;
        }
        self.deviation = (3 * self.deviation + self.mean.abs_diff(cost) + 2) / 4;
        self.mean = (7 * self.mean + cost + 4) / 8;
        self.peak = cost.max(15 * self.peak / 16);
        self.count = self.count.saturating_add(1);
    }

    fn expiry(&self, p: &StoragePolicy) -> u64 {
        if !p.adaptive_failover || self.count < 12 || self.limit != p.failover_ms {
            return p.failover_ms;
        }
        (3 * self.mean + 5 * self.deviation)
            .max(2 * self.peak)
            .clamp(floor(p.failover_ms), p.failover_ms)
    }

    fn unstable(&self, now: Instant) -> bool {
        self.disruption
            .is_some_and(|t| now.duration_since(t) < Duration::from_secs(5))
    }
}

// Forecast exhaustion from the smoothed decline in *usable* free space,
// including any configured packed-data budget. Sample at most once per second.
#[derive(Default)]
pub(super) struct Headroom {
    last: Option<(Instant, u64)>,
    // Smooth in KiB/s so a steady loss of 1 MiB/s survives averaging.
    rate_kib: u64,
}
impl Headroom {
    pub fn forecast(&mut self, now: Instant, free: Option<u64>, minimum: u64) -> bool {
        let Some(free) = free.filter(|_| minimum > 0) else {
            *self = Self::default();
            return false;
        };
        if let Some((at, mib)) = self.last {
            let elapsed = now.duration_since(at).as_millis() as u64;
            if elapsed >= 1000 {
                let decline_kib = mib.saturating_sub(free).saturating_mul(1024 * 1000) / elapsed;
                self.rate_kib = (self.rate_kib.saturating_mul(3).saturating_add(decline_kib)) / 4;
                self.last = Some((now, free));
            }
        } else {
            self.last = Some((now, free));
        }
        self.rate_kib != 0
            && free.saturating_sub(minimum).saturating_mul(1024) <= self.rate_kib.saturating_mul(30)
    }
}

impl state::Data {
    pub fn expiry(&self, name: &str) -> Duration {
        let p = &self.world.policy;
        let ms = self
            .links
            .get(name)
            .map_or(p.failover_ms, |l| l.window.expiry(p));
        Duration::from_millis(ms)
    }

    pub fn risk(&self, name: &str, h: &state::Health) -> u8 {
        let unstable = self
            .links
            .get(name)
            .is_some_and(|l| l.window.unstable(Instant::now()));
        let damaged =
            h.storage.repairing || h.storage.unresolved > 0 || h.storage.last_error.is_some();
        u8::from(unstable) + 2 * u8::from(h.low_headroom) + 4 * u8::from(damaged)
    }

    pub fn observation(&self, name: &str) -> serde_json::Value {
        let link = self.links.get(name).map(|l| &l.window);
        let health = self.health(name);
        serde_json::json!({
            "expiry_ms": self.expiry(name).as_millis(),
            "samples": link.map_or(0, |l| l.count),
            "mean_ms": link.map(|l| l.mean),
            "deviation_ms": link.map(|l| l.deviation),
            "unstable": link.is_some_and(|l| l.unstable(Instant::now())),
            "low_headroom": health.map(|h| h.low_headroom),
            "standby_risk": health.map(|h| self.risk(name, h))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learns_bounds_and_decays_after_jitter() {
        let mut p = StoragePolicy {
            failover_ms: 600,
            adaptive_failover: true,
            ..Default::default()
        };
        let mut w = Window::default();
        let mut now = Instant::now();
        let mut observe = |w: &mut Window, gap: u64| {
            now += Duration::from_millis(gap);
            w.record(now - Duration::from_millis(22), now, &p);
            now
        };
        for _ in 0..11 {
            observe(&mut w, 50);
        }
        assert_eq!(w.expiry(&p), 600);
        observe(&mut w, 50);
        assert_eq!(w.expiry(&p), 300);
        let delayed = observe(&mut w, 190);
        assert!(w.unstable(delayed));
        assert!((400..=600).contains(&w.expiry(&p)));
        observe(&mut w, 5000);
        assert_eq!(w.expiry(&p), 600);
        for _ in 0..110 {
            observe(&mut w, 50);
        }
        assert!(!w.unstable(now));
        assert_eq!(w.expiry(&p), 300);
        p.adaptive_failover = false;
        assert_eq!(w.expiry(&p), 600);
    }

    #[test]
    fn gradual_decline_counts_even_below_four_mib_per_second() {
        let mut h = Headroom::default();
        let now = Instant::now();
        for second in 0..10 {
            assert!(!h.forecast(now + Duration::from_secs(second), Some(295 - second), 256));
        }
        assert!(h.forecast(now + Duration::from_secs(12), Some(283), 256));
    }

    #[test]
    fn forecasts_pressure_before_the_floor_and_clears_after_growth_stops() {
        let mut h = Headroom::default();
        let now = Instant::now();
        assert!(!h.forecast(now, Some(400), 256));
        assert!(h.forecast(now + Duration::from_secs(1), Some(360), 256));
        for i in 2..12 {
            h.forecast(now + Duration::from_secs(i), Some(360), 256);
        }
        assert!(!h.forecast(now + Duration::from_secs(12), Some(360), 256));
    }
}

//! Measure connections once, at the voter that accepted them. A remote
//! destination must never count the same tunnel again. Only the leader
//! turns the aggregated demand into placement decisions.
use super::*;
use locker_core::Balance;
use std::{
    pin::Pin,
    sync::Mutex,
    task::{Context as PollContext, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
};

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Sample {
    pub active: u64,
    pub demand_milli: u64,
    served: u64,
    failed: u64,
    first_byte_us: u64,
}

struct Counter {
    stats: Sample,
    since: Instant,
    sampled: Instant,
    busy_us: u64,
    failed_at: Option<Instant>,
}

impl Default for Counter {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            stats: Sample::default(),
            since: now,
            sampled: now,
            busy_us: 0,
            failed_at: None,
        }
    }
}
impl Counter {
    fn advance(&mut self, now: Instant) {
        self.busy_us += self.stats.active * now.duration_since(self.since).as_micros() as u64;
        self.since = now;
    }
    fn sample(&mut self, now: Instant) -> Sample {
        self.advance(now);
        let elapsed = now.duration_since(self.sampled).as_micros() as u64;
        if elapsed >= 200_000 {
            // Integrating occupancy captures flows shorter than a heartbeat.
            let demand = self.busy_us.saturating_mul(1000) / elapsed;
            self.stats.demand_milli = (self.stats.demand_milli + demand) / 2;
            self.busy_us = 0;
            self.sampled = now;
        }
        self.stats.clone()
    }
    fn cost(&self, mode: Balance, explore: bool) -> (bool, u64) {
        let m = &self.stats;
        let blocked = self
            .failed_at
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1));
        let score = match mode {
            Balance::Adaptive if !explore => {
                // Sample an untried replica promptly. Cap latency's influence
                // so a temporarily slow replica gets another chance.
                (m.active + 1) * m.first_byte_us.clamp(1000, 250_000)
            }
            _ => m.active,
        };
        (blocked, score)
    }
}

#[derive(Clone, Default)]
pub(super) struct Meter(Arc<Mutex<BTreeMap<String, Counter>>>);
impl Meter {
    pub fn sample(&self, world: &state::World) -> BTreeMap<String, Sample> {
        let mut counters = self.0.lock().unwrap();
        let now = Instant::now();
        counters.retain(|key, c| {
            c.stats.active > 0
                || world
                    .active
                    .iter()
                    .chain(&world.next)
                    .any(|r| r.tasks.iter().any(|t| t.key == *key))
        });
        counters
            .iter_mut()
            .map(|(k, c)| (k.clone(), c.sample(now)))
            .collect()
    }

    pub fn rank(&self, mode: Balance, turn: usize, targets: &mut [(String, Option<String>)]) {
        if mode == Balance::RoundRobin {
            return;
        }
        let mut counters = self.0.lock().unwrap();
        // Stable sort preserves the rotated order among equally loaded peers.
        targets.sort_by_cached_key(|(_, key)| {
            counters
                .entry(key.clone().unwrap())
                .or_default()
                .cost(mode, turn.is_multiple_of(32))
        });
    }

    pub fn reserve(&self, key: String) -> Reservation {
        let mut counters = self.0.lock().unwrap();
        let c = counters.entry(key.clone()).or_default();
        let now = Instant::now();
        c.advance(now);
        c.stats.active += 1;
        Reservation {
            meter: self.clone(),
            key,
            started: now,
            connected: false,
            measured: false,
        }
    }
}

pub(super) struct Reservation {
    meter: Meter,
    key: String,
    started: Instant,
    connected: bool,
    measured: bool,
}
impl Reservation {
    pub fn connected(mut self, client: TcpStream) -> Client {
        self.connected = true;
        Client { client, flow: self }
    }
    fn first_byte(&mut self) {
        if self.measured {
            return;
        }
        self.measured = true;
        let mut counters = self.meter.0.lock().unwrap();
        let c = counters.get_mut(&self.key).unwrap();
        let latency = self.started.elapsed().as_micros().clamp(1, 60_000_000) as u64;
        let old = c.stats.first_byte_us;
        c.stats.first_byte_us = if old == 0 {
            latency
        } else {
            (old * 7 + latency) / 8
        };
        c.failed_at = None;
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        let mut counters = self.meter.0.lock().unwrap();
        let c = counters.get_mut(&self.key).unwrap();
        let now = Instant::now();
        c.advance(now);
        c.stats.active -= 1;
        if self.connected {
            c.stats.served += 1;
        } else {
            c.stats.failed += 1;
            c.failed_at = Some(now);
        }
    }
}

// Observe the first byte sent back to the client without buffering, parsing,
// retrying or changing the application's TCP protocol.
pub(super) struct Client {
    client: TcpStream,
    flow: Reservation,
}
impl AsyncRead for Client {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut PollContext<'_>,
        b: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.client).poll_read(cx, b)
    }
}
impl AsyncWrite for Client {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut PollContext<'_>,
        b: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let result = Pin::new(&mut self.client).poll_write(cx, b);
        if matches!(result, Poll::Ready(Ok(n)) if n > 0) {
            self.flow.first_byte();
        }
        result
    }
    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut PollContext<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.client).poll_shutdown(cx)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut PollContext<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.client).poll_flush(cx)
    }
}

pub fn aggregate(s: &state::Data, task: &state::Task) -> Sample {
    let mut total = Sample::default();
    let mut count = 0;
    for t in s
        .stats
        .keys()
        .filter_map(|n| s.health(n)?.traffic.get(&task.key))
    {
        total.active = total.active.saturating_add(t.active);
        total.demand_milli = total.demand_milli.saturating_add(t.demand_milli);
        total.served = total.served.saturating_add(t.served);
        total.failed = total.failed.saturating_add(t.failed);
        if t.first_byte_us > 0 {
            total.first_byte_us = total.first_byte_us.saturating_add(t.first_byte_us);
            count += 1;
        }
    }
    total.first_byte_us /= count.max(1);
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    fn targets() -> Vec<(String, Option<String>)> {
        ["a", "b"]
            .into_iter()
            .map(|key| (key.to_owned(), Some(key.to_owned())))
            .collect()
    }
    #[test]
    fn burst_reservations_and_connection_errors_steer_new_flows() {
        let m = Meter::default();
        let r = m.reserve("a".into());
        let mut peers = targets();
        m.rank(Balance::LeastConnections, 1, &mut peers);
        assert_eq!(peers[0].0, "b");
        drop(r);
        let mut peers = targets();
        m.rank(Balance::Adaptive, 1, &mut peers);
        assert_eq!(peers[0].0, "b");
        let counters = m.0.lock().unwrap();
        assert_eq!(counters["a"].stats.active, 0);
        assert_eq!(counters["a"].stats.failed, 1);
    }
    #[test]
    fn latency_bias_explores_and_round_robin_keeps_the_original_order() {
        let m = Meter::default();
        for (key, latency) in [("a", 90_000), ("b", 20_000)] {
            m.0.lock()
                .unwrap()
                .entry(key.into())
                .or_default()
                .stats
                .first_byte_us = latency;
        }
        for (mode, turn, first) in [
            (Balance::Adaptive, 1, "b"),
            (Balance::Adaptive, 32, "a"),
            (Balance::RoundRobin, 1, "a"),
        ] {
            let mut peers = targets();
            m.rank(mode, turn, &mut peers);
            assert_eq!(peers[0].0, first);
        }
    }
    #[test]
    fn measures_short_flows_between_two_heartbeats() {
        let mut sample = Counter::default();
        let now = sample.since;
        sample.sampled = now;
        sample.stats.active = 8;
        sample.advance(now + Duration::from_millis(100));
        sample.stats.active = 0;
        let v = sample.sample(now + Duration::from_millis(250));
        assert_eq!(v.active, 0);
        assert_eq!(v.demand_milli, 1600);
    }
}

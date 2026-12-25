//! Raft orders token debits and certificate leases across independent gateways.
//! Only the proposing leader reads a clock. Replay and checkpoints are deterministic.
use super::*;
use locker_core::ingress::{Ingress, Route};

pub const CONTEXT: &[u8] = b"locker-gateway-v1";
const LEASE_MS: u64 = 12_000;
const CLIENTS: usize = 16384;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Certificate {
    pub generation: u64,
    pub scope: String,
    pub sealed: String,
    pub owner: String,
    pub until: u64,
    pub challenges: BTreeMap<String, (String, String)>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Ledger {
    pub cert: Certificate,
    buckets: BTreeMap<String, Bucket>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Bucket {
    credit: u64,
    at: u64,
    full_at: u64,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Action {
    Debit {
        host: String,
        path: String,
        client: String,
        rate: u32,
        burst: u32,
    },
    Claim {
        owner: String,
        scope: String,
        generation: u64,
    },
    Challenge {
        owner: String,
        host: String,
        token: String,
        answer: String,
    },
    Install {
        owner: String,
        scope: String,
        sealed: String,
    },
}

pub(super) fn scope(cfg: &Ingress) -> String {
    digest(&serde_json::to_vec(&(cfg.tls, cfg.hosts(), cfg.tls_revision)).unwrap())
}

pub(super) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

impl Action {
    pub fn debit(r: &Route, ip: IpAddr, rate: u32) -> Self {
        Self::Debit {
            host: r.host.clone(),
            path: r.path.clone(),
            client: digest(ip.to_canonical().to_string().as_bytes()),
            rate,
            burst: r.burst.unwrap_or(rate),
        }
    }

    pub fn commit(self, world: &mut state::World, at: u64) -> bool {
        let Some(cfg) = world
            .active
            .as_ref()
            .and_then(|r| r.deployment.cluster.ingress.as_ref())
            .filter(|c| !c.gateways.is_empty())
        else {
            return false;
        };
        let ledger = Arc::make_mut(&mut world.ledger);
        let cert = &mut ledger.cert;
        match self {
            Self::Debit {
                host,
                path,
                client,
                rate,
                burst,
            } => {
                if !cfg.routes.iter().any(|r| {
                    r.host == host
                        && r.path == path
                        && r.rate_per_second == Some(rate)
                        && r.burst.unwrap_or(rate) == burst
                }) {
                    return false;
                }
                let key = digest(&serde_json::to_vec(&(host, path, client, rate, burst)).unwrap());
                ledger.take(key, at, rate, burst)
            }
            Self::Claim {
                owner,
                scope: requested,
                generation,
            } => {
                if cfg.https.is_none()
                    || requested != scope(cfg)
                    || generation != cert.generation
                    || owner.is_empty()
                    || (at < cert.until && owner != cert.owner)
                {
                    return false;
                }
                if cert.owner != owner || at >= cert.until {
                    cert.challenges.clear();
                }
                cert.owner = owner;
                cert.until = at.saturating_add(LEASE_MS);
                true
            }
            Self::Challenge {
                owner,
                host,
                token,
                answer,
            } => {
                if cert.owner != owner
                    || at >= cert.until
                    || !cfg.hosts().contains(&host)
                    || token.len() > 256
                    || answer.len() > 1024
                {
                    return false;
                }
                cert.challenges.insert(host, (token, answer));
                true
            }
            Self::Install {
                owner,
                scope: requested,
                sealed,
            } => {
                if cert.owner != owner
                    || at >= cert.until
                    || scope(cfg) != requested
                    || sealed.is_empty()
                {
                    return false;
                }
                *cert = Certificate {
                    generation: cert.generation + 1,
                    scope: requested,
                    sealed,
                    ..Default::default()
                };
                true
            }
        }
    }
}

impl Ledger {
    // Integer milli-tokens keep fractional refills deterministic across platforms.
    fn take(&mut self, key: String, at: u64, rate: u32, burst: u32) -> bool {
        if self.buckets.len() >= CLIENTS && !self.buckets.contains_key(&key) {
            self.buckets.retain(|_, b| b.full_at > at);
            if self.buckets.len() >= CLIENTS {
                return false;
            }
        }
        let cap = u64::from(burst) * 1000;
        let rate = u64::from(rate);
        let b = self.buckets.entry(key).or_insert(Bucket {
            credit: cap,
            at,
            full_at: at,
        });
        let refill = at.saturating_sub(b.at).saturating_mul(rate);
        b.at = at.max(b.at);
        b.credit = b.credit.saturating_add(refill).min(cap);
        let granted = b.credit >= 1000;
        if granted {
            b.credit -= 1000;
        }
        b.full_at = b.at.saturating_add((cap - b.credit).div_ceil(rate));
        granted
    }
}

async fn decision(t: &Transport, req: Request) -> Result<Reply> {
    // Cache only a hint. Each call still has to reach the current leader.
    let mut leader = t.coordination_leader.read().unwrap().clone();
    let reply =
        tokio::time::timeout(Duration::from_secs(4), contact(t, &req, &mut leader)).await??;
    *t.coordination_leader.write().unwrap() = leader;
    Ok(reply)
}

pub(super) async fn submit(t: &Transport, action: Action) -> Result<bool> {
    let reply = decision(t, Request::Coordinate(action)).await?;
    let Reply::Granted(granted) = reply else {
        bail!("gateway admission unavailable")
    };
    Ok(granted)
}

pub(super) async fn certificate(t: &Transport) -> Result<Box<Certificate>> {
    let Reply::Certificate(cert) = decision(t, Request::Certificate).await? else {
        bail!("certificate unavailable")
    };
    Ok(cert)
}

#[cfg(test)]
mod tests {
    use super::*;
    use state::{Change, Data};
    const DESK: &str = include_str!("../../../examples/night-shift/locker.toml");

    fn fixture() -> (Data, Ingress) {
        let deployment =
            super::super::tests::deployment(&DESK.replace("files = [\"desk.py\"]", ""));
        let plan = deployment.cluster.ingress.clone().unwrap();
        let slots = schedule::place(
            &deployment.bundle.project,
            &deployment.cluster,
            None,
            &Placement::new(),
        )
        .unwrap();
        let mut state = Data::default();
        state
            .world
            .apply(Change::Begin(
                "desk".into(),
                Box::new(deployment),
                slots.into_iter().collect(),
            ))
            .unwrap();
        while state.world.next.is_some() {
            state.world.apply(Change::Promote).unwrap();
        }
        (state, plan)
    }

    #[test]
    fn admissions_replay_through_checkpoints_without_advancing_deployments() {
        let (mut original, cfg) = fixture();
        let mut replica = Data::default();
        let route = &cfg.routes[1];
        let debit = |ip| Action::debit(route, ip, 1);
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        for i in 1..=12 {
            if i == 4 {
                replica.world =
                    serde_json::from_slice(&serde_json::to_vec(&original.world).unwrap()).unwrap();
            }
            let at: u64 = match i {
                8 => 99,
                9 => 1099,
                10.. => 1100,
                _ => 100,
            };
            let peer = if i == 12 {
                "127.0.0.2".parse().unwrap()
            } else {
                ip
            };
            let mut entry = raft::eraftpb::Entry::default();
            entry.set_index(i);
            entry.set_context(CONTEXT.to_vec().into());
            entry.set_data(serde_json::to_vec(&(at, debit(peer))).unwrap().into());
            let (_, ok) = quorum::apply(&mut original, &entry, true).unwrap();
            assert_eq!(ok, i <= 6 || i == 10 || i == 12);
            if i >= 4 {
                assert_eq!(quorum::apply(&mut replica, &entry, false).unwrap().1, ok);
            }
        }
        assert_eq!(original.world.index, 0);
        assert_eq!(original.world.applied, 12);
        assert_eq!(
            serde_json::to_vec(&original.world).unwrap(),
            serde_json::to_vec(&replica.world).unwrap()
        );
        let mut stale = route.clone();
        stale.burst = Some(100);
        assert!(!Action::debit(&stale, ip, 1).commit(&mut original.world, 1200));
    }

    #[test]
    fn issuer_leases_fence_late_orders_and_remove_old_challenges() {
        let (mut s, cfg) = fixture();
        let w = &mut s.world;
        let claim = |owner: &str| Action::Claim {
            owner: owner.into(),
            generation: 0,
            scope: scope(&cfg),
        };
        let install = |owner: &str| Action::Install {
            owner: owner.into(),
            sealed: "sealed".into(),
            scope: scope(&cfg),
        };
        assert!(claim("north").commit(w, 1));
        assert!(!claim("south").commit(w, 2));
        assert!(
            Action::Challenge {
                owner: "north".into(),
                host: "desk.localhost".into(),
                token: "x".into(),
                answer: "ok".into()
            }
            .commit(w, 3)
        );
        assert!(claim("north").commit(w, 1000));
        assert!(!claim("south").commit(w, LEASE_MS + 3));
        assert!(claim("south").commit(w, LEASE_MS + 1000));
        assert!(w.ledger.cert.challenges.is_empty());
        assert!(!install("north").commit(w, LEASE_MS + 1001));
        assert!(install("south").commit(w, LEASE_MS + 1002));
        assert_eq!(w.ledger.cert.generation, 1);
        assert!(!claim("north").commit(w, LEASE_MS + 1003));
    }

    #[test]
    fn invalid_private_endpoints_and_unshared_rotation_are_rejected() {
        assert!(Project::parse_document("desk", DESK).is_ok());
        for edit in [
            "127.0.0.1:9441",
            "127.0.0.1:8443",
            "127.0.0.1:8110",
            "127.0.0.1:7442",
            "0.0.0.0:9442",
            "127.0.0.1:0",
        ] {
            assert!(
                Project::parse_document("desk", &DESK.replace("127.0.0.1:9442", edit)).is_err(),
                "{edit}"
            );
        }
        assert!(
            Project::parse_document("desk", &DESK.replace("south = \"127.0.0.1:9442\"", ""))
                .is_err()
        );
        assert!(
            Project::parse_document(
                "desk",
                &DESK
                    .replace("https = \"127.0.0.1:8443\"", "")
                    .replace("redirect_https = true", "redirect_https = false")
                    .replace("tls_revision = 0", "tls_revision = 1")
            )
            .is_err()
        );
    }
}

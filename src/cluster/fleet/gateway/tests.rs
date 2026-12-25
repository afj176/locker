use super::*;

const DESK: &str = include_str!("../../../../examples/front-desk/locker.toml");

fn plan() -> Box<Snapshot> {
    let deployment = super::super::tests::deployment(DESK);
    snapshot(&deployment).unwrap()
}

#[test]
fn invalid_routes_fail_before_deployment() {
    for (needle, replacement) in [
        ("canary_percent = 20", "canary_percent = 101"),
        ("canary = \"preview\"", "canary = \"web\""),
        ("canary = \"preview\"", ""),
        ("host = \"crew.localhost\"", "host = \"desk.localhost\""),
        ("desk.localhost", "*.example.com"),
        ("desk.localhost", "desk.localhost:8080"),
        ("desk.localhost", "127.0.0.1"),
        ("desk.localhost", "desk..localhost"),
        ("/tickets", "/../tickets"),
        ("rate_per_second = 1", "rate_per_second = 0"),
        ("rate_per_second = 1", ""),
        ("burst = 3", "burst = 0"),
        ("127.0.0.1:8443", "127.0.0.1:8080"),
        ("127.0.0.1:8443", "127.0.0.1:8110"),
        ("127.0.0.1:8443", "127.0.0.1:7441"),
        ("service = \"api\"", "service = \"absent\""),
        ("tls = \"local\"", "tls = \"lets_encrypt\""),
        (
            "tls = \"local\"",
            "tls = \"staging\"\naccept_acme_terms = true",
        ),
    ] {
        let changed = DESK.replace(needle, replacement);
        assert_ne!(changed, DESK);
        assert!(
            Project::parse_document("desk", &changed).is_err(),
            "{replacement}"
        );
    }
    let staging = DESK.replace(".localhost", ".example.org").replace(
        "tls = \"local\"",
        "tls = \"staging\"\naccept_acme_terms = true",
    );
    assert!(Project::parse_document("desk", &staging).is_ok());
}

#[test]
fn longest_prefix_respects_segment_boundaries_and_withdrawal() {
    let mut table = policy::Table::default();
    let mut next = plan();
    let mut nested = next.config.routes[1].clone();
    nested.path = "/tickets/agent".into();
    next.config.routes.push(nested);
    table.replace(Some(next));
    for (path, match_path) in [
        ("/tickets/agent/1", "/tickets/agent"),
        ("/tickets/agentx", "/tickets"),
        ("/tickets", "/tickets"),
        ("/tickets-old", "/"),
    ] {
        let rule = table
            .rules
            .iter()
            .find(|r| r.matches("desk.localhost", path))
            .unwrap();
        assert_eq!(rule.route.path, match_path);
    }
    assert!(
        !table
            .rules
            .iter()
            .any(|r| r.matches("other.localhost", "/"))
    );
    table.replace(None);
    assert!(table.rules.is_empty());
}

#[test]
fn per_client_tokens_refill_and_survive_unrelated_weight_changes() {
    let mut table = policy::Table::default();
    table.replace(Some(plan()));
    let at = Instant::now();
    let ip = Ipv4Addr::LOCALHOST.into();
    let rule = &table.rules[0];
    for _ in 0..3 {
        assert!(rule.choose(ip, at).is_some());
    }
    assert!(rule.choose(ip, at).is_none());
    assert!(
        rule.choose(Ipv4Addr::new(127, 0, 0, 2).into(), at)
            .is_some()
    );
    let mut changed = plan();
    changed.config.routes[0].canary_percent = 42;
    table.replace(Some(changed));
    assert!(
        table.rules[0]
            .choose(ip, at + Duration::from_millis(900))
            .is_none()
    );
    assert!(
        table.rules[0]
            .choose(ip, at + Duration::from_secs(1))
            .is_some()
    );
}

#[test]
fn weighted_admission_and_temporary_canary_pause() {
    let p = plan();
    let rule = policy::Rule::new(p.config.routes[0].clone(), &p.ports);
    let at = Instant::now();
    let count = |t| {
        (0..100)
            .filter(|_| rule.choose(Ipv4Addr::LOCALHOST.into(), t) == rule.canary)
            .count()
    };
    assert_eq!(count(at), 20);
    rule.result(false, at);
    rule.result(true, at);
    for _ in 0..2 {
        rule.result(false, at);
    }
    assert_eq!(count(at), 20);
    rule.result(false, at);
    assert_eq!(count(at + Duration::from_secs(29)), 0);
    assert_eq!(count(at + Duration::from_secs(31)), 20);
}

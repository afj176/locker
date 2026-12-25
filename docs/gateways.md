# Phase 6.16 · Night Shift

Two Locker gateways serve one HTTPS address in the Linux lab. Kill either process and open another connection. The surviving gateway serves the same certificate, enforces the same request budget and routes to ready application replicas. Clients reconnect after losing a socket.

[Workload](../examples/night-shift/locker.toml) · [Diagnostic server](../examples/night-shift/desk.py) · [Failure drill](../scripts/test-gateways.py) · [Measured runs](gateways.json)

## Try it on one machine

Use a disposable Linux or WSL2 guest with Locker's matching x86-64 or ARM64 Linux preview unpacked on PATH. The test runs as a regular user with user namespaces and access to `/dev/net/tun`. Leave loopback ports 7441–7443, 8080, 8110, 8443 and 9441–9442 free. The Python test client needs `h2` and `websockets` 15 or newer. The demo server uses the Python standard library. Locker itself uses Rust and its own runtime.

From the repository or unpacked preview root, use a Python environment with those client packages installed and run

```sh
locker pull python:3.13-alpine
locker preview -p night-shift -f examples/night-shift/locker.toml --json
python3 scripts/test-gateways.py
```

The drill rewrites the three documentation peer addresses to loopback in a temporary copy. It enrolls its own voters, runs two replicas of the web service, starts two gateways and verifies TLS with the test project's public CA. It stops and resumes only its own processes. Test state is temporary. The cached image stays available.

## Deploy the gateways

Follow [native enrollment](native-fleet.md) with the two files from `examples/night-shift`. Keep the project name and preview version consistent on every machine. Set the three peer addresses **before** issuing tickets. Each gateway needs reachability to the voters and to the other gateways' private endpoints. The sample keeps every listener on loopback.

```toml
[cluster.ingress]
http = "127.0.0.1:8080"
https = "127.0.0.1:8443"
tls = "local"
tls_revision = 0
redirect_https = true

[cluster.ingress.gateways]
north = "127.0.0.1:9441"
south = "127.0.0.1:9442"

[[cluster.ingress.routes]]
host = "desk.localhost"
path = "/tickets"
service = "web"
rate_per_second = 1
burst = 6
```

This excerpt shows the limited route. Keep the example's root and meter routes too. From the enrolled project directory with `LOCKER_FLEET_IDENTITY` pointing to the private `operator.locker-id`, deploy once.

```sh
locker plan
locker up
locker fleet traffic --json
```

Start each named process in its own terminal with the same project and operator identity.

```sh
locker fleet ingress --gateway north
```

```sh
locker fleet ingress --gateway south
```

Wait for both to report a shared certificate. Test the local address with an HTTP/2-enabled curl. The following commands scope DNS and trust to these requests.

```sh
CA="$(dirname "$LOCKER_FLEET_IDENTITY")/operator.ingress/north/local-ca.pem"
curl -i --http2 --resolve desk.localhost:8443:127.0.0.1 --cacert "$CA" https://desk.localhost:8443/
curl -N --resolve desk.localhost:8443:127.0.0.1 --cacert "$CA" https://desk.localhost:8443/events
```

Look for `x-locker-gateway` in the response headers. Stop one gateway and repeat the first command. Restart it to rejoin. Change `tls_revision` to 1 and run `locker up` to force a fresh leaf under the same local trust root. Existing TLS sessions keep their negotiated keys. To stop the demo, run `locker down` and stop both gateway commands.

## How traffic moves

- **Public listeners.** Configure two to sixteen names. Each named process binds the public HTTP and HTTPS sockets and its own private endpoint. Linux can share the public sockets using `SO_REUSEPORT`. On other platforms run one gateway per host. Without a gateway map, [single-gateway mode](ingress.md) keeps local issuance and limits.
- **Connection selection.** New connections rotate among the configured gateways. Remote handoff uses a pinned, mutually authenticated operator tunnel carrying the actual peer address. The selected member must acknowledge readiness within 450 ms before receiving client bytes. Failed endpoints move to the end of the list for 750 ms. Key availability and committed routes gate readiness. No application bytes are replayed after dispatch.
- **Optional front end.** With the gateway map, `locker fleet ingress` without a name forwards connections to named members and does no local TLS termination. `locker fleet forward` adds raw TCP forwards. The named members can accept traffic directly. Avoid exposing raw service publications, which bypass HTTP policy.
- **Requests.** TLS advertises HTTP/2 and HTTP/1.1. Each HTTP/2 stream gets independent request routing over an authenticated fleet connection to an HTTP/1.1 backend. The gateway validates authority against SNI, strips hop-by-hop headers and rebuilds forwarded metadata. Canary counters and pauses remain local to each gateway. WebSockets use HTTP/1.1 Upgrade with a validated handshake. HTTP/2 extended CONNECT and cleartext HTTP/2 are outside this preview.
- **Streaming.** Body frames flow with backpressure. Cancelling a response drops its upstream connection. Each listener handles up to 256 connections, each HTTP/2 session up to 64 concurrent streams and each gateway up to 48 active upstream requests, including open WebSockets and streams. Request bodies still buffer up to 2 MiB. The upstream header deadline is 12 seconds. The 30 second handler deadline ends when the response is ready to stream.

## What the fleet shares

**Rate limits.** Each limited request uses one Raft decision, keyed by route, limit settings and a digest of the socket peer IP. Forwarded headers supplied by the client cannot select another budget. Integer token refills use leader timestamps. Keep voter clocks synchronized. A checkpoint retains bucket balances and certificate state. Up to 16,384 buckets are retained across routes. Full buckets can be reclaimed at capacity. Exhaustion returns 429 with `Retry-After: 1`. Loss of quorum or an uncertain decision returns 503. A lost reply can consume a token. Unlimited routes skip this coordination step but still require available fleet backends. Consensus adds latency and log writes for every limited request, including denials.

**Certificates.** One issuer holds a renewable 12 second lease. The voter majority fences superseded issuers, replicates HTTP-01 answers and commits a generation only for the active TLS mode, host set and revision. The operator identity protects a shared encrypted bundle containing the certificate, key and applicable signing or account credentials. Gateways validate names, dates and key pairing before swapping the TLS listener. Only the public CA file needs to reach clients. Keep the operator identity, local credentials and fleet state private and backed up. A gateway in this preview is a fully trusted fleet operator.

**Public deployments.** Replace the private loopback endpoints with distinct reachable addresses and configure the public listeners for your hosts. Restrict private ports to trusted peers. For host failure, give clients multiple healthy front addresses or an external redundant layer-4 entry point. A stopped host's IP does not move. A failed process can interrupt its existing HTTP/2 sessions, streams and WebSockets. The application must reconnect. Use [Front Desk](ingress.md) for DNS, public port mapping, staging and explicit ACME terms. Order issuance runs on just the lease holder. Run matching builds on all voters and gateways. Reconfigure and restart gateways when changing listeners, gateway membership, TLS mode or hostnames.

## Verified behavior

The [run data](gateways.json) covers two independent temporary fleets on one Windows machine in a network-isolated x86-64 WSL2 guest. Each had three native voters, two web replicas and two gateway processes. The client verified the local trust chain and hostname throughout.

| Check | Release binary | Unpacked Linux x64 archive |
| --- | ---: | ---: |
| Simultaneous HTTP/2 streams on one TLS session | 3 | 3 |
| Bytes verified on the large HTTP/2 response | 9,437,184 | 9,437,184 |
| First and last HTTP/1.1 events, ms | 8.3 / 1008.9 | 7.8 / 1008.3 |
| Successful limited requests during hot rotation | 175 | 190 |
| Shared six-token burst, then both rejected | 6 × 200, 2 × 429 | 6 × 200, 2 × 429 |
| First successful request after north exited, ms | 11.2 | 12 |
| Fresh connections served after north stopped | 32 / 32 | 32 / 32 |
| Fresh connections served after south stopped | 16 / 16 | 16 / 16 |
| Two voters paused, then resumed | 503 → 200 | 503 → 200 |

The first-success timer starts after the killed process exits. It includes opening TLS, confirming the exhausted bucket still returns 429 and requesting an unlimited path. These are individual local samples. The streaming test leaves a one-second gap between events. An unrelated HTTP/2 stream finished before the delayed stream. WebSocket text, binary, ping and close worked both before and after losing the first gateway.

The two gateways never exceeded the shared burst. A second loopback IP with the same forwarded headers received a separate budget. The leaf changed under the original root during rotation. A returning gateway, then a completely fresh pair with just the original operator identity, recovered that leaf. The separate Front Desk regression kept its 80/20 split, live rollback and automatic canary pause.

These application tests used local certificates. The separate [ACME drill](public-acme.md) exercised HTTP-01, automatic renewal and recovery with a loopback test authority. Public issuance and independent physical failure domains remain open. The Windows CLI and Linux ARM64 build are included for preview use. The live workload tests ran on Linux x86-64.

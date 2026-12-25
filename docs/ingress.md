# Phase 6.15 · Front Desk

[Front Desk](../examples/front-desk/locker.toml) serves `desk.localhost` and `crew.localhost` on one gateway. The [sample app](../examples/front-desk/desk.py) identifies the release, replica and node that answered. The gateway uses Locker's own HTTP server and authenticated fleet connections. No Docker daemon or separate reverse proxy is required.

## Run the complete check on one machine

Use the matching Linux x64 or ARM64 preview binaries on PATH. Run as an ordinary user with Python 3, Linux user namespaces and access to `/dev/net/tun`. Use a disposable Linux or WSL2 environment with loopback ports 7441–7443, 8080, 8443 and 8110–8112 free. From the repository root, run

```sh
locker pull python:3.13-alpine
locker preview -p front-desk -f examples/front-desk/locker.toml --json
python3 scripts/test-ingress.py
```

The [test](../scripts/test-ingress.py) starts three local voters, enrolls them in a temporary fleet, deploys the actual example and runs HTTPS requests with certificate verification enabled. It changes canary weights, injects a failing release and checks a gateway restart. The program removes its temporary state and leaves the image cache available. A failed assertion exits nonzero.

## Deploy to a native fleet

Follow [native enrollment](native-fleet.md) using a fresh project directory, the two Front Desk files and matching preview builds. Replace the documentation addresses in `cluster.peers` with reachable Linux peer addresses before issuing tickets. Set `LOCKER_FLEET_IDENTITY` to the private operator file. Use the same project name for enrollment and every command. In the `front-desk` directory, run

```sh
locker preview
locker up
locker fleet traffic --json
locker fleet ingress
```

Leave the last command running on the gateway machine. It serves the configured HTTP and HTTPS addresses. `locker fleet forward` also serves those routes and forwards the project's raw TCP publications on loopback. Choose one of these commands per gateway. Raw ports on voters and the optional forwarder bypass HTTP policy and belong on trusted machines.

The example uses a local signing authority. In another shell on the gateway, set `CA` to the path reported at startup and run

```sh
CA="$(dirname "$LOCKER_FLEET_IDENTITY")/operator.ingress/local-ca.pem"
curl --resolve desk.localhost:8443:127.0.0.1 --cacert "$CA" https://desk.localhost:8443/
curl --resolve desk.localhost:8443:127.0.0.1 --cacert "$CA" https://desk.localhost:8443/tickets
curl --resolve crew.localhost:8443:127.0.0.1 --cacert "$CA" https://crew.localhost:8443/
```

`--resolve` selects the gateway for this request. It leaves system DNS and host files alone. `--cacert` scopes trust to that curl invocation. Share only the public `local-ca.pem` with clients. Keep the private state directory on the gateway. Run `locker down` to remove the deployment and stop the gateway with Ctrl+C.

## Routing and release control

```toml
[cluster.ingress]
http = "127.0.0.1:8080"
https = "127.0.0.1:8443"
tls = "local"
redirect_https = true

[[cluster.ingress.routes]]
host = "desk.localhost"
service = "web"
canary = "preview"
canary_percent = 20

[[cluster.ingress.routes]]
host = "desk.localhost"
path = "/tickets"
service = "api"
rate_per_second = 1
burst = 3
```

Each target service needs one published port. The gateway uses its host port to open an authenticated stream to a voter, which checks the expected service and selects a ready replica with the fleet's [balancing policy](traffic.md). Each HTTP request gets its own upstream stream even when the client keeps one TLS connection open. Locker forwards the original path and query. It removes hop-by-hop headers and supplies forwarding headers from the socket and the validated Host.

- **Domains and paths.** Use lowercase DNS names. The longest matching path prefix wins at a segment boundary. `/tickets/42` goes to the API and `/tickets-old` stays on the root service. Unknown HTTP routes return 404. Unknown TLS names fail the handshake. Differing SNI and Host names return 421. With both listeners configured, `redirect_https = true` issues a 308 to the configured HTTPS port.
- **Limits.** Each gateway keeps a token bucket per route and client IP. The example admits three requests immediately, then replenishes one per second. Excess requests get 429 and `Retry-After: 1`. Omitting `burst` uses the rate as capacity. Each can range from 1 to 100,000. Buckets are bounded to 4,096 addresses per route. Limits use the direct peer address, so an upstream proxy can combine unrelated clients into one bucket.
- **Canaries.** Deploy two healthy, stateless services as stable and candidate releases. `canary_percent` selects a deterministic share of admitted requests from 0 to 100. Change the percentage in the file and run `locker up` to shift traffic. Set it to 0 for rollback. At 100, the stable service remains available for fallback. To finish promotion, change `service` to the candidate and remove the canary settings, then retire the previous service once it is no longer needed. Both services run while they are declared.
- **Failures.** Three consecutive candidate connection failures, upstream errors or 5xx responses pause candidate traffic for 30 seconds on that gateway. It then resumes the configured share. A failed connection can fall back to stable before any request bytes are sent. The gateway never replays an already dispatched request. Clients can observe errors before the pause. The pause leaves the committed percentage intact.
- **Updates.** The gateway polls the leader about every 400 ms. Only the active revision supplies routes. Unchanged rules keep their rate and canary state. `locker fleet traffic --json` reports the committed policy and backend traffic. It does not aggregate gateway-local counters or pause state. Restart ingress after adding domains or changing listeners, redirects or the TLS mode. Incompatible settings withdraw the old routes until restart.

## Automatic TLS

Local mode creates a private CA at the first start and issues a fresh 30-day server certificate on every start. The background task checks every 15 minutes and renews with about a third of the leaf lifetime remaining. Clients keep the same local root across leaf rotations. The gateway stores key material beside the operator identity in `operator.ingress`, outside the workload and replicated journal. The runtime will not alter the OS trust store.

For a public domain, replace every example host with a name you control and point its DNS records at the gateway. This example uses a single gateway for issuance. [Night Shift](gateways.md) covers the shared issuer. Forward public TCP 80 to the HTTP listener and expose the HTTPS port you intend clients to use. Consult [Let's Encrypt HTTP-01](https://letsencrypt.org/docs/challenge-types/#http-01-challenge) and [their subscriber agreement](https://letsencrypt.org/repository/) before enabling ACME. If you choose to accept those terms, start with the staging service.

```toml
[cluster.ingress]
http = "0.0.0.0:8080"
https = "0.0.0.0:8443"
tls = "staging"
accept_acme_terms = true
redirect_https = true
```

This example binds all IPv4 interfaces and redirects clients to HTTPS on 8443. To serve the standard HTTPS URL, configure 443 on a gateway permitted to bind it. Staging certificates are for validation. To request a publicly trusted certificate, change `tls` to `"lets_encrypt"`, deploy and restart the gateway. Starting the gateway in either ACME mode contacts the selected CA and submits all configured names in one order. HTTP-01 tokens are served only for the authorized host and token, before redirects. Wildcards and DNS provisioning are outside this preview.

ACME account credentials and certificate bundles are cached separately by environment. Certificate files are keyed by the domain set. Newly issued keys must match the certificate and configured hostnames before installation. Failed renewals retry with backoff while the previous certificate is valid. Without a valid certificate the TLS listener cannot accept a connection. Inspect the gateway's stderr for issuance and renewal messages.

## Scope and limits

Phase 6.16 adds [HTTP/2, WebSockets, streaming responses and coordinated limits](gateways.md). This example still uses a single gateway. It accepts up to 128 routes on 50 hosts, 256 connections per listener and 48 concurrent upstream requests. Request bodies are buffered up to 2 MiB. Responses stream without the former 8 MiB cap. HTTP/1.1 headers have a 15 second deadline, the upstream response headers have a 12 second deadline and the request handler has 30 seconds to produce a response. Use canonical paths. Ambiguous separators, dot segments and most percent-encoded ASCII path bytes are rejected.

## Verified behavior

[Trial reports](ingress.json) cover the release binary, the unpacked Linux archive and a separate Rush Hour regression run. The test used three Linux x86-64 voter processes on one WSL2 host with isolated loopback networking and Locker's cached Python image.

| Check | Release build | Packaged build |
| --- | --- | --- |
| First 100 requests on one verified TLS 1.3 socket | 80 blue, 20 green | 80 blue, 20 green |
| Blue traffic across the two replicas | 41 / 39 | 41 / 39 |
| Green requests out of 20 after setting 50%, 100% and 0% | 10, 20, 0 | 10, 20, 0 |
| Continuous requests during rollback | 146 green, 76 blue, 0 errors | 159 green, 70 blue, 0 errors |
| Rate limit, then refill | 200, 200, 200, 429, 200 | 200, 200, 200, 429, 200 |
| Deliberately broken canary at 100% | 3 × 503, then 7 × 200 | 3 × 503, then 7 × 200 |

The checks also verified the second domain, query and POST forwarding, 308 redirects, unknown SNI rejection, 421 for mismatched hostnames, 413 for oversized requests and a new leaf certificate under the original root after restart. The independent Rush Hour run completed 4,518 requests without errors through scaling and a rolling update.

A separate Rust test completed an ACME order against a loopback test authority, checked the HTTP-01 response value for the requested hostname, signed the generated certificate request and loaded the matching chain. The [certificate lifecycle drill](public-acme.md) adds real HTTP-01 validation by Pebble, shared renewal after issuer loss and read-only DNS checks for the documentation site. Public staging issuance and independent physical hosts remain unverified.

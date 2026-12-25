# Phase 6.14 · Traffic and availability

[Rush Hour](../examples/rush-hour/locker.toml) runs a small HTTP service on a temporary fleet. Twelve clients keep sending requests while Locker adds replicas and changes the release from blue to green. One client continues through scale-in. The test checks what those clients actually receive.

## Try it on Linux or WSL2

Use the matching preview binaries on PATH as a regular user with user namespaces and access to `/dev/net/tun`. The example uses Locker's own Linux runtime, image store and fleet processes. Docker is unnecessary. To run offline, preload the image while connected. Run these commands from the `docs` directory with no live fleet credentials selected.

```sh
locker pull python:3.13-alpine
locker preview -f ../examples/rush-hour/locker.toml -p rush-hour --json
locker fleet availability -f ../examples/rush-hour/locker.toml -p rush-hour --json > report.json
```

The command creates fresh credentials, voter state and loopback listeners. It replaces all peer addresses and assigns temporary local ports, so it needs neither a running fleet nor tickets. The test runs the command in the supplied workload. Use a trusted project. The temporary fleet is removed on normal exit. The image cache remains available.

## Configure a running fleet

Use matching Phase 6.14 binaries for the operator and all voters. Follow the [native fleet setup](native-fleet.md) and use your own node addresses for a real deployment. Merge the following settings into the existing tables. Here `web` publishes a TCP port, has a health check and starts at two replicas.

```toml
[cluster]
balance = "adaptive"

[cluster.autoscale.web]
min = 2
max = 4
target_connections = 2
scale_up_seconds = 1
scale_down_seconds = 3
```

Use `locker up` to deploy. Change a service's image or environment and run `locker up` again to roll out the new revision. Inspect the live service using the same project name and operator identity.

```sh
locker fleet traffic -f locker.toml --json
```

- **Balancing.** Each ingress chooses a ready backend per published TCP connection. `round_robin` is the default. `least_connections` counts connections in progress, including handshakes. `adaptive` multiplies the active count plus one by smoothed time to first response byte, bounded to 1–250 ms for scoring. Every 32nd decision uses connection counts to give slower peers another chance. Both load-sensitive policies deprioritize failed connection attempts for one second. Established streams stay pinned. Locker does not replay application data.
- **Demand.** Ingress nodes integrate connection occupancy, including connections shorter than a heartbeat. Samples are smoothed and summed across fresh reports. A remote tunnel counts once. `demand_milli = 2500` means 2.5 concurrent connections on average. `served` counts finished connections to a backend, `failed` counts failed setup attempts, and `first_byte_us` averages reporting ingresses' latency estimates. Counters are ephemeral. The HTTP test measures application success separately.
- **Scaling.** The elected leader divides demand by `target_connections`, rounds up and clamps to the configured bounds. `suggested` is the target before timing and placement checks. The direction must persist for the configured window. Shrinking also requires all voters to be live and at least 20% headroom at the smaller size. The leader tries smaller increases if the full target cannot fit under slot, label, CPU and memory constraints. A Raft commit records the selected count and placement. Existing replicas stay on their nodes during a scale change.
- **Rollouts.** Reapplying a policy carries forward the live replica count within the new bounds. Removing it returns control to `replicas`. Locker serializes automatic scaling with rollouts and membership changes. New slots receive traffic after readiness and committed promotion. The previous revision remains available for rollback until the last promotion. Allow spare capacity for this overlap. Retiring workers wait up to ten seconds for pinned connections to drain. A failed rollout pauses autoscaling until the error is cleared by a successful deployment.

Scaling is opt-in per published, health-checked service without volumes. Set `1 ≤ min < max ≤ 64`, keep initial replicas in range and stay within 64 total replicas at maximum size. Targets range from 1 to 4,096 connections per replica. The scale-up window is 1–300 seconds and the scale-down window is 1–3,600 seconds. Size the target for your traffic and listener capacity. A listener admits up to 128 simultaneous connections. Idle keep-alives and multiplexed streams can make concurrency a poor proxy for work.

## What the application test checks

```toml
[cluster.availability]
service = "web"
path = "/ready"
next_release = "green"
connections = 12
hold_seconds = 4
timeout_ms = 2000
```

Only `locker fleet availability` runs the test. Regular deployments omit this section. Use one stateless service with one published port, no files or egress, three to five voters and a policy with at most 16 replicas. Start at the minimum and set a distinct initial `RELEASE` in the service environment. Choose enough clients to reach the maximum. The drill accepts 1–64 clients, a hold of 1–120 seconds per release and a 100–30,000 ms request timeout.

The probe sends a fresh HTTP/1.1 GET per request with `Connection: close`. Return HTTP 200 and a UTF-8 body with three whitespace-separated values, `RELEASE LOCKER_NODE LOCKER_REPLICA`. For example, `green birch 2`. Keep the complete response within 16 KiB and use a fixed length or close-delimited body. The probe checks Content-Length when present, known node names, replica numbers in range and the expected release. The example's separate `/health` probe controls readiness.

Each request counts once, in the phase where it started. Only the rolling phase accepts either release. It includes a 500 ms propagation window after the leader reports completion. The test checks the committed deployment ID and ready count, requires traffic in all five phases, at least two observed promotion steps, both releases during the roll and zero errors. A failed check returns nonzero. Setup failures or a convergence timeout can terminate before a JSON report is available. Application failures in this exercise affect the test verdict. Live rollout decisions use service health checks.

## Results on one WSL2 host

[Eight raw reports](traffic.json) capture the same example with three native Linux x86-64 voter processes on isolated loopback, a cached `python:3.13-alpine` image and a fresh fleet for each run. The table shows the steady four seconds **before** the update at four ready replicas. Each pair gives the release build first and the repeat from the unpacked Linux archive second. Only `cluster.balance` changes between policies.

| Policy | Requests in 4 s | Slow replica share | p95 | p99 |
| --- | ---: | ---: | ---: | ---: |
| Round robin | 841 / 847 | 25.1% / 25.1% | 126 / 125 ms | 127 / 126 ms |
| Least connections | 1,121 / 1,144 | 9.4% / 9.2% | 125 / 124 ms | 126 / 125 ms |
| Adaptive | 1,314 / 1,329 | 2.4% / 2.3% | 37 / 37 ms | 126 / 125 ms |

Replica 2 waits 120 ms per application request and the other three wait 30 ms. Adaptive routing sent fewer clients to the slow replica, which improved p95. Its occasional probes still show up at p99. These are closed-loop clients, so faster replies lead to more requests in the same interval. The runs shared a development machine with other work. They illustrate behavior under deliberate skew and do not establish production throughput or independent-host availability.

The seventh positive run set `hold_seconds = 15` on adaptive routing. It recorded 12,160 requests in 42.304 seconds with no errors. The leader reported four ready replicas after 3.833 seconds of load. The rolling update took 2.708 seconds from acceptance to four ready replicas on the new deployment. During the rolling phase, 538 responses were blue and 497 green, with p95 of 37 ms. Scale-in took 4.740 seconds to reach two ready replicas. The timing includes stabilization and convergence. The two 500 ms observation windows are separate.

All seven positive runs went from two to four replicas, stayed at four through the update and returned to two. There were **36,416 requests and zero errors**, including 6,439 requests in the rolling phases. The test recorded promotion counts 0, 1, 2 and 3 before final completion on every run.

### A failing release

The eighth case is a negative control. To reproduce it, use adaptive balancing, set `hold_seconds = 2` and replace `self.send_response(200)` in the example with the following line at the same indentation.

```python
self.send_response(503 if self.path == "/ready" and body.startswith(b"green ") else 200)
```

All four new replicas passed `/health`. Clients received 808 HTTP errors in 3,388 requests, starting during promotion. The report returned `passed = false` and the CLI exited with status 1. Use this exit code in a test job before deploying a release.

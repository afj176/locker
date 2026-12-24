# Phase 5 · One address for the crew

[The Crew example](../examples/crew/locker.toml) runs three independent Python workers behind [127.0.0.1:8085](http://127.0.0.1:8085/). Each response names the worker and its release. All processes run on one Locker host.

## Try a rolling release

From PowerShell at the repository root, after [deploying Locker](../README.md#build-and-install), run these commands.

```powershell
$locker = '.\target\release\locker.exe'
$file = 'examples\crew\locker.toml'
& $locker plan -f $file
& $locker up -f $file
& $locker ps -p crew
1..6 | ForEach-Object { Invoke-RestMethod -NoProxy -DisableKeepAlive http://127.0.0.1:8085/ }
```

Change `RELEASE = "blue"` to `RELEASE = "green"` in the manifest. Leave the project running and apply the change.

```powershell
& $locker preview -f $file
& $locker up -f $file
& $locker logs -p crew crew
& $locker logs -p crew crew-2
& $locker ps -p crew
```

Use `replicas = 4` to add a worker and run `up` again. A count-only change between replicated configurations preserves the other workers and their private layers. Reducing the count removes the excess workers. A logical build runs once, regardless of replica count. To release the port and stop the project, run `locker down -p crew`.

## Workload contract

| Setting | Behavior |
|---|---|
| `replicas = 3` | Creates `crew-1`, `crew-2` and `crew-3`. Counts range from 1 through 64. More than one enables rolling updates automatically. |
| `rolling = true` | Keeps the numbered identity and start-first behavior even at one replica. Set this from the beginning for projects that scale down to one. Existing singletons retain their usual stop-first behavior by default. |
| `ports = ["8085:8000"]` | Publishes one Windows and WSL loopback port. Other members on a shared project network reach the pool at `crew:8000`. Inside a worker, listen on `0.0.0.0` or the service interface so the bridge can connect. |
| `[crew.healthcheck]` | Gates admission on successful checks and open published ports. Without a check, Locker uses a 200 ms stability window and a TCP connection check on each published port. Configure an application check for meaningful readiness. |
| `restart = "always"` | Default for replicated and rolling services. A process exit or a failed health check after the configured retries triggers recovery with backoff. Explicit restart policies, including `"no"`, still apply. |
| `memory_mb`, `cpus`, `pids` | Apply to **each** replica. Plan capacity for overlapping releases. |
| `read_only`, `volumes` | Each writable container root is private. Replicated and rolling services accept only read-only volume or bind mounts. Put shared writes behind a separate data service. |
| `wait_healthy = ["crew"]` | Waits for every member of the dependency group to be healthy at startup. |

Rolling mode enables private network namespaces throughout the project. Adding or removing the last pooled service can change the project network mode and recreate other services. Use `preview` before applying. The local bridge reserves stable addresses for instances, a second address per rolling member and an endpoint per published pool. Planning caps the total at 253 addresses. Addresses for removed names remain reserved until project teardown.

## How traffic moves

Windows direct connections and WSL loopback connections use the same [round-robin selector](../crates/runtime/src/project/network.rs). Internal service names and network aliases point to a virtual address on each shared bridge. Internal listeners forward the declared container ports with the same selection algorithm. A pool without published ports has address records for its members but no TCP load balancer. A numbered hostname addresses a specific replica and bypasses balancing.

Selection is per **TCP connection**. Keep-alive HTTP requests on the same connection stay with the same worker. A failed connection attempt can try a different ready worker before sending any payload. Locker never replays application requests. An unexpected crash can break a request already being served by that worker.

## Replacement and rollback

1. The [planner](../crates/core/src/changes.rs) compares logical services, builds and image digests. A scale-only plan keeps overlapping member names. A replacement uses the rolling policy of the desired service.
2. The [supervisor](../crates/runtime/src/project/services.rs) stages one replacement at a time per rolling service, with its own network namespace, cgroup and layer. It waits for readiness before selecting that member for new traffic.
3. For unchanged port mappings, healthy replacements enter the pool one by one. During this interval both releases may receive traffic. Previous processes remain available for rollback until the entire update passes. The peak can reach **two full generations**. Use backward-compatible API and storage changes.
4. A failed candidate restores the previous route set, and the failed generation is removed. Responses and external writes already made by healthy candidates cannot be undone.
5. After cutover Locker waits up to **10 seconds** for outstanding proxied connections before retiring the previous generation. Longer streams can be interrupted. The supervisor serializes control operations during the update while a separate network reactor continues forwarding traffic.

The availability result covers planned changes to ready TCP services with stable endpoints and enough spare capacity. Port removal, host loss, supervisor failure, direct connections to individual replicas and failure of every backend have different availability characteristics. Multi-host scheduling remains future work.

## Verification

The [end-to-end tests](../tests/replicas.rs) create their own temporary projects and ports. Only the test fixture adds endpoints for inducing an exit and a failed health check. The live Crew example has neither endpoint.

```powershell
& $locker pull python:3.13-alpine
cargo test --offline --locked --test replicas -- --ignored --nocapture --test-threads=1
```

### Observed on the development machine

The [traffic report](benchmarks/phase-5.json) records one Windows x64 / WSL2 run of the debug test CLI against the deployed release runtime. The fixture shortens the steady-state health interval to 750 ms and issues a new HTTP connection about 12 ms after each response. The test fails immediately on a connection error, non-200 result, invalid body or rollout request taking one second or more. It makes no application-level retries.

| Event | Observed duration | Successful requests | Failed requests |
|---|---:|---:|---:|
| Recover after process exit | 953 ms | 25 | 0 |
| Recover after failed probes | 3,014 ms | 80 | 0 |
| Roll back when the second replacement fails | 4,014 ms | 226 | 0 |
| Update all three workers while draining a slow request | 4,188 ms | 235 | 0 |

Recovery time includes waiting for `ps` to report the new PID as healthy. Only the affected worker restarted in each case. The internal consumer observed two complete rotations. Scaling from three to four and back to three preserved the original workers and the consumer.

During rollback, 60 requests reached the healthy first replacement before the second candidate failed. The original three PIDs resumed service. During the successful update 68 requests reached blue and 167 reached green, with a maximum observed response time of 51 ms. A separate four-second request finished on blue and is excluded from the table. The three healthy replacements took traffic before the previous generation retired.

A separate native build test verified one image build for two replicas, an unchanged cache hit, scaling to one with `rolling = true` and a source edit that rolled the final worker.

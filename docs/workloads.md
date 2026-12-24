# Locker workloads and change previews

Use `locker.toml` to describe the app. `locker plan` works offline. `locker preview` compares that description with a live project and the local image cache. `locker up` resolves actual image identities and checks again before changing services.

## Try it with Parcel Desk

From the repository root in PowerShell, after [installing Locker](../README.md#build-and-install), run the following.

```powershell
$locker = '.\target\release\locker.exe'
$file = 'examples/parcel/locker.toml'
& $locker plan -f $file
& $locker preview -f $file
& $locker up -f $file
& $locker ps -p parcel
& $locker preview -f examples/parcel/compose.yaml --pull never
& $locker preview -f $file --json
```

With the default port and a warm build cache, the last two previews should both keep `desk`. The [native file](../examples/parcel/locker.toml) and [Compose import](../examples/parcel/compose.yaml) use the same name, image, network, port, limits and health check. If `PARCEL_PORT` overrides the Compose port, expect a replacement. Changing `memory_mb` in TOML and previewing again shows a resource change. Restore the value to cancel it. Only `up` applies the edit.

Use `locker up --dry-run` as an alias for `locker preview`. Both accept `--json`, `--pull`, `--env-file`, `-f` and `-p`. Use the same project name when switching inputs. Project identity scopes supervision and named volumes. Discovery prefers `locker.toml`, then `compose`, `docker-compose`, `stack` and `docker-stack` with `.yaml` before `.yml`. Compose environment interpolation stays in the YAML importer. TOML strings are literal.

## Native shorthand

```toml
[cache]
image = "redis:7-alpine"
volumes = ["data:/data"]
healthcheck = { test = ["CMD", "redis-cli", "ping"], interval = "2s" }

[web]
build = "./site"
wait_healthy = ["cache"]
ports = ["8080:8000"]
egress = true
memory_mb = 96
```

- For [native builds](native-builds.md), use `[web.build]` with `from` and `steps` or named stages. `build = "./site"` reads `site/Dockerfile`. Omit `image` to use `locker-local/PROJECT-SERVICE:latest`. A build table can set `context`, `dockerfile`, `target`, `args` and `network`. The default context is the project directory.
- `wait_healthy` implies `after` and requires a health check on the dependency. `after` alone waits for startup. Changing the dependency alone leaves its unchanged consumers in place.
- TOML services default to offline shared loopback. A replicated or rolling service, an explicit network, `egress = true` or `isolated = true` switches the project to separate service network namespaces. Ordinary services join the default bridge unless given another network. Compose enables outbound access on its default network. Use `egress = true` in TOML for that behavior. See [networking](outbound.md) and [storage and limits](projects.md).
- `replicas = 2` describes two desired instances. The offline plan expands dependency groups and preserves the logical service name. The live comparison reports one change per logical service. Set a count from 1 through 64. All members share one publication. Use `rolling = true` to keep the same [start-first behavior](replicas.md) at one replica.

## Reading a preview

| Action | Meaning |
|---|---|
| `create` | Start a new service. Any unresolved pull or build is listed separately. |
| `keep` | Reuse the service and any private writable layer. The image digest and normalized settings match. |
| `replace` | A known change, exited process or lost uplink requires recreation. A successful replacement releases the old private layer. |
| `scale` | Add or retire replicas and keep the remaining members. |
| `remove` | Stop a service omitted from the desired workload and discard its private layer. |
| `unknown` | Only an unresolved image or build result stands between keeping and replacing the service. |

The preview describes a successful apply. `blockers` lists known reasons it cannot run locally. A successful preview command can report blockers. Automation should check that array and each change’s `unresolved` field. A preview never reserves ports, attempts a launch, validates remote availability or guarantees health. Windows port probes, actual mount setup and readiness checks happen on apply. A failed update attempts to restore the previous services and layers.

For named volumes, `retain` includes all previously referenced volumes, `detach` marks those losing their last consumer and `attach` marks new references. Attach reuses existing data if present. The planner does not inspect volume contents. Changing a bundled `files` entry replaces only its consumers. A live bind exposes edits directly and its contents are excluded from the comparison. Attaching a different Windows project directory to a running supervisor requires a stop and start.

`--pull missing` checks cached identities. `--pull always` leaves a requested refresh unresolved. `--pull never` reports missing images as blockers. For native recipes and Dockerfile imports, Locker reads the filtered context and computes the same stage keys as the builder. A complete cache hit provides a digest. A miss stays unresolved. Inspection never executes `RUN`, publishes tags, refreshes eviction timestamps or performs cleanup. A multi-stage inspection can stop at the first unresolved stage.

## One model for every input

[Native TOML](../crates/core/src/native.rs) and the [Compose and stack importer](../crates/core/src/compose.rs) translate into [Workload v1](../crates/core/src/workload.rs). Locker Core validates logical services, normalizes unordered fields and computes dependency waves. The Linux executables are built without the TOML and YAML parsers. The private request carries the typed workload, bundled files and optional bind root. Each receiver checks the version, recompiles the graph and validates files. Commands, environment values, probe bodies, build arguments and bundled file contents stay out of the public plans.

The [change planner](../crates/core/src/changes.rs) compares resolved content identities, normalized settings, bundled bytes and runtime faults. The supervisor uses the same function after resolving images during `up`. It accepts no saved action list. Reordered declarations alone do not restart services. An unchanged project skips bridge setup and listener preparation.

Supported stack imports include `deploy.mode: replicated`, `deploy.replicas`, `deploy.resources.limits` for CPU, memory and PIDs, and `deploy.restart_policy.condition` for `none`, `on-failure` and `any`. Conflicting service and deployment settings fail validation. These are local restart behaviors. Placement, reservations, global mode and Swarm-specific update directives are rejected. Replicated services follow Locker’s local rolling-update policy. See the equivalent [TOML](../examples/swarm/locker.toml) and [stack](../examples/swarm/stack.yml) examples.

## Upgrading live projects

Supervisors started before Phase 4.8 still answer `ps`, `logs` and `down`. The deployment installs `locker-runtime-v1` separately so old supervisors can still start their children. To enable previews on an older project, save any important private writes, then run `locker down -p NAME` followed by `locker up -p NAME -f FILE` once. Named volumes survive. `down` discards private writes.

## Planning baseline

Run `cargo run -p locker-core --release --locked --example measure` for the [in-memory benchmark](../crates/core/examples/measure.rs). The following results are from a Windows x64 release run on the development machine, after 20 warm-up iterations per case. Times are microseconds.

| Services | Samples | Parse and plan p50 | p95 | Unchanged comparison p50 | p95 |
|---:|---:|---:|---:|---:|---:|
| 1 | 10,000 | 1.6 | 2.1 | 0.4 | 0.5 |
| 10 | 10,000 | 17.0 | 27.5 | 3.3 | 3.7 |
| 100 | 1,000 | 247.5 | 419.4 | 49.1 | 61.6 |
| 1,000 | 100 | 3,046.9 | 3,901.8 | 718.5 | 1,046.9 |

Each service has one port, an environment variable and up to one dependency. The comparison uses two separately parsed workloads and includes assembling the resolved image maps. These measurements exclude process launch, WSL, file reads, cache lookups, builds and JSON output. They describe planner cost only. [Performance goals](direction.md#how-we-will-judge-performance) cover end-to-end measurements.

# Phase 4 · Compose and service updates

Locker reads a local Docker Compose YAML file, resolves the images through [its own registry client](images.md), and launches processes through [its own Linux runtime](runtime.md). It does not invoke Docker Compose, Docker Engine or another container runtime. The supported subset targets trusted, long-running Linux services in the Locker WSL2 distro.

## See what changes

From the repository root in PowerShell, try [the complete example](../examples/compose/compose.yaml).

```powershell
$locker = '.\target\release\locker.exe'
$file = 'examples/compose/compose.yaml'
& $locker plan -f $file
& $locker up -f $file
& $locker ps -p dispatch
Invoke-RestMethod -NoProxy http://127.0.0.1:8081/health
& $locker up -f $file --pull never
& $locker ps -p dispatch
```

The response should be `PONG`. Both PID columns should be unchanged after the second `up`. Edit `STATION: Dispatch` under `web.environment`, run the second `up` again and refresh [the page](http://127.0.0.1:8081/). The label and web PID should change. Redis should retain its PID. Restore the label and apply again, or stop with `& $locker down -p dispatch`.

Inside a project directory, run `locker up`, `locker ps`, `locker logs web` and `locker down`. File discovery checks `locker.toml` first, then `compose.yaml`, `compose.yml`, `docker-compose.yaml`, `docker-compose.yml`, `stack.yaml`, `stack.yml`, `docker-stack.yaml` and `docker-stack.yml`. The project name comes from `-p`, the top-level Compose `name`, or the directory, in that order. When managing from another directory, use `-p NAME`. Project names also scope persistent volumes. Use distinct names for unrelated projects.

## Compose support

See [Phase 4.5](compatibility.md) for local Dockerfile builds, live Windows bind mounts, variable interpolation, `env_file` and isolated bridge networks.

| Setting | Behavior |
|---|---|
| `image`, `build` | Public Docker Hub linux/amd64 reference or local build. `--pull missing` is the default. `always` refreshes registry references and `never` requires cached bases. `build.target` selects a stage. `build.network: none` disconnects `RUN` commands. |
| `networks`, `network_mode` | [Outbound IPv4 and DNS](outbound.md) are enabled by default. Attach only to `internal: true` networks to keep traffic private. `network_mode: none` allows just loopback. |
| `command`, `entrypoint` | Argument lists or shell-quoted words. For shell operators use an explicit `sh -c` command. Empty `command` overrides are unsupported. |
| `environment`, `working_dir` | Explicit key/value pairs or `KEY=value` lists and an absolute guest directory. Escape literal dollar signs with `$$`. |
| `ports` | Short TCP mappings such as `"8081:8000"` and `"127.0.0.1:8081:8000/tcp"`. All published ports bind to loopback. |
| `volumes` | Short named mounts such as `"parcels:/data"` and `"config:/opt/config:ro"`. Declare the volume at the top level. |
| `depends_on` | A list waits for process startup. The long form supports `service_started` and `service_healthy`. A healthy dependency needs an explicit check. |
| `healthcheck` | `test` as a shell string, `[CMD, ...]`, `[CMD-SHELL, script]` or `[NONE]`. Supports `disable`, `interval`, `timeout`, `retries`, `start_period` and `start_interval`. Image-provided checks are not imported. |
| `restart` | `"no"`, `always`, `unless-stopped`, `on-failure` or `on-failure:N` with a positive retry count. |
| `read_only` | Set `true` to protect the root. [Writable layers](layers.md) are the default. Volumes and binds have independent modes. |
| `mem_limit`, `cpus`, `pids_limit` | Per-service cgroup v2 limits. Use whole MiB for memory, for example `96m`. |

The [parser](../crates/core/src/compose.rs) rejects unsupported options. Private registries, merging multiple Compose files, privileged mode, completed-job dependencies and Swarm execution are unsupported. See [Locker workloads](workloads.md) for supported stack limits, restart conditions and live previews. Supported replica counts run through the [local replica supervisor](replicas.md). See [the project guide](projects.md) for storage behavior and fixed UID 1000. Images that require privileged operations or a different UID may fail at startup.

## Health and restarts

The [guest init process](../crates/runtime/src/linux/health.rs) runs checks with the service's user, filesystem, network, environment, working directory and resource limits. A separate status pipe reports transitions. Probe output is discarded. Timeouts and unhealthy transitions appear in `locker logs`. Allow enough tasks and memory for the probe as well as the application.

Health starts at `checking`. A successful probe marks the service `healthy`. Consecutive failures after the startup grace period mark it `unhealthy`. An early success ends grace. Defaults are a 30-second interval, a 30-second timeout, three failures, zero grace and a five-second start interval. Compound durations such as `1m30s` work. See the [Compose service reference](https://docs.docker.com/reference/compose-file/services/) for the source file conventions.

`up` waits for new services to start, pass configured probes and listen on published ports, with a 120-second readiness deadline. A failed initial health check sequence aborts the update. Once running, an unhealthy status alone never restarts the application. Dependencies gate startup only. An unchanged dependent keeps running when its upstream is replaced, so the application must handle reconnections.

When an application exits, `no` leaves it exited. `on-failure` retries nonzero exits. `on-failure:2` permits two retries after the initial launch. `always` and `unless-stopped` retry any exit while the project is active. Both stop on `down`. Locker has no boot daemon, so neither policy restarts a project after WSL shuts down. Backoff starts at 200 ms, doubles to 25.6 seconds and resets after 10 seconds of successful runtime. Setup failures before the application starts are reported directly. `ps` shows cumulative restarts for the current service instance.

The TOML equivalent uses the same policy names and probe fields.

```toml
[redis]
image = "redis:7-alpine"
command = ["redis-server", "--dir", "/data", "--appendonly", "yes"]
volumes = ["parcels:/data"]
restart = "unless-stopped"
healthcheck = { test = ["CMD", "redis-cli", "ping"], interval = "2s", timeout = "1s", retries = 3 }

[worker]
image = "alpine:3.22"
after = ["redis"]
wait_healthy = ["redis"]
command = ["sleep", "3600"]
restart = "on-failure:3"
```

## What the second up does

1. Parse and validate the full request, then resolve images outside the isolated project network. Unsupported settings and missing images fail before services change.
2. Contact the project's existing supervisor over its private Unix socket. Compare each normalized service definition, resolved image digest and selected TOML file contents. Comments, independent declaration order and changes to unrelated services leave matching processes in place.
3. Reserve new host ports. Stop removed and replaced services in reverse dependency order. Start replacements in dependency order. An exited service is eligible for a fresh launch. The proxy keeps existing listeners active during the update.
4. Commit new routes after readiness. For a service without a health check, the 200 ms startup window begins when its own process starts. On failure, stop new processes and try to restore the previous definitions, image digests and [writable layers](layers.md). This can assign new PIDs to replaced services. Persistent writes survive rollback. Locker reports any failure to restore the configuration.

This is a stop-then-start replacement. A replaced service can be briefly unavailable. Requests to unaffected services continue through the forwarding thread. Status and management requests are serialized with each update. To upgrade a supervisor started before Phase 4.7, run `down` and `up` once.

## Reproduce the checks

After deploying, cache `alpine:3.22` and `python:3.13-alpine` and run the [WSL integration suite](../tests/projects.rs).

```powershell
cargo test --locked --test projects -- --ignored --nocapture
```

The tests use temporary project names and local images. They verify unchanged PIDs, replacement and rollback, additions and removals, health timeouts and recovery, clean and failed exits, retry ceilings, separate private networks and cgroup enforcement.

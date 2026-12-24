# Phase 3 · Locker projects

[The Mailroom](../examples/counter/locker.toml) is a two-service example. A Python web server stores the parcel count in Redis. Both services run in Locker's Linux runtime. Windows uses a [direct local port link](performance.md) where available and falls back to WSL2 localhost forwarding. The project uses the same [image store](images.md) as `locker run`.

Both TOML and supported Docker Compose files now use [the same update and health-check logic](compose.md). For live Windows binds, local builds and per-service bridge networking see [Phase 4.5](compatibility.md).

## Start and stop

Run in PowerShell at the repository root after [setup and deployment](../README.md#build-and-install).

```powershell
$locker = '.\target\release\locker.exe'
& $locker plan -f examples/counter/locker.toml
& $locker up -f examples/counter/locker.toml
& $locker ps -p counter
& $locker logs -p counter web
& $locker logs -p counter redis
Invoke-RestMethod -NoProxy http://127.0.0.1:8080/health
```

Visit [127.0.0.1:8080](http://127.0.0.1:8080/) and click **Send a parcel**. The app uses `INCR` for delivery, `GET` for the count and `PING` for health. Refreshing the page only reads the count.

```powershell
& $locker down -p counter
& $locker up -f examples/counter/locker.toml --pull never
Invoke-RestMethod -NoProxy http://127.0.0.1:8080/api/count
```

The project name defaults to the Compose `name` field or the directory containing the project file. `ps`, `logs` and `down` use the project in the current directory when available. Use `-p NAME` consistently to override it. The same name reuses the same volume pool, even from a different directory. Use lowercase letters, digits, underscores and interior hyphens, up to 63 characters. `locker init` creates a standalone Python example in the current directory. Both examples default to port 8080, so stop the first or change the host port.

## What goes in locker.toml

Each table defines one service. Here is the web service from the demo.

```toml
[web]
image = "python:3.13-alpine"
after = ["redis"]
files = ["server.py", "index.html", "latch.svg"]
command = ["python", "-B", "-u", "/app/server.py"]
env = { REDIS_HOST = "redis" }
ports = ["8080:8000"]
memory_mb = 64
cpus = 0.5
pids = 32
```

- Supply `image` or a [native build or Dockerfile import](native-builds.md). Public Docker Hub linux/amd64 references and digest pins work. By default Locker pulls on cache misses. Use `--pull never` to require cached images or `--pull always` to refresh.
- `command` supplies arguments after the image entrypoint, replacing the image default command. `env` sets or overrides string values. Keep credentials out of this prototype.
- `after` orders launches. `wait_healthy` adds a dependency and waits for its health check. A dependent service should retry its connection until its dependency is ready. The example [server](../examples/counter/server.py) waits for a Redis ping before listening.
- `files` selects individual UTF-8 files next to the TOML file. They appear read-only under `/app`. The encoded request including the project and files must fit in 2 MiB. Rerun `up` to load edits. This file transfer does not require a host mount.
- `ports` publishes TCP ports as `HOST:PRIVATE`. Only publish services Windows should reach.
- `volumes` takes entries like `"deliveries:/data"` for writable storage or `"assets:/srv/assets:ro"` for read-only access. Use [project-relative bind mounts](compatibility.md#bind-mounts) for live files. Locker rejects nested mounts and mounts over `/dev`, `/proc`, `/sys`, `/etc`, `/tmp` or the bundled `/app`.

## Network path

```text
Windows   127.0.0.1:8080
             │ Windows loopback link
Locker    127.0.0.1:8080   project supervisor
             │ TCP proxy
counter   web:8000 ───────────────► redis:6379 ───► deliveries:/data
          └────────── private project loopback ──────────┘
```

The CLI checks for occupied Windows ports and recognizes the project's existing listeners. For new ports on a compatible Windows host, a hidden Locker process binds loopback before the guest starts. The process watches the committed guest routes and releases its listeners as those routes disappear. The [supervisor](../crates/runtime/src/project/mod.rs) keeps a thread on WSL loopback for binding ports, creates a [network namespace](https://man7.org/linux/man-pages/man7/network_namespaces.7.html) and brings up only its loopback interface. The listening sockets stay in their original namespace. A single Tokio event loop [forwards TCP](../crates/runtime/src/project/network.rs) between those sockets and the private endpoints, with up to 256 concurrent streams per project.

In the default TOML shared loopback mode, service names resolve to `127.0.0.1` through each guest's generated `/etc/hosts`. Services in a project trust one another and share one port space. Use distinct internal listening ports within that project. Separate projects can reuse the same private ports. Each service still gets its own process tree, hostname, filesystem, IPC and user namespaces.

This version supports IPv4 localhost TCP forwarding. Declaring custom networks switches to separate network namespaces and per-service addresses. Set `egress = true` on a TOML service for [outbound IPv4 and DNS](outbound.md). This also enables separate namespaces. Compose uses separate namespaces and outbound networking by default. Published ports support TCP on localhost only. Image pulls happen before entering the private network. If WSL can reach the app and Windows cannot, check for a Windows port conflict and [WSL localhost forwarding](https://learn.microsoft.com/en-us/windows/wsl/networking).

## Storage and limits

Each service gets a [private OverlayFS layer](layers.md). Its changes survive automatic restarts and disappear on recreation or teardown. Set `read_only = true` to lock the root. The verified image stays untouched. A service gets its own disposable 16 MiB `/tmp`.

Named volumes live in the Locker distro at `/home/locker/.local/share/locker/volumes/<project>/<name>`. Locker mounts these directories with `nodev,nosuid,noexec` and adds `ro` when requested. New volumes start empty. Redis writes its append-only files into `/data` and flushes every write. `down` leaves the files in place. Deleting the WSL distro would also delete the volume data. Back up important data separately.

The WSL launcher briefly uses the distro's root account to set up any requested project bind and delegate `/sys/fs/cgroup/locker-wsl-v1`. It checks that CPU, memory and PID controllers are already enabled, leaving the shared WSL root's controller settings alone. It drops supplementary groups and switches permanently to UID/GID 1000 before reading the bundle or handling images. A missing controller or failed limit aborts startup.

The supervisor [applies cgroup v2 controls](../crates/runtime/src/project/limits.rs) before the runtime executes. Each service gets a separate group. Omitted limits inherit the parent ceiling. The project supervisor and image pulls are outside those groups.

| Field | Range | [Linux enforcement](https://docs.kernel.org/admin-guide/cgroup-v2.html) |
|---|---|---|
| `memory_mb` | 8–1,048,576 MiB | `memory.max` in bytes, swap disabled, group OOM handling |
| `cpus` | 0.01–256 | `cpu.max` over a 100 ms period. A value of 0.5 budgets 50 ms per period |
| `pids` | 4–1,000,000 | `pids.max` counts processes and threads including the runtime waiter and guest init |

`ps` shows the Linux waiter PID, CPU **quota**, current memory and task usage against their limits, and forwarded ports. `run` remains a separate, isolated command without project mounts or quotas. Pass `--network default` for outbound connectivity.

## Lifecycle and checks

`up` serializes changes to the project and waits up to 120 seconds for new services, health checks and published ports. Rerun it with the same project name to apply edits. A failed startup rolls back newly started services. A running project handles exits per service according to `restart`. The supervisor stays available until `down` or WSL shutdown. `down` stops services in reverse dependency order and allows four seconds per service before forced cleanup.

`logs` returns up to the last 64 KiB of a service's combined output. Logs live in `/home/locker/.local/share/locker/projects/<project>/` alongside `.supervisor.log`. They reset at creation or replacement, append across policy restarts and can grow while running. This POC has no log rotation, disk quota or seccomp policy. Use trusted projects only.

- [Windows integration tests](../tests/projects.rs) use cached `python:3.13-alpine` and `alpine:3.22`. Run `cargo test --locked --test projects -- --ignored --nocapture` after deployment. They check private port reuse, cleanup after failure, read-only inputs, CPU throttling, process rejection and memory settings.
- [Counter test](../scripts/test-counter.ps1) runs against the active example. It increments the real counter once, stops the project, checks that the service groups and HTTP endpoint are gone, and starts it from cache. It requires the exact count to survive. Avoid clicking the button during this test.
- [Latency check](../scripts/measure-counter.ps1) sends read-only health requests from Windows. It includes the local transport, Locker forwarding, Python HTTP handling and a Redis round trip. It measures the full application path on a warm machine.

## Local measurements

With the release build and WSL2 already running, `./scripts/measure-counter.ps1 -Runs 100` measured 4.67 ms median and 12.00 ms p95 on the development machine. A separate pass measured 5.27 ms and 12.91 ms. Each run used one request at a time. Three immediate restarts from cache took 1.19–2.05 seconds from starting `up` through reading the restored count on Windows. That includes the wait for the previous WSL relay to release the port. Locker allows a three-second grace period for a busy Windows port before reporting a conflict.

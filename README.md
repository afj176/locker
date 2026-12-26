<img align="right" src="docs/brand/pip.png" width="122" alt="Pip, Locker’s shaggy blue mascot">

# Locker

**Tiny crew. Real containers.**

[Locker Desktop](https://locker.wiki/) runs containers on your machine with Locker’s own lightweight runtime. See what will change before you start your project. Use `locker.toml` or bring a Docker Compose file. The Rust CLI is included.

## Download Locker Desktop 0.2.15

[Windows x64](https://github.com/afj176/locker/releases/download/v0.2.15/locker-desktop-windows-x86_64.exe) · [Mac Apple silicon](https://github.com/afj176/locker/releases/download/v0.2.15/locker-desktop-macos-aarch64.run) · [Mac Intel](https://github.com/afj176/locker/releases/download/v0.2.15/locker-desktop-macos-x86_64.run) · [Linux x64](https://github.com/afj176/locker/releases/download/v0.2.15/locker-desktop-linux-x86_64.run) · [Linux ARM64](https://github.com/afj176/locker/releases/download/v0.2.15/locker-desktop-linux-aarch64.run)

[Setup and signatures](docs/desktop-install.md) · [Using Desktop](docs/desktop.md) · [GitHub releases](https://github.com/afj176/locker/releases)

**Fixed in 0.2.14** · [Storage verification](docs/storage-resilience.md#late-writes-during-a-scrub) now catches up as delayed writes reach a replica during a disk scan. [Update every Linux voter](docs/desktop-maintenance.md) to get the fix across your cluster.

Each download includes the app, CLI and runtime. Windows uses WSL2, Linux runs directly on the host and macOS uses a private Lima guest. Locker signs every installer. The Windows app, CLI and installer carry timestamped publisher signatures. Apple has notarized the app and CLI for both Mac architectures. See [how to verify a download](docs/desktop-install.md#verify-a-download) and [which systems have been tested](docs/desktop-readiness.md).

![Locker Desktop showing live resource graphs and service logs for a sample project](website/assets/desktop.webp)

Choose **Open project** to select one or more files. Open a shell in a running container, browse its files, and watch CPU, memory and task counts as you work. Filter logs by service, severity, time or JSON field. [Explore the container tools](docs/desktop.md#container-tools).

Switch between projects, inspect images, manage named volumes and pause or resume private networks. [Explore the workspace](docs/desktop.md#manage-the-local-runtime).

Desktop checks GitHub for signed updates daily. Closing the window sends it to the tray or menu bar. After an update, choose **Quit Locker** and reopen the app. Projects keep running.

## Prefer the CLI?

Desktop already includes it. For just the standalone CLI and runtime, use the command for your shell.

**Windows PowerShell**

```powershell
Invoke-RestMethod https://locker.wiki/install.ps1 | Invoke-Expression
```

**Linux and macOS**

```sh
curl -fsSL https://locker.wiki/install.sh | sh
```

[Review the scripts and requirements](docs/quickstart.md) · [Update or uninstall](docs/releases.md)

From a trusted project directory, run `locker preview` to inspect changes, `locker up` to start services and `locker ps` to see their status. Use `locker down` to stop the project. Named volumes survive.

## Start with locker.toml

After [development setup](#build-and-install), try [the Mailroom](examples/counter/locker.toml) from the repository root in PowerShell. The first command after setting the CLI path shows the startup plan offline.

```powershell
$locker = '.\target\release\locker.exe'
& $locker plan -f examples/counter/locker.toml
& $locker preview -f examples/counter/locker.toml
& $locker up -f examples/counter/locker.toml
& $locker ps -p counter
& $locker logs -p counter redis
Invoke-RestMethod http://127.0.0.1:8080/health
```

Open [The Mailroom](http://127.0.0.1:8080/) and send Latch a parcel. The Python service talks to Redis over a private project network. Only the web port is forwarded to Windows. To see the count survive a restart, run the following and refresh the page.

```powershell
& $locker down -p counter
& $locker up -f examples/counter/locker.toml --pull never
```

Use `down -p counter` again to release the port. See [the demo file](examples/counter/locker.toml) and [project guide](docs/projects.md) for network boundaries, named volumes, resource limits and troubleshooting.

## Run a crew of replicas

[The Crew](examples/crew/locker.toml) runs three workers behind [one port](http://127.0.0.1:8085/). Try it after deployment.

```powershell
$locker = '.\target\release\locker.exe'
$file = 'examples/crew/locker.toml'
& $locker up -f $file
& $locker ps -p crew
1..6 | ForEach-Object { Invoke-RestMethod -NoProxy -DisableKeepAlive http://127.0.0.1:8085/ }
```

Change `RELEASE` from `blue` to `green`, then run `locker preview -f examples/crew/locker.toml` and `locker up -f examples/crew/locker.toml`. Locker starts and checks one new replica at a time. [Scaling, recovery, rollback and test results](docs/replicas.md)

## Spread a fleet across machines

The [native fleet](docs/native-fleet.md) supports 3–32 enrolled Linux nodes. They elect a manager, reserve CPU and memory, discover services by name and carry traffic over mutual TLS. [Relay](examples/relay/locker.toml) has two web replicas calling an API by its private service name. Use matching preview builds for this workflow.

Set `mode = "global"` to run one worker per eligible voter. [Lookout](examples/lookout/locker.toml) shows how labels select nodes. Upgrade all voters to 0.2.13 or later before deploying a global service.

Try [Keepsake](examples/keepsake/locker.toml) for a counter that writes to `/data` and recovers on another machine. Declare capacity in `[cluster.storage]` and use a standard named mount on one service. Each write waits for the required data copies and a Raft majority. [Storage and backups](docs/storage-engine.md) covers FUSE, replica counts, scheduled exports, recovery and measurements on two NVMe SSDs.

With Keepsake running and the operator identity set, save a point in time and export it from the project directory.

```sh
locker volume status
locker volume status --json
locker volume scrub
locker volume snapshot ledger
locker volume list ledger
locker volume backup ledger
```

The backup command exports the current version. Add `--snapshot VERSION` to export a particular saved version. Keep the complete backup directory off the fleet.

[Five](examples/five/locker.toml) places three copies on five voters. See how Locker [verifies active writes](docs/storage-resilience.md) and [recovers when the leader and writer disappear together](docs/storage-failover.md). The example uses a short peer timeout for low-latency links.

[Tag Team](examples/tag-team/locker.toml) prepares two standby writers. On one WSL2 host, each of six promotions completed a new write within half a second of the fault. The [trial report](docs/storage-standby.md) separates write progress from health checks and replica repair.

[Fire Drill](examples/fire-drill/locker.toml) exercises five disposable Linux voters under continuous writes. On Linux with Locker, user namespaces and FUSE, run `locker fleet chaos -f examples/fire-drill/locker.toml --json`. The [test guide](docs/storage-chaos.md) explains the local traffic controls, application probe and timing budget.

[Rush Hour](examples/rush-hour/locker.toml) puts a small HTTP service under load, rolls out a new release and checks every response as the fleet grows and shrinks. Run `locker fleet availability -f examples/rush-hour/locker.toml --json` on Linux with the preview build. See [traffic and availability](docs/traffic.md) for balancing policies, scaling settings and measured results.

[Night Shift](examples/night-shift/locker.toml) runs two gateways on the same public ports in Linux. Start `locker fleet ingress --gateway north` and `locker fleet ingress --gateway south` after deploying the example. The [gateway guide](docs/gateways.md) includes a reproducible failover drill.

[Front Desk](examples/front-desk/locker.toml) serves two domains, gives a canary 20% of requests and rate-limits a ticket endpoint. Run `locker fleet ingress` on the gateway after deploying the example. The [ingress guide](docs/ingress.md) covers local trust, opt-in ACME and live traffic shifts.

[Rebuild](examples/rebuild/locker.toml) runs a minute of checksummed writes on a disposable volume. [Configure recovery and compare write latency](docs/storage-recovery.md) during a replica rebuild.

[Infirmary](examples/infirmary/locker.toml) runs a writer that checks its 4 MiB ledger on startup. Enable [storage health and repair](docs/storage-health.md) to inspect each replica, move data off a low-space voter and catch damaged blocks even when the app is idle. Background checks run by default.

[Locality](examples/locality/locker.toml) shows how to prioritize storage nodes, set disk headroom and spread two copies across separate domains. [Compare checkpoint latency](docs/storage-locality.md) with Phase 6.6.

[Storage Lab](examples/storage-lab/locker.toml) requests two copies, 1 MiB batches, compression, collection every five minutes and backups every thirty minutes. Run `locker volume watch` on the backup operator, or keep `locker fleet forward` running. [Reproduce the NVMe measurements](docs/storage-performance.md) from a source checkout.

Use [Cubbies](examples/cubbies/locker.toml) to try [dynamic membership](docs/membership.md). Edit the same names in `[cluster.nodes]` and `[cluster.peers]`, then run `locker preview` and `locker up`. New machines receive individual tickets. Healthy replacements take traffic before retiring machines leave the fleet.

The [Phase 6 SSH mode](docs/cluster.md) remains available. Configure three trusted worker aliases and their slot limits in [the fleet example](examples/fleet/locker.toml). The manager balances TCP connections on port 8096, reschedules lost replicas and rolls back unhealthy updates. This preview requires the source build on the manager and workers. The signed v0.2.2 downloads cover the Phase 5 milestones.

```sh
locker plan -f examples/fleet/locker.toml
locker up -f examples/fleet/locker.toml
locker ps -p fleet
locker down -p fleet
```

## Build from locker.toml

[Tag Press](examples/tagpress/locker.toml) makes printable QR labels. Its native build installs pinned Python dependencies, copies the app into a release stage and runs an offline smoke test. All build instructions live in the TOML file.

```powershell
$locker = '.\target\release\locker.exe'
$file = 'examples/tagpress/locker.toml'
& $locker plan -f $file
& $locker up -f $file
& $locker preview -f $file
```

Open [Tag Press](http://127.0.0.1:8084/). Use `locker build` in a project directory to build without starting services. For shorthand, multi-stage examples, cache behavior and 53 measured runs, see [native builds and benchmarks](docs/native-builds.md).

## See what will change

`locker plan` validates offline. `locker preview` compares the desired workload with the running project and cached images. Review the reasons for replacements, private writes at risk, retained volumes and any unresolved builds. `locker up` checks again before applying. Use `--json` on either plan or preview for machine-readable output.

```powershell
& $locker preview -f examples/counter/locker.toml --json
& $locker up -f examples/counter/locker.toml --dry-run
```

[Workload v1 and change previews](docs/workloads.md) covers native shorthand, import rules and the one-time restart for supervisors started before Phase 4.8.

## Writable containers and incremental builds

Images now run with a private writable root. Use `run --read-only`, Compose `read_only: true` or TOML `read_only = true` to lock it down. A service keeps its changes across automatic restarts and unchanged updates. Recreation and `down` discard them. Keep durable data in named volumes.

```powershell
$locker = '.\target\release\locker.exe'
& $locker run alpine:3.22 sh -ec 'echo hello > /note; cat /note'
& $locker run alpine:3.22 sh -ec 'test ! -e /note && echo clean'
& $locker cache
& $locker cache prune --dry-run
```

The builder reuses successful instructions before the first changed input, including dependency installs within the same stage. Automatic cleanup targets 2 GiB of eligible cache and expires entries unused for seven days. Tagged images, live workloads and volumes are protected. [Layer lifecycle, cache controls, benchmarks and upgrade notes](docs/layers.md)

## Install dependencies and run Parcel Desk

After [development setup](#build-and-install), open PowerShell at the repository root. [Parcel Desk](examples/parcel/locker.toml) installs three hash-pinned Python packages from PyPI in a [multi-stage Dockerfile](examples/parcel/web/Dockerfile). Locker copies the dependencies into the release image and runs the application on Windows localhost.

```powershell
$locker = '.\target\release\locker.exe'
& $locker up -f examples/parcel/locker.toml
& $locker preview -f examples/parcel/compose.yaml --pull never
& $locker ps -p parcel
Invoke-RestMethod -NoProxy http://127.0.0.1:8083/api/bottle
```

Open [Parcel Desk](http://127.0.0.1:8083/) to check installed versions against PyPI over HTTPS. Repeat `up` to reuse both stages. Stop it with `& $locker down -p parcel`.

**Network defaults changed in Phase 4.6.** Compose services and Dockerfile `RUN` steps now have outbound IPv4 and DNS by default. Use `internal: true` or `network_mode: none` for services and `build.network: none` for disconnected builds. Standalone `run` and Locker TOML still require opt-in. [Network controls, upgrade notes and stage caching](docs/outbound.md)

## Build and run Parcel Yard

From PowerShell at the repository root, start [Parcel Yard](examples/yard/compose.yaml). Locker builds the [Dockerfile](examples/yard/web/Dockerfile), reads the project `.env` and service `env_file`, mounts a Windows directory read-only and connects the web server and Redis through a private bridge.

```powershell
$locker = '.\target\release\locker.exe'
& $locker up -f examples/yard/compose.yaml
& $locker ps -p yard
Invoke-RestMethod -NoProxy http://127.0.0.1:8082/health
```

Open [Parcel Yard](http://127.0.0.1:8082/) and edit [the live sign](examples/yard/sign/message.txt) on Windows. Refresh the page to see the change. Use `& $locker down -p yard` to stop it. [Supported features and limits](docs/compatibility.md)

## Run an existing Compose project

From PowerShell in this repository, start [Dispatch](examples/compose/compose.yaml). The example uses two public images, standard Compose YAML and a named volume.

```powershell
$locker = '.\target\release\locker.exe'
& $locker up -f examples/compose/compose.yaml
& $locker ps -p dispatch
& $locker up -f examples/compose/compose.yaml --pull never
& $locker logs -p dispatch web
```

Open [Dispatch](http://127.0.0.1:8081/). The web service starts after Redis passes a health check. A second `up` should print `unchanged` twice. Edit `STATION` under `web.environment` and rerun `up` to replace only the web service. Use `& $locker down -p dispatch` to stop the project.

Locker discovers `locker.toml` first, then `compose`, `docker-compose`, `stack` and `docker-stack` with `.yaml` before `.yml`. All formats translate into the same Locker Core workload. [Supported Compose fields, restart rules and update behavior](docs/compose.md)

## Run a single image

```powershell
$locker = '.\target\release\locker.exe'
& $locker pull alpine:3.22
& $locker images
& $locker verify alpine:3.22
& $locker run --pull never --hostname cubby alpine:3.22 sh -c 'hostname && id && cat /etc/alpine-release'
& $locker run hello-world
& $locker run python:3.13-alpine python -c 'import sys; print(sys.version)'
& $locker run redis:7-alpine redis-server --version
```

`run IMAGE [COMMAND ...]` uses the image's entrypoint and default command unless you supply replacement command arguments. Use `sh -c` explicitly for shell expressions. An omitted tag means `latest`. To run a shell, use `locker run alpine:3.22 sh`. For the old built-in test filesystem, use `locker run --builtin sh`.

| Operation | Registry behavior |
|---|---|
| `run IMAGE` | Use the cached reference, pull only on a miss |
| `run --pull never IMAGE` | Use only cached images and fail on a miss |
| `pull IMAGE` or `run --pull always IMAGE` | Refresh the reference and reuse verified content |
| `verify IMAGE` | Recheck local metadata, compressed blobs and extracted files offline |
| `images` | List cached names and selected linux/amd64 digests offline |

For a reproducible run, replace the tag with `@sha256:…` using the full source or platform digest printed by `pull`. First pulls verify the registry response and every layer, including its expanded digest. A normal warm launch checks metadata and trusts the published filesystem. Use `verify` for a full cache check. [Image pipeline and limits](docs/images.md)

Inside the guest, Locker's small supervisor is PID 1. Your program starts at PID 2 as UID and GID 1000. The image stays immutable beneath a private writable layer. Every run gets a new 16 MiB `/tmp`, a restricted read-only `/proc`, and four devices under `/dev`. A single `run` has its own isolated network and shares no host drives or project files. Use `run --network default IMAGE` to enable outbound IPv4 and DNS.

**Use trusted images, project files and commands only.** Digest checks establish content integrity. Locker does not verify container image publisher signatures. This prototype shares a Linux kernel and has no seccomp policy. CPU, memory and task limits are opt-in per service under `up`. The runtime hasn't been audited for hostile workloads.

## Build and install

For end-user packages, see [one-command installation](docs/install.md). The development build below targets Windows x64 with WSL2, PowerShell 7.2+, Rust stable with the MSVC toolchain and its build tools. Use the following only for a fresh setup. The installed distribution persists across builds.

```powershell
rustup target add x86_64-unknown-linux-musl
.\scripts\setup-wsl.ps1
.\scripts\deploy.ps1
```

- [Setup](scripts/setup-wsl.ps1) verifies the pinned [Alpine minirootfs](https://alpinelinux.org/downloads/) SHA-256 before import. It refuses to overwrite a distro or install directory. The WSL virtual disk lives under `%LOCALAPPDATA%\Locker\WSL`.
- [Bootstrap](scripts/bootstrap.sh) creates an unprivileged account and root-owned guest filesystem. [Drive automounting and Windows interop](https://learn.microsoft.com/en-us/windows/wsl/wsl-config) are disabled in Locker's own `/etc/wsl.conf`. No global WSL options need changing.
- [Deploy](scripts/deploy.ps1) builds the Windows CLI and three static Linux executables. Deployment checks `/dev/net/tun` and installs Alpine’s `slirp4netns` package in Locker if needed for rootless networking. The first build downloads a checksum-pinned Zig compiler into `target/tools` for the TLS library. Deploy streams the executables into WSL, checks their hashes and smoke-tests the runtime and image store. Installation uses the distro's root account. Project startup briefly uses root to delegate a fixed cgroup subtree and mount the Windows project directory privately when binds are requested. It drops privileges before parsing the project. Pulls, builds and workloads run as `locker`.
- There is no system-wide PATH change. The Windows executable is `target\release\locker.exe`. To stop the distribution manually, use `wsl.exe --terminate Locker` once your workloads have exited.

## Verify

```powershell
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
. .\scripts\cross-linux.ps1
cargo clippy --release -p locker-runtime -p locker-images --all-targets --target x86_64-unknown-linux-musl --locked -- -D warnings
.\scripts\test-images.ps1
cargo test --locked --test runtime -- --ignored
cargo test --locked --test images -- --ignored
cargo test --locked --test projects -- --ignored --nocapture
cargo test --locked --test compatibility -- --ignored --nocapture
cargo test --locked --test outbound -- --ignored --nocapture
cargo test --locked --test layers -- --ignored --nocapture
cargo test --locked --test preview -- --ignored --nocapture
cargo test --locked --test native -- --ignored --nocapture
cargo run -p locker-core --release --locked --example measure
# Optional. Sends one parcel and restarts the running counter project.
.\scripts\test-counter.ps1
.\scripts\measure-runtime.ps1 -Runs 200 -WindowsRuns 20
.\scripts\measure-runtime.ps1 -Runs 200 -WindowsRuns 20 -Image alpine:3.22
```

The [runtime tests](tests/runtime.rs) exercise the installed distro. The [image integration tests](tests/images.rs) use Docker Hub quota and cache Alpine, Python, Redis and hello-world. Deploy before running them if the Linux source changed. [Runtime notes](docs/runtime.md) explain the kernel calls, failure behavior and original performance measurements.

## Plan a project offline

```toml
[cache]
image = "redis:7-alpine"

[web]
image = "nginx:alpine"
ports = ["8080:80"]
after = ["cache"]
```

`locker init` creates a starter file. `locker plan` validates it and shows parallel startup steps. `locker plan --json` omits command arguments and environment values. The planner can also preview a limited subset of existing Compose and stack files.

```powershell
.\target\release\locker.exe plan -f examples/workshop/locker.toml
.\target\release\locker.exe plan -f examples/compose/compose.yaml
.\target\release\locker.exe plan -f examples/swarm/stack.yml --json
```

Use `up` to execute native Locker TOML and supported Compose files. Supported stack replica counts run on the same local host. Use the native `[cluster.nodes]` table for multi-host placement. The previous Docker experiment lives in the separate [research workspace](research/docker). It is excluded from the main build.

## Roadmap

Windows signing and Mac notarization shipped in [Desktop 0.2.15](https://github.com/afj176/locker/releases/tag/v0.2.15). Remaining checks include fresh browser installs, native Intel Mac and Linux ARM64 testing, and storage benchmarks on independent hosts. [See the design, capability priorities and measurement plan](docs/direction.md).

| Phase | Deliverable | Acceptance check |
|---|---|---|
| 1 · Complete | Rootless process runtime and Windows CLI | Launch, observe isolation, propagate status, clean up descendants |
| 2 · Complete | Public Docker Hub pulls and local image store | Verify manifests and layers, unpack a pinned Alpine image, rerun offline |
| 3 · Complete | Networking, storage and resource controls | Reach a web service from Windows, talk to a private Redis service, retain the count across restarts and enforce limits |
| 4 · Complete | Compose execution, health checks, restart policies and selective updates | Preserve unaffected PIDs, gate startup on health, recover from exits and roll back failed replacements |
| 4.5 · Complete | Local development compatibility | Build a Dockerfile offline, expand environment variables, observe live Windows binds and verify bridge isolation by IP |
| 4.6 · Complete | Outbound IPv4, DNS and multi-stage builds | Install verified wheels in a private build, reuse the dependency stage and query PyPI from the running app |
| 4.7 · Complete | Private writable roots, incremental builds and automatic cleanup | Preserve service changes through restart, skip unchanged installs and prune under a live image lease |
| 4.8 · Complete | [Native workloads and change previews](docs/workloads.md) | Equivalent native and imported projects produce the same validated plan. Explain replacements, preserved data and unknowns before applying changes |
| 4.9 · Complete | [Native builds and performance](docs/native-builds.md) | Build and run Tag Press from TOML. Measure fresh installs, cached starts, unchanged updates and source edits through HTTP readiness. Sample service memory and shared storage |
| 4.10 · Complete | [Launch and update performance](docs/performance.md) | Benchmark cached starts and unchanged updates through Windows HTTP readiness. Track file sharing across build checkpoints and published images |
| 5 · Complete | [Local replicas and rolling updates](docs/replicas.md) | Share one endpoint, recover individual workers, scale without replacing survivors and verify updates and rollback under traffic |
| 5.1 · Implemented | [One-command packages](docs/install.md) | Install the CLI and start a TOML project on Windows, Linux or macOS. Verified on Apple silicon. Intel Mac testing remains open |
| 5.2 · Complete | [Signed distribution](docs/releases.md) | Verify updates and remove the CLI while preserving workloads and volume data |
| 6 · Working POC | [Cluster scheduling](docs/cluster.md) | Spread stateless replicas across Linux machines, balance TCP, replace a lost node’s replicas and roll back a failed update |
| 6.1 · Working POC | [Native three-node fleet](docs/native-fleet.md) | Enroll peers, elect a replacement manager, route private service names and schedule against live capacity and labels |
| 6.2 · Working POC | [Dynamic membership](docs/membership.md) | Grow and shrink through TOML, catch up new voters, drain machines and rebalance replicas |
| 6.3 · Working POC | [Replicated storage](docs/storage.md) | Mount a bounded single-writer volume, recover committed data on another node and compact Raft journals into transferable checkpoints |
| 6.4 · Working POC | [Block storage and backups](docs/block-storage.md) | Replicate 4 KiB blocks outside Raft, reserve up to 128 MiB and restore snapshots or independent backups |
| 6.5 · Working POC | [Storage maintenance](docs/storage-engine.md) | Reserve up to 2 GiB, choose the number of copies, reclaim unused blocks, compress data and schedule operator backups |
| 6.6 · Working POC | [Replicated write performance](docs/storage-performance.md) | Batch up to 1 MiB, pack immutable blocks into 16 MiB segments and append Raft journal changes |
| 6.7 · Working POC | [Checkpoint latency and placement](docs/storage-locality.md) | Prepare checkpoints asynchronously, prefer local volume copies and spread storage across failure domains |
| 6.8 · Working POC | [Storage health and repair](docs/storage-health.md) | Inspect per-voter storage, evacuate low-space nodes, verify live and snapshot data and repair damaged copies |
| 6.9 · Working POC | [Writes during recovery](docs/storage-recovery.md) | Pace repairs, adjust integrity scans under write load and let a spare help with a slow write |
| 6.10 · Working POC | [Storage under load](docs/storage-resilience.md) | Track verification at a committed version, adjust repair speed and test simultaneous node failures |
| 6.11 · Working POC | [Writer failover](docs/storage-failover.md) | Recover a writer during a rebuild, retry lost replies and reconcile a network partition |
| 6.12 · Working POC | [Warm standby writers](docs/storage-standby.md) | Prepare replacements, detect asymmetric partitions and recover from successive writer failures |
| 6.13 · Working POC | [Adaptive failover](docs/storage-chaos.md) | Forecast standby risk, tune timeouts and run automated failure drills during sustained writes |
| 6.14 · Working POC | [Traffic and availability](docs/traffic.md) | Balance connections, scale replicas and verify HTTP responses through a rolling release |
| 6.15 · Working POC | [HTTP ingress](docs/ingress.md) | Route by hostname and path, issue certificates, balance and limit requests, and deploy canaries |
| 6.16 · Working POC | [Highly available ingress](docs/gateways.md) | Share certificates and request limits, multiplex HTTP/2, tunnel WebSockets, stream responses and recover new connections after gateway loss |
| 7 · Windows preview | [Locker Desktop](docs/desktop.md) | Open local projects, review and apply changes, control services, inspect volumes and resources, and search live logs |
| 7.1 · Packaged | [Desktop distribution](docs/desktop-install.md) | Five Locker-signed installers, application launchers and automatic updates for the app, CLI and runtime |
| 7.2 · Public preview | [Download Desktop](https://locker.wiki/#downloads) | GitHub updates, old-version cleanup, tray and menu bar controls, short CLI installation commands |
| 7.3 · Public preview | [Desktop workspace](docs/desktop.md#manage-the-local-runtime) | Open Locker and Compose files together, switch projects, pull and verify images, manage named volumes and control private bridges |
| 7.4 · Public preview | [Container tools](docs/desktop.md#container-tools) | Open an interactive shell, browse files, graph live CPU, memory and task counts, and filter structured logs |
| 7.5 · Public preview | [Desktop Remotes](docs/desktop-remotes.md) | Connect to Linux machines and native clusters, inspect nodes and replicated storage, scale services, and review or roll back deployments |
| 7.6 · Public preview | [Create and operate clusters](docs/desktop-operations.md) | Provision nodes, deploy to a machine or cluster, follow remote logs and open container terminals |
| 7.7 · Public preview | [Remote runtime maintenance](docs/desktop-maintenance.md) | Install signed Linux packages, schedule updates, roll voters one at a time, restore a release and start at boot |
| 7.8 · Public preview | [Volume recovery in Desktop](docs/desktop-storage.md) | Manage distributed volumes, schedule verified backups, restore snapshots and check replica health on remote targets |
| 7.9 · Public preview | [Desktop traffic controls](docs/desktop-traffic.md) | Serve routes, inspect domains and demand, rotate shared TLS, and adjust balancing, rate limits and canaries |
| 7.10 · Public preview | [Desktop readiness and open work](docs/desktop-readiness.md) | Reduce idle schedule scans, recover from gateway conflicts, stop a listener offline and validate five Desktop builds |

<img align="right" src="docs/latch.svg" width="122" alt="Latch, Locker’s tiny foreman">

# Locker

**Tiny crew. Real containers.**

Locker is a lightweight container platform with its own Rust CLI, Linux runtime, image store, builder and project supervisor. Define an application in `locker.toml`, preview changes against the running project and apply them selectively. Locker aims to make that same application easy to update and eventually scale across machines. [Product direction and performance goals](docs/direction.md)

Locker runs Linux workloads directly on Linux, in a dedicated WSL2 distribution on Windows and in a private Lima guest on macOS. One Linux supervisor runs per active project. On supported hosts Locker also starts a small Windows helper for newly published ports. It exits when its last route closes. Locker can import supported Compose files and Dockerfiles, pull from Docker Hub and run supported stack services locally. It runs independently of Docker Engine, Docker CLI, Podman, containerd and runc.

## Install and run

**[One-command installation for Windows, Linux and macOS](docs/quickstart.md)** · [Signed releases](https://github.com/afj176/locker/releases/latest) · [Update and uninstall](docs/releases.md)

Choose a command for your platform. It verifies the signed release, installs Locker and starts the project in your current directory. Use `--demo` to try the included [welcome server](examples/welcome/locker.toml) at [localhost port 8090](http://127.0.0.1:8090/).

```sh
locker ps
locker update --check
locker update
locker uninstall
```

Automatic checks run in the background at most once a day during normal use. Uninstalling preserves running workloads and named volumes. Reinstall to manage them again. Use `locker down` before uninstalling if you want to stop the project.

Windows uses WSL2, which can require a restart on first setup. Linux runs directly on a compatible kernel. Mac builds use a private Lima guest and still need testing on Mac hardware. See [requirements and verification](docs/install.md).

For a signed installation from a downloaded [Windows bootstrap](https://github.com/afj176/locker/releases/download/v0.2.2/locker-bootstrap-windows-x86_64.exe), run the following from your project directory. The [quickstart](docs/quickstart.md) includes SHA-256 verification of the initial download.

```powershell
.\locker-bootstrap-windows-x86_64.exe install .\locker.toml
```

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

**Use trusted images, project files and commands only.** Digest checks establish content integrity. Locker does not verify publisher signatures. This prototype shares a Linux kernel and has no seccomp policy. CPU, memory and task limits are opt-in per service under `up`. The runtime hasn't been audited for hostile workloads.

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

Use `up` to execute native Locker TOML and supported Compose files. Supported stack replica counts run on the same local host. There is no cluster scheduler. The previous Docker experiment lives in the separate [research workspace](research/docker). It is excluded from the main build.

## Roadmap

Platform-native code signing, Mac hardware testing and scheduling across hosts remain open. [See the design, capability priorities and measurement plan](docs/direction.md). Distributed execution and desktop support are future work.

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
| 5.1 · Preview | [One-command packages](docs/install.md) | Install the CLI and start a TOML project on Windows, Linux or macOS. Native Mac verification remains open |
| 5.2 · Preview | [Signed distribution](docs/releases.md) | Verify updates and remove the CLI while preserving workloads and volume data |
| 6 · Proposed | Locker cluster scheduling | Place services across nodes, recover from node loss and roll back an unhealthy update while respecting storage locality |
| 7 · Proposed | Desktop | Preview and apply changes, inspect resource use and diagnose failures through the same project model as the CLI |

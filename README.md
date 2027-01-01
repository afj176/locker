<img align="right" src="docs/brand/poses/pip-wave.webp" width="150" alt="Pip, Locker’s shaggy blue mascot, waving hello">

# Locker

**Tiny crew. Real containers.**

[Locker Desktop](https://locker.wiki/) runs containers on your machine with Locker’s own lightweight runtime. See what will change before you start your project. Use `locker.toml` or bring a Docker Compose file. The Rust CLI is included.

## Download Locker Desktop 0.2.24

[Windows x64](https://github.com/afj176/locker/releases/download/v0.2.24/locker-desktop-windows-x86_64.exe) · [Mac Apple silicon](https://github.com/afj176/locker/releases/download/v0.2.24/locker-desktop-macos-aarch64.pkg) · [Mac Intel](https://github.com/afj176/locker/releases/download/v0.2.24/locker-desktop-macos-x86_64.pkg) · [Linux x64](https://github.com/afj176/locker/releases/download/v0.2.24/locker-desktop-linux-x86_64.run) · [Linux ARM64](https://github.com/afj176/locker/releases/download/v0.2.24/locker-desktop-linux-aarch64.run)

[Setup guide](https://locker.wiki/docs/desktop/) · [Handbook](https://locker.wiki/docs/) · [GitHub releases](https://github.com/afj176/locker/releases)

On Windows, Locker Desktop is also in the [Microsoft Store](https://apps.microsoft.com/detail/XPFC24JH0166DB) and on winget: `winget install Locker.LockerDesktop`. A store can list an earlier release, and Desktop updates itself from there.

Each download includes the app, CLI and runtime. Windows uses WSL2, Linux runs directly on the host and macOS uses a private Lima guest. Setup turns WSL2 on if needed, and on a Mac it downloads Lima and a Debian system image. Every installer has a Locker signature in a `.sig` file beside it in the release. The Windows app, CLI and installer also carry timestamped publisher signatures. The Mac installer, app and CLI are notarized for both architectures. On a Mac, double-click the `.pkg` in Finder, then open Locker Desktop from your home folder’s Applications directory. To check a file yourself, see [Verify a download](https://locker.wiki/docs/desktop/#verify).

![Locker Desktop showing live resource graphs and service logs for a sample project](website/assets/desktop.webp)

Choose **Open project** to select one or more files. Open a shell in a running container, browse its files, and watch CPU, memory and task counts as you work. Filter logs by service, severity, time or JSON field.

Switch between projects, inspect images, manage named volumes and pause or resume private bridge networks. [See everything Desktop does](https://locker.wiki/docs/desktop/).

With **Daily updates** on, the default, Desktop checks GitHub for signed updates once a day. Closing the window sends it to the tray or menu bar. After an update, choose **Quit Locker** and reopen the app. Projects keep running.

## Prefer the CLI?

<img align="right" src="docs/brand/poses/pip-coding.webp" width="132" alt="Pip typing on a laptop">

Desktop already includes the CLI. The commands below install the same CLI and its runtime without the app, from the signed Desktop package of the current release.

**Windows PowerShell**

```powershell
Invoke-RestMethod https://locker.wiki/install.ps1 | Invoke-Expression
```

**Linux and macOS**

```sh
curl -fsSL https://locker.wiki/install.sh | sh
```

[Install, update or uninstall](https://locker.wiki/docs/installation/) · [CLI commands](https://locker.wiki/docs/cli/)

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

Use `down -p counter` again to release the port. See [the demo file](examples/counter/locker.toml), [Connect services](https://locker.wiki/docs/networking/) and [Keep your data](https://locker.wiki/docs/volumes/).

## Run a crew of replicas

[The Crew](examples/crew/locker.toml) runs three workers behind [one port](http://127.0.0.1:8085/). Try it after deployment.

```powershell
$locker = '.\target\release\locker.exe'
$file = 'examples/crew/locker.toml'
& $locker up -f $file
& $locker ps -p crew
1..6 | ForEach-Object { Invoke-RestMethod -NoProxy -DisableKeepAlive http://127.0.0.1:8085/ }
```

Change `RELEASE` from `blue` to `green`, then run `locker preview -f examples/crew/locker.toml` and `locker up -f examples/crew/locker.toml`. Locker starts and checks one new replica at a time. [Scale a service](https://locker.wiki/docs/clusters/)

## Spread a fleet across machines

<img align="right" src="docs/brand/poses/pip-treasure-map.webp" width="132" alt="Pip reading a map">

A native cluster runs on 3–32 enrolled Linux nodes. They elect a manager, reserve CPU and memory, discover services by name and carry traffic over mutual TLS. Use the same Locker version on every machine. [Create and run a cluster from Locker Desktop](https://locker.wiki/docs/clusters/#remotes).

Each example is a complete project file. Most use placeholder peer addresses: put in your own machines before you enroll them.

| Example | What it shows |
|---|---|
| [Relay](examples/relay/locker.toml) | Two web replicas calling an API by its private service name |
| [Lookout](examples/lookout/locker.toml) | `mode = "global"` runs one worker per eligible voter. Labels select the nodes |
| [Cubbies](examples/cubbies/locker.toml) | Add and remove machines by editing the same names in `[cluster.nodes]` and `[cluster.peers]`, then `locker preview` and `locker up`. A new machine joins once you run `locker node join` and `locker node serve` on it |
| [Keepsake](examples/keepsake/locker.toml) | A counter that writes to `/data` and recovers on another machine |
| [Five](examples/five/locker.toml) | Three copies of a volume on five voters, with a short peer timeout for low-latency links |
| [Tag Team](examples/tag-team/locker.toml) | Two standby writers ready to take over |
| [Storage Lab](examples/storage-lab/locker.toml) | Two copies, 1 MiB batches, compression, collection every five minutes and backups every thirty. Run `locker volume watch` on the backup operator, or keep `locker fleet forward` running |
| [Locality](examples/locality/locker.toml) | Preferred storage nodes, disk headroom and two copies spread across separate domains |
| [Infirmary](examples/infirmary/locker.toml) | A writer that checks its 4 MiB ledger on startup, for trying storage health checks and repair |
| [Rebuild](examples/rebuild/locker.toml) | A minute of checksummed writes on a disposable volume during a replica rebuild |
| [Front Desk](examples/front-desk/locker.toml) | Two domains, a canary taking 20% of requests and a rate-limited ticket endpoint. Run `locker fleet ingress` on the gateway |
| [Night Shift](examples/night-shift/locker.toml) | Two gateways on the same public ports. Start `locker fleet ingress --gateway north` and `locker fleet ingress --gateway south` |
| [Rush Hour](examples/rush-hour/locker.toml) | An HTTP service under load through a rolling release. Run `locker fleet availability -f examples/rush-hour/locker.toml --json` on Linux |
| [Fire Drill](examples/fire-drill/locker.toml) | Five disposable voters under continuous writes. Run `locker fleet chaos -f examples/fire-drill/locker.toml --json` on Linux with user namespaces and FUSE |

For a replicated volume, declare capacity in `[cluster.storage]` and use a standard named mount on one service. Each write waits for the required data copies and a Raft majority. With Keepsake running and the operator identity set, save a point in time and export it from the project directory.

```sh
locker volume status
locker volume status --json
locker volume scrub
locker volume snapshot ledger
locker volume list ledger
locker volume backup ledger
```

The backup command exports the current version. Add `--snapshot VERSION` to export a particular saved version. Keep the complete backup directory off the fleet.

An older SSH mode, selected by `[cluster.nodes]` alone, remains available. Configure three trusted worker aliases and their slot limits in [the fleet example](examples/fleet/locker.toml). The manager balances TCP connections on port 8096, reschedules lost replicas and rolls back unhealthy updates.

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

Open [Tag Press](http://127.0.0.1:8084/). Use `locker build` in a project directory to build without starting services. [Build an image](https://locker.wiki/docs/build/) walks through a recipe step by step.

## See what will change

<img align="right" src="docs/brand/poses/pip-checklist.webp" width="132" alt="Pip ticking off a checklist">

`locker plan` validates offline. `locker preview` compares the desired workload with the running project and cached images. Review the reasons for replacements, private writes at risk, retained volumes and any unresolved builds. `locker up` checks again before applying. Use `--json` on either plan or preview for machine-readable output.

```powershell
& $locker preview -f examples/counter/locker.toml --json
& $locker up -f examples/counter/locker.toml --dry-run
```

[How Locker works](https://locker.wiki/docs/concepts/) explains each action in a plan.

## Writable containers and incremental builds

Images run with a private writable root. Use `run --read-only`, Compose `read_only: true` or TOML `read_only = true` to lock it down. A service keeps its changes across automatic restarts and unchanged updates. Recreation and `down` discard them. Keep durable data in named volumes.

```powershell
$locker = '.\target\release\locker.exe'
& $locker run alpine:3.22 sh -ec 'echo hello > /note; cat /note'
& $locker run alpine:3.22 sh -ec 'test ! -e /note && echo clean'
& $locker cache
& $locker cache prune --dry-run
```

The builder reuses successful instructions before the first changed input, including dependency installs within the same stage. Automatic cleanup targets 2 GiB of eligible cache and expires entries unused for seven days. Tagged images, live workloads and volumes are protected.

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

**Network defaults.** Compose services and Dockerfile `RUN` steps have outbound IPv4 and DNS by default. To cut a Compose service off, set `network_mode: none` on it or attach it only to networks marked `internal: true`. Use `build.network: none` for a disconnected build. A standalone `run` needs `--network default` and a Locker TOML service needs `egress = true`. Build steps in a Locker TOML recipe have outbound access unless they say `network = "none"`. [Connect services](https://locker.wiki/docs/networking/)

## Build and run Parcel Yard

From PowerShell at the repository root, start [Parcel Yard](examples/yard/compose.yaml). Locker builds the [Dockerfile](examples/yard/web/Dockerfile), reads the project `.env` and service `env_file`, mounts a Windows directory read-only and connects the web server and Redis through a private bridge.

```powershell
$locker = '.\target\release\locker.exe'
& $locker up -f examples/yard/compose.yaml
& $locker ps -p yard
Invoke-RestMethod -NoProxy http://127.0.0.1:8082/health
```

Open [Parcel Yard](http://127.0.0.1:8082/) and edit [the live sign](examples/yard/sign/message.txt) on Windows. Refresh the page to see the change. Use `& $locker down -p yard` to stop it. [Compose compatibility](https://locker.wiki/docs/compose/)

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

Locker discovers `locker.toml` first, then `compose`, `docker-compose`, `stack` and `docker-stack` with `.yaml` before `.yml`. All formats translate into the same Locker Core workload. [Bring your Compose file](https://locker.wiki/docs/compose/)

Beside a Compose file it finds itself, Locker also reads `compose.override.yaml` and lays it over the first file. Give `-f` more than once to choose the layers yourself. `--profile NAME` or `COMPOSE_PROFILES` turns on services that belong to a profile. A service can wait for a job with `condition: service_completed_successfully`. Locker refuses a Compose key it cannot honour and says what to use instead.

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

`run IMAGE [COMMAND ...]` always starts the image's entrypoint. Arguments after the image name replace the image's default command and go to that entrypoint. Use `sh -c` explicitly for shell expressions. An omitted tag means `latest`. To run a shell, use `locker run alpine:3.22 sh`. For the built-in test filesystem, use `locker run --builtin sh`.

| Operation | Registry behavior |
|---|---|
| `run IMAGE` | Use the cached reference, pull only on a miss |
| `run --pull never IMAGE` | Use only cached images and fail on a miss |
| `pull IMAGE` or `run --pull always IMAGE` | Refresh the reference and reuse verified content |
| `verify IMAGE` | Recheck local metadata, compressed blobs and extracted files offline |
| `images` | List cached names and the digest selected for this machine's platform, linux/amd64 or linux/arm64, without contacting the registry |

A name that starts with a registry's host, such as `ghcr.io/org/app:1.2`, comes from that registry over HTTPS. Any other name comes from Docker Hub. For private images, run `locker login ghcr.io --username NAME` once. Locker asks for a token or password, checks it with the registry and keeps it in a file only your account can read. `locker logout ghcr.io` forgets it.

For a reproducible run, replace the tag with `@sha256:…` using the full source or platform digest printed by `pull`. First pulls verify the registry response and every layer, including its expanded digest. A normal warm launch checks metadata and trusts the published filesystem. Use `verify` for a full cache check.

Inside the guest, Locker's small supervisor is PID 1. Your program starts at PID 2 as UID and GID 1000. The image stays immutable beneath a private writable layer. Every run gets a new 16 MiB `/tmp`, a restricted read-only `/proc`, and four devices under `/dev`. A single `run` has its own isolated network and shares no host drives or project files. Use `run --network default IMAGE` to enable outbound IPv4 and DNS.

**Use trusted images, project files and commands only.** Digest checks establish content integrity. Locker does not verify container image publisher signatures. Containers share one Linux kernel and run without a seccomp policy. CPU, memory and task limits are opt-in per service under `up`. The runtime hasn't been audited for hostile workloads.

## Build and install

For the packaged CLI, see [Install the CLI](https://locker.wiki/docs/installation/). The development build below targets Windows x64 with WSL2, PowerShell 7.2+, Rust stable with the MSVC toolchain and its build tools. Use the following only for a fresh setup. The installed distribution persists across builds.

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

The [runtime tests](tests/runtime.rs) exercise the installed distro. The [image integration tests](tests/images.rs) use Docker Hub quota and cache Alpine, Python, Redis and hello-world. Deploy before running them if the Linux source changed.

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

Use `up` to execute native Locker TOML and supported Compose files. Supported stack replica counts run on the same local host. Use the native `[cluster.nodes]` table for multi-host placement.

## More

The [Locker Handbook](https://locker.wiki/docs/) covers Desktop, the CLI, `locker.toml`, Compose, networking, volumes and clusters. [Third-party notices](docs/third-party.md) list the licences of bundled software. The logo and Pip are in [docs/brand](docs/brand/README.md).

Locker is released under the [MIT License](LICENSE).

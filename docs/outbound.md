# Phase 4.6 · Outbound networking and multi-stage builds

[Parcel Desk](../examples/parcel/compose.yaml) checks the versions of its own Python dependencies against PyPI. The [Dockerfile](../examples/parcel/web/Dockerfile) installs three [hash-pinned wheels](../examples/parcel/web/requirements.txt) into `/opt/packages` in the `packages` stage. The separate `release` stage copies that directory, adds the application and checks that imports work with `RUN --network=none`. It starts Bottle under Waitress. The final image inherits Python Alpine, including its existing Python tooling. The build directory and requirements file stay in the first stage.

## Run it

Use PowerShell at the repository root after [installing Locker](../README.md#build-and-install). For an existing installation, rerun `.\scripts\deploy.ps1` to install the helper and update the binaries. Previously started supervisors keep their existing network configuration. Use `down -p NAME` and `up` once to move an older project onto the new network. Named volumes survive.

```powershell
$l = '.\target\release\locker.exe'
& $l up -f examples/parcel/compose.yaml
& $l ps -p parcel
Invoke-RestMethod -NoProxy http://127.0.0.1:8083/health
Invoke-RestMethod -NoProxy http://127.0.0.1:8083/api/waitress
& $l up -f examples/parcel/compose.yaml --pull never
& $l verify locker-local/parcel:dev
```

Open [Parcel Desk](http://127.0.0.1:8083/) and pick a package. The [server](../examples/parcel/web/app.py) resolves `pypi.org` and makes a certificate-verified HTTPS request for each lookup. The local health check works even during an upstream outage. A second `up` should report two cache hits and an unchanged service. Edit `index.tpl` to rebuild just `release`. Stop it with `& $l down -p parcel`.

## Network choices

| Workload | Default | Controls |
|---|---|---|
| `locker run IMAGE` | Private loopback | `--network default` enables outbound IPv4 and DNS. `--network none` keeps loopback. The built-in fixture stays isolated. |
| `locker build` | Outbound enabled during `RUN` | `--network none` disables it for the entire build. `RUN --network=none` disables it for one command. |
| Compose build | Outbound enabled during `RUN` | `build.network: none` applies to the build only. A step cannot override that restriction. |
| Compose service | Own network namespace with outbound access | Only `internal: true` memberships remove the uplink. Joining any non-internal network enables it. `network_mode: none` gives the process only loopback and rejects network attachments and published ports. |
| Locker TOML service | Private project loopback | `egress = true` gives the member outbound access and switches the project to individual bridged namespaces. `isolated = true` selects loopback only. |

`--pull never` requires cached base images. It controls registry access independently of build and application traffic. For a disconnected build, combine `--pull never --network none`. For disconnected Compose services that need to communicate, use an internal default network and disable build traffic as well.

```yaml
services:
  worker:
    build:
      context: ./worker
      network: none
      target: release
networks:
  default:
    internal: true
```

## How packets travel

Locker creates the user and network namespaces. Its [Linux networking code](../crates/runtime/src/link.rs) creates an Ethernet TAP in each connected guest, configures `10.0.2.100/24` and adds a private default route via `10.0.2.2`. Connected services retain more specific routes to their project bridges. The remainder of Locker's `10.219.0.0/16` project address pool is unreachable through the uplink. IPv4 forwarding stays disabled in the private namespaces.

The [uplink owner](../crates/runtime/src/egress.rs) passes that TAP descriptor to a per-namespace [slirp4netns](https://github.com/rootless-containers/slirp4netns) process on the WSL side. It runs as the Locker account with the helper's seccomp option and host loopback mapping disabled. Startup waits for readiness before executing guest code. The owner closes and reaps the helper on teardown. A service keeps its uplink across automatic process restarts. If `ps` reports an uplink down, repeat `up` to replace the failed member. No global daemon, host route change, host IP forwarding change or firewall rule is required.

The runtime supplies `nameserver 10.0.2.3` in a private resolver file. The helper forwards external DNS to WSL's resolver. The runtime mounts this file temporarily for builds and uses a private overlay for running images. [Service names and aliases](compatibility.md#networks) use the existing network-scoped `/etc/hosts` records. Programs that query DNS directly must use the system resolver for local service discovery.

**Use trusted inputs.** Connected workloads can contact destinations reachable through WSL, potentially including the LAN. The helper is outside the service cgroup. The guest still runs with UID/GID 1000, dropped capabilities and no Docker socket. There is no guest syscall filter, outbound domain allowlist, host networking, IPv6 uplink or UDP port publication. The userspace path adds CPU cost. Published TCP ports still bind only to localhost.

## Build a specific stage

```powershell
& $l build --target packages -t locker-local/parcel-packages:dev examples/parcel/web
& $l build --target release --no-cache -t locker-local/parcel:dev examples/parcel/web
& $l run --network default --pull never alpine:3.22 nslookup pypi.org
```

The [builder](../crates/runtime/src/project/builder.rs) supports these [multi-stage Dockerfile patterns](https://docs.docker.com/build/building/multi-stage/).

- Name stages with `FROM image AS name`. Refer to a prior stage by name or zero-based number. `FROM previous` inherits its files, settings and declared build arguments. An unrelated `FROM` starts fresh. A global `ARG` can be used in `FROM` and redeclared in a stage.
- Use `COPY --from=packages /opt/packages /opt/packages` for files or directory contents. Source paths start at the stage root. Executable modes are preserved and `--chmod` can override file modes. Source path symlinks and special files are rejected. Links inside a copied directory are preserved without following them on the host.
- `FROM scratch` creates an empty base with Locker's required mount points. Supply your own executable and runtime files. Shell commands require a shell.
- Select the last stage by default, `build.target` in Compose or `--target` on the CLI. Only its dependencies execute. At most 128 stages can be declared. Forward references, external image sources for `COPY --from`, wildcard stage sources, privileged installs, `ADD`, BuildKit mounts, secrets and cross-platform builds are outside this subset.

Each executed stage produces a flattened local OCI layer and filesystem snapshot. Only the requested target gets the output tag, after success. Keys include the base and dependency digests, commands, build arguments, network policy and copied context. Wildcard inputs include matching entries. Variable-expanded paths conservatively include the whole context. Network responses themselves are outside the key. Use pinned dependencies and `--no-cache` to force new downloads. Phase 4.7 adds [instruction checkpoints and automatic eviction](layers.md). Never supply secrets through build arguments, environment values or context files.

## Build timing on this workstation

One Windows PowerShell run of the release CLI took 4.85 s with `--no-cache` and 169 ms on the immediate repeat with both stages cached. The Python Alpine base was cached in both runs. The first measurement includes HTTPS downloads, wheel verification, installation, the offline smoke check and image publication. These are single observations, and download time varies.

```powershell
$build = @('build', '--pull', 'never', '--target', 'release', '-t', 'locker-local/parcel:dev')
Measure-Command { & $l @build --no-cache examples/parcel/web }
Measure-Command { & $l @build examples/parcel/web }
```

## Regression checks

Cache `alpine:3.22` and `python:3.13-alpine` before running [these tests](../tests/outbound.rs). The final test contacts PyPI and exercises both allowed and blocked access.

```powershell
cargo test --locked --test outbound -- --ignored --nocapture
```

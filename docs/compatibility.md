# Phase 4.5 · Local development with Compose

[Parcel Yard](../examples/yard/compose.yaml) builds a Python web service and connects it to Redis through the alias `store`. The project combines two networks, a named volume, an environment file and a live read-only Windows bind. It uses public Docker Hub base images and Locker's own builder and runtime. No Docker Engine, Docker CLI, BuildKit or third-party container runtime is involved.

## Try it on Windows

After [installation](../README.md#build-and-install), run these commands from the repository root.

```powershell
$locker = '.\target\release\locker.exe'
$file = 'examples/yard/compose.yaml'
& $locker plan -f $file
& $locker up -f $file
& $locker ps -p yard
Invoke-RestMethod -NoProxy http://127.0.0.1:8082/health
& $locker up -f $file --pull never
```

Open [Parcel Yard](http://127.0.0.1:8082/). On a second launch with identical inputs, look for `cached` and two `unchanged` lines. To stop the project, use `& $locker down -p yard`.

| Change | How to apply it | Expected result |
|---|---|---|
| Edit [the sign](../examples/yard/sign/message.txt) | Refresh the page | The live bind supplies the new text. Both PIDs stay the same. |
| Edit `YARD_STATION` in [the project .env](../examples/yard/.env) | Rerun `up` | The page title changes. The cached image and the Redis process are reused. |
| Edit [the HTML](../examples/yard/web/index.html) | Rerun `up` | The image rebuilds and only the web process is replaced. |
| Edit `ignored.txt` in the build context | Rerun `up` | The ignore rule keeps the cache valid. |

## Environment resolution

The Windows CLI parses the YAML before expanding scalar values. Substitution never executes a shell or changes YAML keys. Shell environment values override the project's `.env` values. Use `--env-file PATH` to select a different interpolation file relative to your working directory. A project `.env` supplies interpolation inputs. The `env_file` service field injects variables into a particular service.

- Use `$VAR`, `${VAR}`, defaults `${VAR:-fallback}` and `${VAR-fallback}`, required values `${VAR:?message}` and `${VAR?message}`, and alternatives `${VAR:+value}` and `${VAR+value}`. A colon treats an empty value as absent. Nested defaults are supported. Use `$$` to keep a literal dollar sign. Unset plain variables expand to empty strings.
- Environment files accept single-line `KEY=value`, comments, `export`, single-quoted literals, double-quoted escapes and references to earlier variables. They are not shell scripts.
- Service `env_file` accepts a relative path, a list, or a mapping with `path` and `required`. Later files override earlier ones. Explicit `environment` values override files, which override image defaults. Bare environment keys look up shell or project values.
- Both `plan` and `up` use the same expansion path. Plans show environment keys, network names and context paths. They omit environment values, commands, probe bodies and build arguments. Never put secrets into image names, arguments, logs or copied build contexts.

See [Compose interpolation](https://docs.docker.com/reference/compose-file/interpolation/) for the source syntax.

## Bind mounts

```yaml
volumes:
  - ./config:/config:ro
  - ./output:/out
  - type: bind
    source: ./settings.json
    target: /app/settings.json
    read_only: true
```

Use existing files or directories under the project directory. Short binds begin with `./` or `.`. Both `:ro` and `:rw` are supported. The default is writable. Writes through a writable mount immediately affect the original Windows files, and neither shutdown nor rollback reverses them. Prefer a directory bind when editors replace files using atomic rename. A single-file mount may still refer to the previous file after replacement.

For projects requesting a bind, the WSL bootstrap mounts one Windows project directory with DrvFS in a private mount namespace. The distro's global drive automount and Windows interop stay disabled. The runtime exposes the selected paths inside the guest with `nosuid,nodev,noexec` and optional `ro`. Use an interpreter to run mounted source. Bind source paths reject traversal, absolute paths and symlink or reparse components. Windows drive roots and UNC directories are unsupported. Guest destinations follow the [reserved-path rules](projects.md). Adding the first bind to a running project or changing its Windows root requires a single `down` and `up`. Later changes under the same mounted root use normal selective updates.

## Networks

Compose services use separate network namespaces, including on the implicit default network. Each named network gets a Linux bridge inside the isolated project. Locker creates veth pairs and assigns addresses in `10.219.N.0/24`. A service attached to two networks gets two interfaces. IPv4 forwarding is disabled in these namespaces. Services on a non-internal network get [outbound IPv4 and DNS](outbound.md). Windows reaches published ports through Locker's localhost proxy.

- Use the short list or the mapping form with `aliases`. Top-level networks accept `driver: bridge` and `internal`. Mark a network `internal: true` to keep its members offline unless they also join a connected network.
- Each service sees names and aliases on shared networks through a generated read-only `/etc/hosts`. Ambiguous names are rejected. Address assignment is stable within the running project's lifetime. `locker ps` lists network addresses. Use service names in applications.
- An unassigned member of a bridged project joins `default`. Separate services can reuse the same internal port. Listen on `0.0.0.0` or the appropriate interface for peer and published traffic. `127.0.0.1` is local to the service.
- TOML projects without custom memberships, egress or isolated members keep the shared loopback mode. External Compose networks, IPAM and fixed addresses are unsupported.

## Dockerfile builds

The [sample Dockerfile](../examples/yard/web/Dockerfile) can be built independently.

```powershell
& $locker build -t locker-local/yard:dev --build-arg BASE=3.13-alpine --build-arg 'EDITION=Locker 4.5' examples/yard/web
& $locker verify locker-local/yard:dev
& $locker run --pull never locker-local/yard:dev cat /srv/edition.txt
```

Compose accepts `build: ./web` and `build: {context: ./web, dockerfile: Dockerfile, args: {MODE: dev}}`. The context must be local and inside the project. Dockerfile paths are relative to the context. The `image` field sets a local tag. When omitted, Locker generates `locker-local/PROJECT-SERVICE:latest`. Use a distinct tag from any pulled registry image. Nothing is pushed.

[Locker build](../crates/runtime/src/project/builder.rs) accepts [multiple Linux amd64 stages](outbound.md#build-a-specific-stage) with `FROM`, `AS` and `COPY --from`, `ARG`, `WORKDIR`, `ENV KEY=value`, `COPY` including `--chmod`, shell or JSON `RUN`, `CMD`, `ENTRYPOINT`, TCP `EXPOSE` and `USER 1000` or `1000:1000`. Each `RUN` operates in an isolated writable copy of the base snapshot, as UID 1000 with outbound networking enabled by default. The build does not mount host folders, service volumes or Docker sockets. `/tmp` is disposable between commands. Use `RUN --network=none` to disconnect a command. `build.network: none` applies to all steps. Privileged setup, `ADD` and BuildKit mounts are unsupported.

The Windows context reader accepts regular files and directories up to 32 MiB and 20,000 entries. It honors basic `.dockerignore` globs and negations in traversed directories and skips `.git`, the Dockerfile and `.dockerignore`. Ignored directories are pruned. Explicitly exclude credentials and `.env` files when using `COPY . .`. Each stage cache key includes input digests, instructions, arguments, network policy and relevant context. A miss creates a flattened OCI layer up to 1 GiB. Locker publishes the local image tag after success. Use `locker build --no-cache` for a fresh build, `--pull always` to refresh the base or `--pull never` to require a cached base.

## Verify

After deployment, cache `alpine:3.22`, `python:3.13-alpine` and `redis:7-alpine`. The [compatibility tests](../tests/compatibility.rs) use temporary project names and a local test image tag.

```powershell
cargo test --locked --test compatibility
cargo test --locked --test compatibility -- --ignored --nocapture
```

They check precedence, missing required values, read-only and writable binds, live host edits, positive and negative network paths including a direct IP attempt, cache hits, context changes and preservation of the previous image after a failed build. Use trusted project files and images. The current prototype has no seccomp policy or host disk quota.

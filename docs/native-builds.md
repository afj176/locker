# Native builds in locker.toml

Locker can build a local image, inspect its cache and run a service from a single `locker.toml`. Keep application code and package lockfiles next to the manifest or in a dedicated context directory. The native compiler produces typed stages directly. No Dockerfile or Docker Engine is needed.

## Start small

Put this in `locker.toml` next to `index.html` for a static site.

```toml
[web]
ports = ["8084:8000"]

[web.build]
from = "python:3.13-alpine"
workdir = "/srv"
network = "none"
steps = [{ copy = "index.html" }]
command = ["python", "-m", "http.server", "8000"]
```

Choose a free host port if Tag Press is running. From this directory run `locker plan`, `locker preview` and `locker up`. A single-stage recipe uses stage name `main`. Its output tag defaults to `locker-local/PROJECT-web:latest`. Set `image` on the service to choose a tag. Service-level `command` and `entrypoint` override image defaults at launch.

## Run the real example

[Tag Press](../examples/tagpress/locker.toml) serves a local QR label designer. The first stage installs hash-pinned Bottle, Waitress and Segno wheels. The release stage copies the installed packages before adding the application, tests QR generation with outbound networking disabled and supplies the image command. The service runs offline with a read-only root, 96 MiB of memory, half a CPU and a 32-task limit.

```powershell
$locker = '.\target\release\locker.exe'
$file = 'examples/tagpress/locker.toml'
& $locker plan -f $file
& $locker preview -f $file
& $locker build -f $file --service press
& $locker up -f $file
& $locker ps -p tagpress
Invoke-RestMethod -NoProxy http://127.0.0.1:8084/health
```

Open [Tag Press](http://127.0.0.1:8084/) and edit the label. Download an SVG or print the label. Data goes to the local service for rendering. There is no database. Use `& $locker down -p tagpress` when finished.

`up` automatically builds the service, so the separate `build` command is optional. Edit `site/app.py` and run `preview` again. A new input with no matching cached release should report an unknown build result. On the next `up`, look for a cached `packages` stage, reused steps up through the package copy, a new source copy and the offline app check. A failed build leaves the running service in place.

## Build rules

| TOML field | Meaning |
|---|---|
| `context` | Directory inside the project, default `"."`. Only selected local copy inputs are transmitted. |
| `from` | Base image, `scratch`, or an earlier stage. Use an explicit image tag when a repository name matches a stage. |
| `workdir` | Absolute working directory created inside the image. |
| `env` | String map persisted in the image. Native values are literal. Keep credentials out of recipes. |
| `steps` | Ordered copy and run operations. A stage sets its working directory and environment first. |
| `command` and `entrypoint` | Default image argument arrays applied after the steps. |
| `network` | Build-wide `"default"` for IPv4 and DNS or `"none"`. A run step can opt out. A step cannot enable a disabled network. Runtime egress is a separate service option. |
| `stages` and `target` | Up to 128 named stages, default target last. Supply a name or zero-based string index to select another target. |

For multiple stages use `[[web.build.stages]]`, each with a unique lowercase `name` and its own `from`. Put `context`, `network` and `target` in `[web.build]`. The graph includes both inherited bases and cross-stage copies. Only the target and its transitive dependencies need context files, pulls or execution.

```toml
[web.build]
context = "site"
target = "release"

[[web.build.stages]]
name = "assets"
from = "alpine:3.22"
workdir = "/out"
steps = [
  { copy = "index.html" },
  { run = ["test", "-s", "index.html"], network = "none" }
]

[[web.build.stages]]
name = "release"
from = "python:3.13-alpine"
workdir = "/srv"
steps = [{ copy = "/out/index.html", from = "assets" }]
command = ["python", "-m", "http.server", "8000"]
```

- `{ copy = "src", to = "/srv" }` copies directory contents. `{ copy = ["one", "two"], to = "./" }` copies files. The default destination is `"./"`. Use `mode = "755"` for an explicit octal mode. Cross-stage sources must be absolute. Local sources are literal relative paths. Traversal, symlinks in the host context and wildcard sources are unsupported.
- `{ run = ["program", "arg"] }` passes arguments directly. `{ run = "test -f file && echo ok" }` runs `/bin/sh -c` inside the isolated stage. The base image must contain the requested executable. Only use trusted inputs.
- `.lockerignore` in the context accepts glob patterns, comments and `!` exceptions. Excluded directories are skipped as a whole. The scanner omits `.git`, `.lockerignore`, `locker.toml`, `.env` and `.env.*`. Select explicit files when possible. A broad directory copy can include other sensitive files. The transfer limit is 32 MiB and 20,000 entries.
- `locker build` builds project images without starting a service. `--service NAME` picks one build. Use `--target packages -t locker-local/packages:test` to inspect a different stage without moving the main tag. `build --no-cache` and `up --no-cache` force execution. `--pull never` requires cached base images. It leaves the network policy for run steps unchanged.
- Existing `build = "./site"` and `build.dockerfile` imports continue to use Dockerfiles. Native steps cannot be mixed with Dockerfile options or build arguments. The [Dockerfile importer](../crates/runtime/src/project/builder/dockerfile.rs) and native input both feed the same [stage graph](../crates/core/src/build.rs) and [executor](../crates/runtime/src/project/builder.rs). Separate cache key versions preserve existing Dockerfile entries. [Cache and storage behavior](layers.md) applies to both.

## Phase 4.9 measurements

See [Phase 4.10](performance.md) for the subsequent runtime changes and controlled recipe comparison. To repeat the original recipe on the current runtime, pass `-Phase49Recipe` to the benchmark script. The current release check allows the Python interpreter to write bytecode during its offline imports. The running service retains its original read-only settings.

The [benchmark](../scripts/measure-native.ps1) uses a private copy of Tag Press and a free loopback port. It edits the Python source to return a distinct version on each iteration and verifies that version. Here are the [53 raw samples](benchmarks/phase-4.9.json) from a Windows x64 release build on an Intel Core Ultra 9 275HX. The dedicated WSL2 distro was running and `python:3.13-alpine` was cached. These are application cold starts. They exclude WSL boot and the initial registry download.

| Scenario | Samples | Median | p95 | Package installs |
|---|---:|---:|---:|---:|
| Stopped app, fresh build and start | 3 | 8.976 s | 9.463 s | 3 |
| Stopped app, both stages cached | 10 | 3.218 s | 4.483 s | 0 |
| Unchanged `up` | 20 | 349 ms | 459 ms | 0 |
| Source edit, image rebuild and live replacement | 10 | 3.309 s | 3.901 s | 0 |
| Source edit, image build only | 10 | 1.190 s | 1.322 s | 0 |

The first four rows measure Windows CLI invocation through the first verified HTTP response, including WSL launch overhead, cache lookup, any build, port checks, service readiness and localhost forwarding. Setup, source edits, `down` and PID inspection are outside the timer. Every unchanged update kept the PID and executed zero run steps. Every edited release ran its smoke check, changed PID and returned the new version. The separate build-only pass times the CLI through image publication and automatic cleanup. Running the new image to verify its version is outside that timer.

The cache-hit counts apply to this warm working set. In a separate live check after the full regression suite, the package stage missed the cache and installed the three wheels again. The next unchanged update reused both stages and kept the PID. An image tag protects its image, while intermediate stages and instruction checkpoints remain eligible for cleanup.

In that live check, `locker ps` reported 17.9 MiB for the service immediately after replacement and again after the unchanged update. Linux `du -sk` on the shared image and build store measured 3,403,932 KiB before the edit, 3,405,848 KiB after replacement and 3,305,588 KiB after the unchanged update. Both commands ran automatic cleanup. These net sizes include other projects and reclaimed cache entries. They cannot predict per-edit growth or changes to the Windows virtual disk file.

The percentiles use nearest rank. With three or ten observations p95 is the largest sample. Network conditions affect fresh installs. The comparison suggests measuring startup and replacement overhead next. It does not isolate time spent in any one subsystem.

```powershell
.\target\release\locker.exe pull python:3.13-alpine
.\scripts\measure-native.ps1
.\scripts\measure-native.ps1 -BuildOnly
```

Use `-Fresh`, `-Starts`, `-Updates` and `-Edits` to adjust sample counts. Each invocation leaves a fixture and JSON report under `target/benchmarks/`, plus a local image tag. The script stops only its own temporary service. A unique requirement-file comment separates forced dependency installs from the live demo’s cache. Automatic build cleanup remains enabled. Each fresh build and the build-only warm-up use PyPI.

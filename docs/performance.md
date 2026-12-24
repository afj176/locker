# Phase 4.10 · Cached starts and unchanged updates

Locker started the cached [Tag Press](../examples/tagpress/locker.toml) service in **364.49 ms** and applied an unchanged project in **25.17 ms** at the median. For starts and live updates the clock starts before the Windows CLI launches and stops when the application returns the expected version over HTTP.

## Comparison

| Operation | Samples | 4.9 median | 4.10 median | 4.9 p95 | 4.10 p95 | Median speedup |
|---|---:|---:|---:|---:|---:|---:|
| Cached start | 10 | 3217.66 | 364.49 | 4482.77 | 596.30 | 8.83× |
| Unchanged update | 20 | 348.98 | 25.17 | 458.79 | 36.81 | 13.86× |
| Edit through HTTP | 10 | 3309.37 | 1451.92 | 3900.88 | 1555.35 | 2.28× |
| Build only after edit | 10 | 1189.69 | 1096.89 | 1321.60 | 1161.21 | 1.08× |
| Fresh install through HTTP | 3 | 8976.31 | 4551.75 | 9463.36 | 5092.22 | 1.97× |

All times are milliseconds. All ten cached starts finished in under one second. All twenty unchanged updates finished in under 100 ms and kept the same service PID. The slowest unchanged update took 52.32 ms. The p95 uses nearest rank, so with three or ten observations it is the slowest sample. Different workloads and hosts may see different timings.

[Phase 4.9 raw samples](benchmarks/phase-4.9.json) · [Phase 4.10 raw samples](benchmarks/phase-4.10.json) · [Original recipe on 4.10](benchmarks/phase-4.10-control.json)

## What changed

1. The [CLI](../src/main.rs) sends the project and bounded build requests in one WSL launch. The [coordinator](../crates/runtime/src/project/batch.rs) checks occupied ports, builds each image under the unprivileged account, then reconciles the project. The supervisor wakes on control requests and runtime events. Unchanged tags avoid a rewrite, and builds that only hit the cache can share a recent cleanup sweep.
2. The [Windows listener](../src/direct.rs) reserves new loopback ports before startup. A hidden instance of the same binary holds those listeners. It connects to the [guest](../crates/runtime/src/project/direct.rs) over [Hyper-V sockets](https://learn.microsoft.com/en-us/virtualization/hyper-v-on-windows/user-guide/make-integration-service). Only committed ports are forwarded. The existing WSL loopback listeners remain available. A failed replacement leaves the old routes intact. Removing a route releases its Windows port. The helper exits when its last route closes. The Windows helper uses two forwarding threads per active client and the supervisor caps concurrent data streams at 256.
3. On an exact repeat the CLI reads the manifest, service files and build contexts again. It signs a fresh nonce and the length-framed bytes with HMAC-SHA256. The [supervisor](../crates/runtime/src/project/live.rs) checks the signed request against its last successful input, validates each service, recomputes stage keys against the current cache and checks the actual tags. It signs the reply for that invocation. The probe has no commands to start a service, publish an image or run a build. No source files need to cross into WSL again on a hit.
4. The [build worker](../crates/runtime/src/project/builder/workspace.rs) mounts the base or restored checkpoint as a lower layer in its own mount namespace. Writes and deletions go to a private upper layer. Once the last write finishes, the builder unmounts the workspace and shares immutable files with the published image. [Checkpoint and cleanup details](layers.md)

### Changes specific to Tag Press

The original recipe suppressed Python bytecode during its offline smoke test. The current recipe allows bytecode during that step, so later starts can use it. The application code, health probe, half-CPU limit, 96 MiB memory limit, 32-task limit and read-only runtime root are unchanged.

Using the [original recipe](benchmarks/phase-4.10-control.json) on the final runtime gave **1811.04 ms median** and **1871.80 ms p95** over ten cached starts. Its twenty unchanged updates took **20.90 ms median** and **28.30 ms p95**. Runtime changes reduced the original recipe’s median start by 44%. Getting below one second also required the bytecode change. The control uses fewer fresh builds and edits, so compare the two target scenarios. Each run used an isolated project.

## Filesystem results

On the final source edit, the release stage reused the package install and the prefix through the package copy. Its two checkpoints copied **3,586,670 bytes** of regular-file contents. Publication linked **50,208,530 bytes** and copied **0 bytes**. The cached starts and unchanged updates created no stage workspaces or checkpoints. These counters exclude metadata, context transfer, application writes and OCI archives.

The [comparison script](../scripts/compare-native.ps1) also matched device and inode numbers of regular files against the pinned Python base. It counts each inode once per final extracted image. The retained 4.9 and 4.10 images both contain the last edit, version 1.0.10.

| Final extracted release | Regular bytes | Shared with Python base | Outside that base |
|---|---:|---:|---:|
| 4.9 | 46,632,321 | 0 | 46,632,321 |
| 4.10 | 49,913,703 | 45,490,955 | 4,422,748 |

The bytes outside the base fell by **90.5%**. Some are shared with other checkpoints. This measure excludes compressed blobs, the flattened tar layer, filesystem overhead and the WSL virtual disk. Total disk usage and physical I/O require separate measurements.

After the upgrade, the Tag Press Windows listener had a 7.75 MiB working set and 1.18 MiB of private memory immediately after a page request. The service cgroup reported 17.1 MiB after a repeated `up`. These one-time readings cover different processes and exclude the rest of WSL.

## Scope and reproduction

The host was an Intel Core Ultra 9 275HX running Windows x64 with the Locker WSL2 distro already active. Both releases used the same cached `python:3.13-alpine` image digest recorded in the reports. The test excludes booting WSL and pulling the base. The release binary ran without Docker.

- Each fresh build forced both run steps and fetched pinned wheels from PyPI. Network conditions affect that result. The build-only warmup also uses PyPI.
- Cached starts began after `down` and required a new healthy service with two stage hits. An unchanged update had to retain the service PID. Each source edit had to replace it, reuse dependencies and return the new version. Build-only samples stop at image publication, with a separate version check afterwards. PID checks and teardown are outside the timed interval.
- Direct publication requires a uniquely discoverable WSL VM and working Hyper-V sockets. Other systems use standard WSL localhost forwarding. On an older supervisor, restart the project once to use the new transport. Existing projects keep running through a binary deployment.
- The live check is for projects with active direct listeners, no Windows bind mounts and a combined framed request of at most 256 KiB. The supervisor retains this input in memory. Each listener uses a temporary session file in `%LOCALAPPDATA%\Locker\live`, deleted when its handle closes. It contains connection information and a session key. No project contents go into that file.
- Changes, cache misses, a due cleanup sweep, unavailable links, `--pull always` and `--no-cache` take the regular update path. OverlayFS failures fall back to a private copy. The targets apply to the measured fast paths.

After [deploying Locker](../README.md#build-and-install), run these commands individually from PowerShell 7.

```powershell
.\target\release\locker.exe pull python:3.13-alpine
.\scripts\measure-native.ps1
.\scripts\measure-native.ps1 -BuildOnly
.\scripts\measure-native.ps1 -Phase49Recipe -Fresh 1 -Starts 10 -Updates 20 -Edits 2
.\scripts\compare-native.ps1
```

The benchmark prints a new JSON path under `target/benchmarks` for each invocation. The comparison script defaults to the checked-in reports and needs both retained snapshots for the inode check. Supply `-Candidate PATH` to compare a fresh full run against 4.9. The stored 4.10 report combines the full run and build-only run as a JSON array.

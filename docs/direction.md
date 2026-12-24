# Locker’s direction

Locker is a lightweight container platform for running an application on a laptop and, eventually, across machines. Start with `locker.toml` and the CLI. A developer should be able to describe the app once, see what will change, and apply the smallest safe update. The desktop app will use the same plan and report the same results.

**The roadmap follows workload needs.** A feature earns priority when it makes a real application easier to run, faster to iterate on, or safer to operate. Compose and stack files give us useful migration paths and real test cases. Matching every Docker flag, API or historical behavior is outside the goal.

## The native workflow

Use `locker plan` offline, then `locker preview` against a live project. For example, editing just the bundled server in [the Mailroom](../examples/counter/locker.toml) gives a preview like this.

```text
Locker / counter    change preview
  keep      redis           image and settings unchanged · retain private writes
  replace   web             server.py changed · discard private writes and start fresh
  retain    deliveries      named volume
```

[Phase 4.8](workloads.md) gives the CLI and future desktop clients a versioned plan. Unknown build outputs remain explicit. `up` resolves the actual images, checks current service state again and applies the smallest update the planner can justify.

## Where the boundaries belong

- **Native experience.** Keep TOML small. Give common service, build, dependency, durability and scaling choices clear defaults. Keep existing Locker projects working. Keep OCI interoperability so users can move their applications.
- **Inputs.** Translate Locker TOML, Compose and supported stack declarations into one versioned description of the requested workload. Keep format-specific defaults and diagnostics at the input boundary. Give native builds and Dockerfile imports a shared build plan.
- **Execution.** Validate the description again at the trust boundary. Compare desired and observed state once, then use that decision for preview and execution. Recheck state changes before applying. Keep the runtime, image store, build cache and scheduler independent of file syntax.
- **Targets.** A local supervisor owns one project. A future cluster scheduler will place instances and reconcile failures across nodes. Report unsupported requirements before changing workloads. Never silently reduce a replicated service to one instance or treat a node-local volume as shared storage.

The [typed workload](../crates/core/src/workload.rs) crosses the process boundary. The Linux runtime has no dependency on the TOML and YAML input adapters. The [native build compiler](native-builds.md) and Dockerfile importer share a stage graph, cache and isolated executor.

## Image independence

Treat registry choice, interchange format and local storage as separate decisions. Today the resolver supports Docker Hub and locally built images. The [planner](../crates/core/src/changes.rs) compares opaque content identities. Keep registry endpoints, authentication and layer encoding outside the workload model.

After the core platform work, add a second image source and test offline transfer between machines. Keep OCI import and export as an interoperability goal. Evaluate a Locker-specific format only against measured pull bytes, time to first process, disk use, deduplication and verification cost. A local snapshot optimization can ship independently of a new distribution format.

## Which capabilities matter

| Workload need | Working today | Next outcome |
|---|---|---|
| Develop a multi-service app | Services, environment, dependencies, health checks, restart policies and selective updates | Support one-shot jobs and model configs and secrets explicitly |
| Build and distribute | Native and imported multi-stage builds, verified pulls and instruction caching | Portable image distribution and less filesystem copying |
| Connect and store data | Local networks, discovery, published TCP ports, volumes, binds and resource limits | Explicit storage locality and resource reservations |
| Scale and recover | [Local replicas](replicas.md), TCP balancing, automatic recovery, start-first updates and rollback | Add node placement, global services and node-loss recovery |

Existing supported inputs should keep passing their regression tests. Add compatibility for a specific workload when the underlying behavior can be honored. Document unsupported semantics and surface them in the CLI.

## How we will judge performance

Measure the whole developer workflow. Start with the current release on fixed hardware and repeat every scenario. Record image digests, resource limits, network settings, sample counts and cache state.

| Scenario | Evidence |
|---|---|
| Start a cached image and bring a project to health | Median and p95 latency, separating Windows and WSL overhead from Linux execution |
| Repeat `up` without changes | Wall time, bytes copied, builds executed and processes replaced |
| Edit one source file | Time to healthy response, dependency installs skipped and unaffected PIDs retained |
| Leave a project idle, then serve traffic | Total CPU and memory including helpers, throughput and p95 response latency |
| Rebuild repeatedly | Physical disk growth, bytes written, cache reuse and cleanup time |

The [Phase 4.9 baseline](native-builds.md#phase-49-measurements) covers application starts, no-op updates and source edits. The [Phase 4.10 comparison](performance.md) adds per-step file sharing and separates the runtime and application changes. Continue tracking idle memory and disk growth over time.

Use the [runtime](../scripts/measure-runtime.ps1), [web and Redis](../scripts/measure-counter.ps1) and [incremental build](../tests/layers.rs) checks as starting points. Compare competing tools only on equivalent workloads and isolation settings. Publish regressions alongside wins. Current measurements establish Locker’s own baseline. Relative performance remains unproven.

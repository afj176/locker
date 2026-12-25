# Locker’s direction

Locker is a lightweight container platform for running an application on a laptop or across Linux machines. Start with `locker.toml` and the CLI. A developer should be able to describe the app once, see what will change, and apply the smallest safe update. Locker Desktop uses the same plan and runtime for local projects.

**The roadmap follows workload needs.** A feature earns priority when it makes a real application easier to run, faster to iterate on, or safer to operate. Compose and stack files give us useful migration paths and real test cases. Matching every Docker flag, API or historical behavior is outside the goal.

## Phase 6 status

The [roadmap](../README.md) lists 17 working cluster proofs of concept from Phase 6 through [6.16](gateways.md). No further numbered Phase 6 milestones are currently scheduled. [Phase 7](desktop.md) builds a desktop interface on the CLI's plan, preview and inspection commands. [Phase 7.1](desktop-install.md) packages the app with its CLI and runtime for Windows, Linux and macOS. Both editions share a trust root and have separate signed release manifests. [Phase 7.2](https://locker.wiki/#downloads) adds public downloads, tray and menu bar support, old-version cleanup and shorter CLI installs.

[Global services](global-services.md) run one worker per eligible node in Desktop 0.2.13 and its matching Linux runtime. Desktop 0.2.14 fixes [replica verification during sustained writes](storage-resilience.md#late-writes-during-a-scrub). Two cluster follow-ups remain open. Repeat the failure and performance drills on independent physical machines when available, and run the [staging ACME drill](public-acme.md) on a dedicated public hostname. The local drills cover the native runtime and separate processes on one host.

## Phase 7 status

Desktop 0.2.12 adds [traffic controls](desktop-traffic.md), a quieter idle scheduler and [release checks](desktop-readiness.md) to the [volume recovery tools](desktop-storage.md) shipped in 0.2.11. No additional numbered Desktop milestones are scheduled. The [open work](desktop-readiness.md#open-work) lists two Desktop and two cluster follow-ups.

## The native workflow

Use `locker plan` offline, then `locker preview` against a live project. For example, editing just the bundled server in [the Mailroom](../examples/counter/locker.toml) gives a preview like this.

```text
Locker / counter    change preview
  keep      redis           image and settings unchanged · retain private writes
  replace   web             server.py changed · discard private writes and start fresh
  retain    deliveries      named volume
```

[Phase 4.8](workloads.md) gives the CLI and Locker Desktop a versioned plan. Unknown build outputs remain explicit. `up` resolves the actual images, checks current service state again and applies the smallest update the planner can justify.

## Where the boundaries belong

- **Native experience.** Keep TOML small. Give common service, build, dependency, durability and scaling choices clear defaults. Keep existing Locker projects working. Keep OCI interoperability so users can move their applications.
- **Inputs.** Translate Locker TOML, Compose and supported stack declarations into one versioned description of the requested workload. Keep format-specific defaults and diagnostics at the input boundary. Give native builds and Dockerfile imports a shared build plan.
- **Execution.** Validate the description again at the trust boundary. Compare desired and observed state once, then use that decision for preview and execution. Recheck state changes before applying. Keep the runtime, image store, build cache and scheduler independent of file syntax.
- **Targets.** A local supervisor owns one project. The [native fleet](native-fleet.md) replicates [membership](membership.md), placement, rollout progress and [named volumes](storage-engine.md) across 3–32 voters. Each node owns its workers. [SSH mode](cluster.md) remains available for simpler topologies. Report unsupported requirements before changing workloads. Never silently reduce a replicated service to one instance or treat a node-local volume as shared storage.

The [typed workload](../crates/core/src/workload.rs) crosses the process boundary. The Linux runtime has no dependency on the TOML and YAML input adapters. The [native build compiler](native-builds.md) and Dockerfile importer share a stage graph, cache and isolated executor.

## Image independence

Treat registry choice, interchange format and local storage as separate decisions. Today the resolver supports Docker Hub and locally built images. The [planner](../crates/core/src/changes.rs) compares opaque content identities. Keep registry endpoints, authentication and layer encoding outside the workload model.

After the core platform work, add a second image source and test offline transfer between machines. Keep OCI import and export as an interoperability goal. Evaluate a Locker-specific format only against measured pull bytes, time to first process, disk use, deduplication and verification cost. A local snapshot optimization can ship independently of a new distribution format.

## Which capabilities matter

| Workload need | Working today | Next outcome |
|---|---|---|
| Develop a multi-service app | Services, environment, dependencies, health checks, restart policies and selective updates | Support one-shot jobs and model configs and secrets explicitly |
| Build and distribute | Native and imported multi-stage builds, verified pulls and instruction caching | Portable image distribution and less filesystem copying |
| Connect and store data | Local networks, discovery, published TCP ports, volumes, binds and resource limits | [Storage locality](storage-locality.md), [replica health and repair](storage-health.md), live disk headroom and resource reservations |
| Scale and recover | [Local replicas](replicas.md), TCP balancing, start-first updates, rollback, [multi-host recovery](cluster.md) and [manager failover](native-fleet.md) | Test independent physical failure domains and add global services |

Existing supported inputs should keep passing their regression tests. Add compatibility for a specific workload when the underlying behavior can be honored. Document unsupported semantics and surface them in the CLI.

## How we will judge performance

Measure the whole developer workflow. Start with the current release on fixed hardware and repeat every scenario. Record image digests, resource limits, network settings, sample counts and cache state.

| Scenario | Evidence |
|---|---|
| Start a cached image and bring a project to health | Median and p95 latency, separating Windows and WSL overhead from Linux execution |
| Repeat `up` without changes | Wall time, bytes copied, builds executed and processes replaced |
| Edit one source file | Time to healthy response, dependency installs skipped and unaffected PIDs retained |
| Leave a project idle, then serve traffic | Total CPU and memory including helpers, throughput and p95 response latency |
| Commit replicated writes on two drives | [Storage runs](storage-performance.md) compare random throughput and 4 KiB median and p95 latency with replica checksums |
| Detect an idle replica fault and evacuate a full voter | [Fault tests](storage-health.md) check content hashes, repair counters, replacement copies and writer recovery. Measure time to detect, time to repair and latency during scrubbing on separate hosts. |
| Keep writing during replica recovery | [Paired latency trials](storage-recovery.md) include p50, p95, p99, retries and both recovered digests. Repeat with independent hosts and constrained links. |
| Lose voters during a rebuild | [Five-voter trials](storage-resilience.md) exercise three durable copies, simultaneous loss and quorum refusal. Repeat across independent hosts. |
| Lose the leader and writer during repair | [Partition and crash trials](storage-failover.md) track writer epochs, time until writes resume, coverage and reconciled data. |
| Recover through one-way links and successive failures | [Warm standby trials](storage-standby.md) measure the first acknowledged write after each loss. Repeat on independent hosts with network jitter, power loss and slower applications. |
| Exercise failover under continuous load | [Fire Drill](storage-chaos.md) tests delayed links, crashes, partitions and successive losses on a disposable Linux fleet. Measure independent-host tail latency and compare prediction quality over longer deployments. |
| Keep applications available under changing traffic | [Rush Hour](traffic.md) measures routing, automatic scaling and rolling releases against a live HTTP endpoint. Extend coverage to independent hosts, persistent sessions and mixed workloads. |
| Serve applications by domain | [Front Desk](ingress.md) routes each request, manages local or ACME certificates and shifts live canary traffic. [Night Shift](gateways.md) coordinates gateways, limits and certificate renewals. Public issuance and host-level failover still need independent validation. |
| Rebuild repeatedly | Physical disk growth, bytes written, cache reuse and cleanup time |

### Planned physical fleet benchmark

Repeat Phase 6.6 and Phase 6.7 on three independent Linux machines, each with its own physical drive. Record host and disk models, filesystem, kernel, link speed and network latency. Alternate the two releases on fresh test directories. Pin the same image digest and match block size, replication factor, checkpoint interval, request sizes and writer placement. Report per-host throughput, tail latency, verified replica checksums, catch-up time and interruption during node loss. Keep application timings separate from storage protocol timings. Local loopback results cannot establish those numbers.

The [Phase 4.9 baseline](native-builds.md#phase-49-measurements) covers application starts, no-op updates and source edits. The [Phase 4.10 comparison](performance.md) adds per-step file sharing and separates the runtime and application changes. Continue tracking idle memory and disk growth over time.

Use the [runtime](../scripts/measure-runtime.ps1), [web and Redis](../scripts/measure-counter.ps1) and [incremental build](../tests/layers.rs) checks as starting points. Compare competing tools only on equivalent workloads and isolation settings. Publish regressions alongside wins. Current measurements establish Locker’s own baseline. Relative performance remains unproven.

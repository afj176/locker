# Phase 6.12 · Warm standby writers

[Tag Team](../examples/tag-team/locker.toml) keeps one writer and prepares two replacements. Across six handoffs on a five-voter WSL2 fleet, the first acknowledged application write on the new node arrived about **427–469 ms** after each injected fault. This is a local proof of concept. Independent hosts, power loss, production traffic and longer application startup times remain unmeasured.

## Try Tag Team

Use matching 6.12 binaries with five native Linux voters. Follow the [fleet setup and upgrade instructions](storage-engine.md) and use the example as `locker.toml` in a fresh project directory. Replace the reserved peer addresses. Locker runs the Python image in its own runtime with a replicated FUSE mount. No Docker service is involved.

```toml
[cluster.storage_policy]
replicas = 3
warm_standbys = 2
failover_ms = 360
write_retry_ms = 9000
```

```sh
locker plan
locker preview --json
locker up
locker volume status --json
locker ps
```

The plan places the writer on Birch and names Cedar and Dune as standby candidates. Wait for `volumes.scratch.writer_ready`, both names in `volumes.scratch.warm_standbys` and three verified owners before a failure drill. The preview shows the plan. Status lists supervisors that have actually finished preparation. After a loss, watch `writer_epoch`, `writer`, `promoted_from_standby`, `writer_ready` and `version`. The epoch changes with a new assignment. A mount increments the version even before the first application write.

| Setting | Default | How to choose |
|---|---:|---|
| `warm_standbys` | 0 | Request up to four per writer, fewer than the number of native voters. Each consumes a supervisor process, memory and pinned image storage. |
| `failover_ms` | 3000 | Accepts 300–3000 ms. A short window increases heartbeat traffic and the risk of false eviction during jitter, CPU pauses or disk stalls. Use 360 only on a measured low-latency fleet. |
| `write_retry_ms` | 9000 | Allow at least twice the expiry interval and at most 10000 ms. A surviving mount uses this budget for transient errors. |

## What is warm

A standby resolves and pins the workload image, prepares a private working directory and enters the Linux supervisor namespace. It waits without a volume socket, a writable mount or running application code. The scheduler checks spare CPU, memory, labels, slots and disk pressure in storage placement order. Active tasks take priority, so the actual count can fall below the request.

Each voter sends a fresh challenge on its outbound peer stream and expects a single-use echo on the independent return stream. The original send time bounds freshness. Continued one-way reports cannot indefinitely sustain membership in the live set. The configured window also scales Raft ticks and worker checks. Losing a majority retires local stateful leases.

The leader prefers healthy, synchronized candidates, favoring a prepared supervisor within a health tier. After Raft commits a new assignment, the matching worker creates the socket for its new key and releases the waiting supervisor. The program then mounts the volume and starts. If a suitable standby is unavailable the worker can start normally. A retired key cannot commit new writes. Returning peers catch up and refill the standby pool automatically.

A busy election, missing blocks, slow application initialization or a cold start can exceed a second. Every acknowledged mutation still requires a Raft majority and the configured durable copy count. In a five-voter fleet with three copies, losing a third voter stops progress. A warm supervisor cannot preserve in-memory transactions or fence an application's external side effects.

## Five live trials

The [measurements](storage-standby.json) include the fault markers, acknowledgement timestamps, 317 status samples and export checks. The same host ran five separate unprivileged Linux voters with distinct state, mTLS identities and a loopback-only network namespace. One shared clock made it possible to compare application timestamps across processes.

| Fault | Handoff | Fault to first new write, approx. | Recorded write gap | First observed ready |
|---|---|---:|---:|---:|
| Leader and writer killed during repair, original probe | Birch → Dune | 445 ms | 448.2 ms | 2,410 ms |
| Same fault with the shipped probe | Birch → Dune | 437 ms | 446.3 ms | 570 ms |
| Drop traffic to Birch's peer port | Birch → Cedar | 469 ms | 153.2 ms | 760 ms |
| Drop traffic from Birch to peer ports | Birch → Cedar | 427 ms | 428.9 ms | 520 ms |
| Kill the writer | Birch → Cedar | 437 ms | 438.9 ms | 540 ms |
| Kill its ready successor 690 ms after the first loss | Cedar → Atlas | 434 ms | 436.4 ms | 580 ms |

- **Repair under load.** With Cedar offline in the disposable lab, we set its packs aside, restarted it and waited for active repair. Both runs showed 96 KiB copied when we killed Atlas and Birch together. The first run elected Dune. The second elected Cedar. Dune took the writer both times.
- **Asymmetric isolation.** Rules specific to each voter's user and destination port dropped 538 packets toward Birch and, in a separate run, 475 toward the other voters. The opposite connection direction remained available. In the inbound trial Birch still acknowledged writes for roughly 315 ms after the fault. That explains the shorter recorded gap. We lifted the rules after 4.41 and 3.90 seconds respectively.
- **Cascade.** Cedar was ready before the second loss. Atlas had already joined the standby pool and took over while Birch and Cedar were both absent. The two handoffs took about 1.12 seconds from the first loss to Atlas's first write, with successful writes on Cedar in between.

Each trial started with a planned deployment. We retried a busy `locker down` between trials. During each fault, recovery and rejoin required no deployment or manual reassignment. We restarted killed processes using their original state. Every trial finished with all five voters online, three verified owners and two warm standbys. Coverage briefly fell to one fully verified owner during repair. The final additional scrub passed the requested index on all three owners with zero faults or unresolved blocks.

## How the timing probe works

The example checks an 8 MiB random seed on launch, then writes and reads back a checksummed 4 KiB counter every few milliseconds for three minutes. It creates `/tmp/ready` after the first successful write and read. The first trial used a two-second health interval. The example now probes every 50 ms during its two-second startup window. The status times include polling and command latency.

The injection marker comes from `/proc/uptime` just before the signal or first drop rule, at 10 ms resolution. The application records `time.monotonic_ns()` immediately after `pwrite` returns. Its next page persists that acknowledgement. The recorded gap therefore includes one extra write interval and gives a conservative estimate of the interruption. The history holds eight handoffs. Planned restarts between trials are excluded. For independent hosts, measure from one external client instead of subtracting timestamps from different clocks.

After every trial we exported `locker volume backup scratch`, reconstructed the seed, decoded the raw or LZ4 counter page and verified both SHA-256 checksums. The same seed survived all five exports. The final counter was 31,414.

## Repeat the automated checks

```sh
cargo test --locked -p locker --bin locker tests::physical::failures::handoff -- --nocapture
```

These tests check stale heartbeat rejection and constrained placement. The failure test uses real TLS, Raft and storage with simulated worker readiness. It blocks incoming frames on two consecutive writers, requires a new key each time, tries stale writes at the current version, heals both links and compares every page on all preferred owners. The Linux trials above exercise the actual supervisors and mounted workload.

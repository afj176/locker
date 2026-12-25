# Phase 6.11 · Writer failover

Locker can move a stateful workload when the Raft leader and the volume writer fail together during replica repair. A surviving writer retries through an election on the same mount. When its machine fails, a replacement starts from committed data. There is a measurable gap while the fleet elects a leader, commits ownership and restarts the application.

## Configure the fleet

Use [Five](../examples/five/locker.toml) with five separate voter directories and matching 6.11 binaries. Copy it to a fresh project as `locker.toml`, set the peer addresses and follow [fleet setup](storage-engine.md). The example uses native Linux namespaces, FUSE, loopback TLS in the lab and a Python image fetched by Locker. Docker is unnecessary. The policy includes these settings.

```toml
[cluster.storage_policy]
replicas = 3
failover_ms = 1200
write_retry_ms = 9000
write_hedge_ms = 12
adaptive_recovery = true
write_target_us = 2000
repair_mib_per_sec = 2
recovery_min_mib_per_sec = 1
```

| Setting | Default | Meaning |
|---|---:|---|
| `failover_ms` | 3000 | A voter report expires after this interval. Range 1200–3000. It also scales the cadence of fleet heartbeats, election ticks and the initial placement delay. |
| `write_retry_ms` | 9000 | Total time allowed for a mount or mutation including retries. Must be at least twice `failover_ms` and at most 10000. |
| `write_hedge_ms` | 12 | Delay before trying additional eligible peers for an explicit copy count. Zero disables extra requests for slow replies. |

The short 1,200 ms example assumes low-latency links. Leave more time for noisy networks or busy hosts. Expiry is a failure detector. It cannot guarantee a replacement within that interval. The Raft election is randomized. Keep images cached on potential replacements and reserve capacity for the displaced writer.

```sh
locker preview --json
locker up
locker volume status --json
locker ps
```

Watch `leader` and `term` alongside `volumes.scratch.writer`, `writer_epoch`, `writer_ready` and `version`. The epoch identifies a committed assignment. A mount also increments the volume version. Readiness comes from the most recent worker report and can lag the first application write. A partitioned peer can appear online until reports expire. Acknowledging a mutation always requires a committed entry.

## What happens during a failure

1. The leader sends each changed page to the selected replicas. A missed deadline can start up to two more pushes at once, limited by the number of copies still needed. Each peer gets at most one attempt per batch. With adaptive recovery, an owner that lost the race moves behind responsive peers until a fresh report. A slow foreground read can ask another voter after 20 ms. Background repair stays within its separate receive budget.
2. The mount watches for a leader change during an outstanding call. It retries temporary errors within one overall deadline and stops on an explicit fence. The state machine remembers a digest of the last mutation frame for each volume, including its assignment and input version. These receipts survive journal replay and checkpoints.
3. When a reply goes missing, an exact retry from the same authenticated writer at the immediately preceding version can recover the acknowledgement. The leader commits a fresh Raft barrier before confirming it. That barrier leaves the file version unchanged. Different bytes, older versions and retired assignments cannot use the receipt. A fresh mount or restore clears it. This covers the serial mount protocol. Applications must still handle their own transaction boundaries and external side effects.
4. A voter that loses its majority retires stateful leases. A majority can reassign a missing writer through a committed ownership change. The old node cannot commit writes under its previous key. A replacement can read surviving blocks while repair continues. Background balancing keeps the new writer in place after a peer returns, except when disk pressure or a failed assignment forces a move. Explicit deployment and topology changes can also move it.
5. Reconnected voters replay missing entries or install a checkpoint. Block repair restores preferred replicas. Reconciliation follows the majority's committed history. There are no independent minority writes to merge.

Five voters with three copies can acknowledge new pages on three eligible survivors. They still need a reachable, intact source for previously committed blocks. If the only good copy is cut off, the application may have to wait. An unavailable majority, insufficient durable destinations, a fenced mount or an expired retry budget can stop writes. Reserve space for replacement copies. Keep independent backups.

## Fault tests

The [measurements](storage-failover.json) separate the Linux workload observations from the Rust protocol tests. All trials used one Windows host. Independent-host network and power failures remain to be tested.

### Live Linux workload

Five unprivileged voter accounts ran inside one disposable WSL2 guest with separate stores and a private network namespace. Locker pulled the image and mounted an 8 MiB seed and a 4 KiB checksummed counter through FUSE. The application read back every write. The peer addresses in [Five](../examples/five/locker.toml) were replaced with private loopback endpoints. All voters had the image cached.

We placed the leader on a spare before starting each run. Birch hosted the writer. We stopped Cedar, moved its disposable packs aside while offline, restarted it and waited for actual copying. Dune retained a complete source. We injected the faults outside the application and left Locker to elect, reassign and repair. Never remove packs from a live fleet.

- In the **partition**, packet filter rules inside the private namespace dropped traffic both ways between the two voter groups, including existing connections. The operator retained access to the five processes. The rules recorded 1,018 dropped packets in the final trial. We restored connectivity without restarting the isolated voters.
- In the **crash**, the leader and writer processes received a simultaneous hard stop. We later restarted them with their original identities and state directories.

All times below are seconds from fault injection, sampled at the completion of each status command. The first observed application progress excludes the single version increment caused by a mount. The first two runs preceded the final change to how the leader remembers slow peers.

| Trial | Failed leader and writer | New leader and writer | Writes observed by | Three verified survivors | Links restored or voters restarted | All healthy by |
|---|---|---|---:|---:|---:|---:|
| Initial split | Atlas and Birch | Cedar and Dune | 1.78 | 5.66 | 9.32 | 12.20 |
| Initial crash | Elm and Birch | Atlas and Dune | 1.48 | 4.54 | 8.63 | 12.20 |
| Final split | Elm and Birch | Cedar and Dune | 1.79 | 4.64 | 9.34 | 11.91 |
| Final crash | Atlas and Birch | Cedar and Dune | 1.48 | 4.55 | 8.65 | 12.25 |

The operator polled roughly every 250 ms during the fault and every 350 ms after reconnection, plus command time. These observations give upper bounds on when progress became visible in these trials. They cannot establish a maximum recovery time. The leader was still receiving blocks when Dune resumed writes in both final runs.

Coverage fell as low as one fully verified owner during both outages. Three survivors still had to persist every new page. On rejoin the preferred set briefly had two verified owners as Birch caught up. All five voters returned to healthy status without a manual scrub or a second move of the writer. We then requested an extra scrub. Every preferred owner passed the scrub index with zero unresolved blocks. During the initial partition the old writer timed out and its attempt to reclaim ownership was denied.

Each backup contained a seed matching its stored SHA-256 and a counter with a valid embedded checksum. From the first through the fourth export the counter advanced from 2,516 to 17,088. The version rose from 2,539 to 17,117. The difference covers 14,572 writes and six mounts, one planned start and one failover for each intervening trial.

### Automated storage tests

The Rust tests create temporary voters and use the production TLS, Raft and block storage paths. Worker readiness is simulated. The figures below come from a debug test run and include scheduling delays. They describe different faults from the healthy release-build timings in [Phase 6.10](storage-resilience.md).

| Test | Observed result |
|---|---|
| Two silent owners | The first write finished in 30.98 ms with three durable copies and two extra attempts. The next 64 writes needed no extra attempts. Median 2.321 ms, p95 2.891 ms, maximum 4.340 ms. |
| Silent leader during repair | The same writer and mount completed 64 of 64 writes. One write waited 958.618 ms across the election. The other 63 took at most 3.106 ms each. |
| Reply lost after commit | The exact retry succeeded in the same operation. After another election the receipt still confirmed that version. A changed payload was fenced. The volume advanced exactly once. |
| Leader and writer lost together | The replacement completed 41 writes with the two voters absent. The original writer was fenced even with the correct new version. Every page matched on all three preferred owners after each crash and partition trial. |
| Majority lost | The existing negative test leaves two of five voters and requires two data copies. No mutation was acknowledged until the majority returned. |

To repeat the protocol tests from a source checkout, run the following. The test-only traffic controls operate inside isolated voters. They never connect to the configured production addresses.

```sh
cargo test --locked -p locker --bin locker tests::physical::failures -- --nocapture
```

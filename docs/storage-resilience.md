# Phase 6.10 · Storage under load

Locker kept three owners verified throughout the healthy write samples. With a replica already rebuilding, two voters stopped together and writes kept advancing on the three survivors. On a separate three-voter benchmark, the slowest observed write during repair fell from 23.55 to 12.33 ms. Recovery took longer.

## Run the five-voter example

Use [Five](../examples/five/locker.toml) as `locker.toml` in a new project. Replace the five reserved addresses, then follow the [fleet setup](storage-engine.md) with matching 6.10 builds and a disposable state directory per voter. The Linux runtime mounts the volume through FUSE. The operator can run on Windows. No Docker daemon is involved.

```sh
locker preview --json
locker up
locker volume status --json
locker volume scrub
locker volume status --json
locker volume backup scratch
```

Birch writes to a 128 MiB volume. Cedar and Dune are the other preferred owners. Atlas and Elm provide spare capacity. Each start checks an 8 MiB seed, writes and reads back a checksummed 4 KiB counter for a minute, checks the seed again and sleeps. Repeat the status command during writes and after a scrub. A scrub request returns before the check finishes.

```toml
[cluster.storage_policy]
replicas = 3
repair_mib_per_sec = 2
adaptive_recovery = true
recovery_min_mib_per_sec = 1
write_target_us = 2000
write_hedge_ms = 12
adaptive_scrub = true
scrub_seconds = 30
scrub_batch = 32
```

### Check verification during writes

The leader pins the applied Raft index (`verification_index`), storage change (`storage_index`), owners and volume versions at the start of a report. It asks the peers in parallel for coverage at that point. These calls run outside the Raft loop. Each peer can briefly wait to apply the commit. A missed response, a known fault or a verification interval that starts too late cannot certify that version. Heartbeats still inform placement and liveness.

An owner with a verified base can advance as commits arrive when every new block has already passed local verification. Metadata-only edits can advance without a disk scan. A missing block breaks that chain. A scan can catch up across verified writes while preserving gaps. Reads and full scrubs still check stored bytes for damage.

- `verified_owners` counts target owners covering the report's storage index with no outstanding errors. `synced_through` gives each node's coverage. The volume version and Raft indexes use different sequences.
- `metrics.verified_commits` counts incremental advances. `metrics.scrubbed_through` tracks completed full checks. Check it against `scrub_request` and confirm `unresolved` is zero after a manual scrub.
- During replacement the count can drop even when each new page has enough durable copies. A receiver may acknowledge a new block while older data is still arriving. Locker still requires the configured copies of each changed block and a Raft majority for metadata.

### Late writes during a scrub

With an explicit copy count the leader can send a slow write to a spare. Once the requested number of voters acknowledge durable copies, the writer can continue. The preferred owner can still be waiting for its own disk sync.

A five-voter regression exposed two causes of lag. After a spare won, the leader stopped waiting for the original upload and routed later writes away from the slow owner until a heartbeat. On the receiver, a missing digest at commit time broke incremental verification even when that exact digest arrived immediately afterward. A running scrub could finish with an older view.

We held Birch's pack lock across four consecutive writes to different pages. The original code left Birch with one of those pages and two verified owners in the report. Finishing the deliveries alone put all four pages on disk, but verification still stopped four commits early. The corrected test checks all three owners, reads the four pages back and requires zero extra repair copies.

- **Delivery.** With adaptive recovery and hedging enabled, a spare still counts only after a durable reply. The leader lets the original upload finish in the background. While waiting it can queue up to 32 additional encoded frames of at most 64 KiB each for the slow owner. The queue drains only when that owner acknowledges the first upload. It shares a 500 ms deadline with that upload's remaining wait. A heartbeat can restore normal routing sooner. Queued work cannot contribute another acknowledgment to the same write.
- **Verification.** A voter with a clean base tracks up to 256 late page references in commit order. Each receipt must appear in the local verified digest index. One missing page holds back its entire commit and later commits. Probes share the existing 120 ms wait between metadata application and pending page verification. They check the original requested index throughout. The Raft thread never waits for a probe or a pack sync.
- **Failure paths.** A queue limit, timeout or missing receipt leaves normal inspection and repair responsible for any gap. A fault revokes verification. A sweep discards pending references after retaining the proven prefix. Checkpoint restore and actual repair reset the pending list. The list and delivery queues are local and ephemeral.

Run the [sustained test](../src/cluster/fleet/tests/physical/failures/verification.rs) from the repository root. It uses five voters on loopback with real TLS, Raft journals and packed data on disk. It simulates application readiness. Set `LOCKER_VERIFY_WRITES` to an integer from 1,000 to 100,000 to override the default of 5,000 writes.

```sh
cargo test --locked --release -p locker --bin locker sustained_verification_under_load -- --ignored --nocapture
```

Three concurrent clients check every preferred owner's coverage during 4 KiB writes. The test requests a scrub every 250 writes and stalls one owner's pack lock for 28 ms per interval, rotating through the two followers and the leader. It checks the final 512 pages against expected bytes on each owner. Run `cargo test --locked --workspace` in another terminal during the drill to add concurrent load.

#### Results on December 25, 2026

All four final runs kept all three owners verified at every sampled index, including during active scrubs. The three owners each passed a byte-for-byte read of the final 2 MiB test file in every run. A report is one client snapshot. The clients can observe the same index.

| Test | Writes | Reports | Reports during a scrub | Extra write attempts | Median write | p99 write | Max write |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Windows debug | 5,000 | 2,810 | 711 | 28 | 10.374 ms | 21.438 ms | 122.892 ms |
| Windows release | 12,000 | 5,956 | 2,607 | 66 | 5.552 ms | 17.676 ms | 132.178 ms |
| Windows release with both suites | 10,000 | 5,107 | 2,174 | 46 | 5.542 ms | 14.609 ms | 39.469 ms |
| Linux release in WSL2 | 10,000 | 8,475 | 1,767 | 64 | 11.904 ms | 24.296 ms | 88.518 ms |

The latencies include the induced disk stalls and concurrent load. The Windows runs overlapped builds or tests. The 10,000-write Windows run overlapped the debug and release workspace suites together. Five debug and two release workspace runs passed all 131 default tests each. Linux ran the stress test alongside 27 storage tests on the guest filesystem. Both operating systems shared one x86-64 computer. Repeat on independent hosts before drawing conclusions about network latency or separate physical disks.

### How Locker divides bandwidth

The leader times successful data writes through replication and commit. The smoothed time (`write_ewma_us`) gives the newest write one eighth of the weight. A write over twice the target also signals a spike for 650 ms. Followers receive the leader's feedback through fleet heartbeats. The receiver checks it between repair batches, sharing one budget across volumes. Live data takes precedence over blocks used only by snapshots.

| Last batch priority | Decision | Five example |
|---|---|---:|
| `urgent` | Eligible live voters have fallen to the larger of the required copies and the majority, or below. This takes precedence over slow writes. | 2 MiB/s |
| `yielding` | Recent writes and either a spike or a smoothed time above the target | 1 MiB/s |
| `normal` | Recent writes within budget | 2 MiB/s |
| `idle` | No write in the last 300 ms | 2 MiB/s |
| `fixed` | Adaptation disabled or unlimited repair configured | Configured cap |

`adaptive_recovery` defaults to true. `write_target_us` defaults to 2,000 and accepts 100 to 1,000,000. It is a tuning signal. The optional positive floor must fit within a positive cap and requires adaptation. If omitted, the floor is one quarter of the cap rounded down, at least 1 MiB/s. A zero cap keeps unlimited repair. The budget covers incoming repair payloads per receiver with up to 64 KiB of credit. Actual throughput depends on peers and storage.

Check `metrics.repairing` alongside `recovery_priority` and `recovery_rate_mib`. The last decision remains visible after repair stops. `limited_batches`, `urgent_batches` and `priority_changes` track decisions since startup.

For a repairing write destination Locker can ask a spare sooner, after up to twice the write target rounded up to milliseconds, bounded by the configured hedge delay. Verification lookups avoid the pack I/O lock. Checkpoint accounting tracks the committed prefix incrementally and journal recovery checks torn tails on reopen. Explicit retries start with a short backoff. The write path retains its durability checks.

## Simultaneous failures

Five native voter processes used separate unprivileged accounts and storage paths in one WSL2 guest. They communicated over loopback TLS. Locker fetched the Python image and ran the writer. Birch led and hosted the writer. We stopped Cedar and set aside its disposable block packs while offline, then restarted it with empty storage. This fault injection belongs in a throwaway lab only.

The first attempt triggered on a spare's repair before Cedar was ready. The version held at 734 for two roughly half-second polls, then advanced. The repeat waited for Cedar itself to report active repair and 229,376 bytes copied. We then stopped Dune and Elm back to back.

| Repeat observation | Result |
|---|---|
| Healthy writes | All five samples showed three verified owners as the version rose from 6,047 to 6,148. |
| Both voters stopped | The version advanced at all 18 polls, from 6,397 before loss to 7,319 before rejoin. This sampling cannot rule out shorter stalls. |
| Coverage and priority | The count fell to one. By poll 6 both missing voters had expired from health reports and Cedar had switched from yielding to urgent. Birch, Cedar and Atlas reached three verified copies by poll 12. |
| Rejoin | Coverage briefly fell to two when preferred owners returned. Birch, Cedar and Dune were current again by rejoin poll 7. |
| Final check | Healthy at volume version 11,559. All three owners completed the requested scrub through index 11,567 with zero unresolved blocks. Cedar recorded 93 yielding and 164 urgent batches. |
| Independent backup checks | Both reassembled seeds matched their saved SHA-256. Each counter page passed its embedded digest check. The counter advanced from 5,493 to 11,536. The 6,044-version difference includes 6,043 writes and one remount. The second export reused 2,049 blocks and added one. |

The automated five-voter test forces contention with a 100 µs target. In the recorded run it acknowledged 200 writes during repair with two voters down, then compared every page on the three preferred owners after rejoin. A second test stopped three voters with two data copies configured. The remaining pair could not acknowledge a write without a majority. The volume version stayed unchanged until quorum returned and a new write succeeded. A separate test checks live reports during 500 writes and a scrub.

## Write latency comparison

The [raw results](storage-resilience.json) include every protocol latency, the two fault tests and both Linux sampling runs. The [6.9 reference](storage-recovery.json) comes from the earlier trials. Each row pools three release trials using nearest-rank percentiles.

| Version and condition | 4 KiB writes | Median ms | p95 ms | p99 ms | Maximum ms |
|---|---:|---:|---:|---:|---:|
| 6.9 healthy | 6,144 | 1.356 | 1.678 | 2.075 | 13.855 |
| 6.10 healthy | 6,144 | 1.248 | 1.499 | 1.769 | 11.518 |
| 6.9 rebuilding | 8,049 | 1.432 | 1.799 | 2.267 | 23.551 |
| 6.10 rebuilding | 10,774 | 1.278 | 1.619 | 2.136 | 12.333 |

The observed rebuild maximum fell 47.6% and p99 fell 5.8%. All 10,774 measured rebuild writes succeeded without an application retry. Request-to-finish times rose from 4.29–4.36 s to 4.81–5.17 s as recovery yielded bandwidth. These are sample maxima. The test establishes no hard latency bound.

| 6.10 trial | Leader | Writes during repair | Yielding batches | Request to finish |
|---|---|---:|---:|---:|
| 1 | Cedar | 3,420 | 44 | 4.806 s |
| 2 | Atlas | 3,508 | 39 | 5.015 s |
| 3 | Birch | 3,846 | 64 | 5.166 s |

The [Rebuild](../examples/rebuild/locker.toml) benchmark uses three voters and two copies on one Windows host with two WD PC SN8000S NVMe drives. Atlas and Cedar use D on disk 1. Birch writes on C on disk 0. Each run seeds 8 MiB and issues 2,048 serial random 4 KiB overwrites before losing Cedar's temporary packs. The timed loop runs during active repair. The harness then issues 32 more writes, reopens the journals and packs and verifies the data on both replicas.

Timing covers the native storage request, loopback TLS, synced block packs and Raft. Worker readiness is simulated. Image startup, FUSE and the separate five-voter outage are outside the timer. Atlas led all 6.9 trials. Different leaders, OS scheduling and sample counts limit attribution. Independent machines, power loss and simultaneous loss of the writer or leader remain untested here.

### Repeat from a source checkout

Use cached Rust dependencies. The tests create temporary fleets and replace the example addresses. Keep the workspace and temporary directory on separate drives to match the benchmark. Omit `-Summary` to retain raw nanoseconds.

```powershell
cargo test --locked -p locker --bin locker tests::physical::failures -- --nocapture
1..3 | ForEach-Object {
    ./scripts/measure-rebuild.ps1 -MiB 8 -Patches 2048 -Summary
}
```

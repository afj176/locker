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

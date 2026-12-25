# Phase 6.9 · Writes during recovery

Locker lets an application keep writing while another voter rebuilds its replica. A background worker on each receiving voter fetches missing data for live files and retained snapshots. It shares one bandwidth budget across those volumes. A write still needs every required durable block acknowledgement and a Raft majority.

## Use the controls

Start with [Rebuild](../examples/rebuild/locker.toml) on a **disposable** three-voter fleet. It uses the native runtime and FUSE. Follow [fleet setup](storage-engine.md) with the matching 6.9 builds and set the three addresses before enrollment. In the project directory, use the operator identity to run

```sh
locker preview --json
locker up
locker volume status --json
locker volume scrub
locker volume status
```

Each start verifies an 8 MiB random seed, then writes a 4 KiB counter page repeatedly for 60 seconds. Each write is read back and checked against its sequence number and SHA-256 digest. The writer rechecks the seed before going idle. `locker volume scrub` requests a pass over the protected data. Running it on a healthy fleet can exercise adaptive scanning without damaging data. Use the separate test harness below to simulate a lost replica.

Merge these settings into `locker.toml` and apply with `locker up`.

```toml
[cluster.storage_policy]
replicas = 2
repair_mib_per_sec = 2
adaptive_scrub = true
scrub_batch = 32
scrub_seconds = 30
write_hedge_ms = 12
```

| Setting | Default | Effect |
|---|---|---|
| `repair_mib_per_sec` | 32 | Shared incoming budget for each recovering voter. Choose 1–4,096 MiB/s or 0 for unlimited. |
| `adaptive_scrub` | true | Adjusts work between chunks using the time since the latest committed page write. Set false for fixed batches. |
| `scrub_batch` | 32 | Upper bound of 1–128 block IDs per inspection batch. |
| `scrub_seconds` | 300 | Full-pass interval after the previous check, from 2 to 86,400 seconds. |
| `write_hedge_ms` | 12 | Delay before sending a slow write to one additional eligible voter. Choose 1–1,000 ms or 0 to disable this extra attempt. |

### How work is shared

The receiver reserves uncompressed page capacity before a peer fetch. Credit is capped at 64 KiB, one large page. A short tail or a failed lookup may consume a full page of credit. Multiple receivers each get a separate allowance. TLS, protocol overhead and retransmissions can increase network usage. Foreground reads, writes, operator backups and Raft use their own paths. Budget waits hold no disk mutex or Raft state lock.

For the first 75 ms after a write, inspection batches shrink to at most eight IDs. Through 250 ms the limit is sixteen. Idle scans use the configured maximum. Healthy full-scan chunks pause for 6, 3 or 1 ms respectively. Fixed scans use 2 ms. Missing data is fetched with the receive budget. This lets verification make progress even under sustained traffic. Each repair is checked against the requested digest and reread from disk.

When a write is slow, the leader can send the same block batch to a spare. The first required set of distinct durable responses wins. An immediate failure can use an available spare without waiting for the timer. The default all-voter policy already sends to everyone. The generation fence still rejects a write prepared across a sweep or a policy change. Extra copies are eligible for normal collection after the preferred owners report complete data.

**Availability depends on surviving capacity.** With two required copies on three voters, the two eligible survivors can keep accepting changed blocks. A majority, a valid writer assignment and any original bytes needed for partial writes must still be available. Loss of the writer or the leader can introduce a separate restart or election delay. If no good source remains, see [repair limits](storage-health.md#repair-limits).

### Observe a rebuild

`locker volume status --json` reports the applied policy and per-voter `metrics`. Watch `repairing`, `copied_bytes`, `repair_batches`, `repair_wait_ms` and `scan_done`. `adaptive_batches` counts full-scan chunks run under recent write load. `scan_batch` reports the most recent inspection limit. `write_hedges` counts extra slow-write attempts on the leader. Counters reset when the voter restarts.

In Phase 6.9, `verified_owners` compares inspection progress against the **latest** storage commit. [Phase 6.10](storage-resilience.md) uses a pinned verification index and adaptive repair budgets. During continuous updates a sample can lag behind, so check the writer's version and status as well. After writes settle, confirm the expected coverage, `unresolved = 0` and no inspection error.

## Latency during replica rebuilds

Three paired release trials used one Windows host, two WD PC SN8000S NVMe drives with NTFS and three voters over loopback TLS. Atlas led all trials. Atlas and Cedar used D on disk 1. Birch hosted the writer and stored data on C on disk 0. The two required owners were Birch and Cedar. The benchmark used a 2 MiB/s repair budget with adaptive scanning enabled.

| Phase | Successful 4 KiB writes | Median | p95 | p99 | Maximum |
|---|---:|---:|---:|---:|---:|
| Healthy | 6,144 | 1.356 ms | 1.678 ms | 2.075 ms | 13.855 ms |
| Rebuilding | 8,049 | 1.432 ms | 1.799 ms | 2.267 ms | 23.551 ms |

The median rose by 0.077 ms (5.7%) and p99 by 0.192 ms (9.3%). No measured write failed or required an application-level retry. The largest observed stall was 23.55 ms. These timings describe one host and workload. Disk caches, OS scheduling and peer placement can change the result.

| Trial | Healthy writes | p50 ms | p99 ms | Rebuild writes | p50 ms | p99 ms | Request to finish |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1 | 2048 | 1.365 | 1.991 | 2703 | 1.430 | 2.153 | 4.305 s |
| 2 | 2048 | 1.358 | 2.111 | 2656 | 1.455 | 2.259 | 4.288 s |
| 3 | 2048 | 1.346 | 2.146 | 2690 | 1.410 | 2.549 | 4.363 s |

The [raw measurements](storage-recovery.json) include every write latency in nanoseconds, the policy, retry counts, bytes copied, pacing time and final replica digests. Percentiles use nearest rank across all individual writes in each phase. Each trial used the same cluster for both phases and measured the healthy phase first. The results do not isolate the effect of any single control.

1. The release harness creates temporary voters with fresh identities and random loopback ports. It uses Locker's actual TLS, replication, synced block packs, Raft journal and asynchronous checkpoints. Worker readiness is simulated. The timer surrounds a single sequential storage call, including any protocol retry. Data generation, post-run verification, container startup and FUSE are outside the timer.
2. It seeds 8 MiB of random data and overwrites a 4 KiB page with fresh random bytes 2,048 times. After convergence, the harness discards only the temporary Cedar packs and requests a full check. Timing resumes as soon as the receiver reports active repair. The loop issues writes until the repair pass ends. A final in-flight call can finish across that boundary.
3. Each trial copied exactly 8,388,608 bytes from peers. The receiver spent 3.25–3.29 seconds waiting on its budget and adjusted 252 inspection batches under load. The request-to-finish interval includes detection. Thirty-two further writes followed each rebuild. Both recovered journals matched the expected version. Reopening the packs and hashing the ordered file bytes produced the expected digest on both owners.
4. No extra slow-write attempts were needed in these trials. A separate test holds one owner's block index locked and verifies that two other voters persist the write before it releases the blocked owner. It also checks that the original owner catches up.

### Repeat the storage benchmark

Run from a source checkout with Rust dependencies cached. Use a workspace and system temporary directory on separate drives to match this placement. The harness replaces peer addresses and uses test-only directories. It requires the Rebuild names, a 4 KiB page volume, two copies, a positive repair rate no higher in MiB/s than the seed size in MiB, `gc_seconds` of at least 120 and `scrub_seconds` of at least 20.

```powershell
1..3 | ForEach-Object {
    ./scripts/measure-rebuild.ps1 -MiB 8 -Patches 2048 -Summary
}
```

Omit `-Summary` for all timing samples. Pass `-File` to try a copy of the example with different settings. The Rust test also accepts `LOCKER_BENCH_FILE`, `LOCKER_BENCH_MIB` and `LOCKER_BENCH_PATCHES` with `cargo test --release --locked -p locker --bin locker rebuild_write_benchmark -- --ignored --nocapture`.

## Linux workload check

A separate run used three native Linux voters with separate accounts and stores in one WSL2 distribution. Locker pulled the Python image, mounted the volume through FUSE and ran the Rebuild application without Docker. During the write loop we stopped Cedar, set its disposable packs aside while it was offline and rejoined it with empty block storage. This was a lab fault injection. Never manipulate a deployed fleet's block directory by hand.

The first sampling shell ended along with the rejoined Cedar process. Atlas and Birch retained two verified copies and exported a valid backup. We repeated the run with Cedar's shell held open through the final check.

| Observation in the repeat run | Result |
|---|---|
| Writer during loss and return | Birch throughout all 20 samples. The version rose at every sample. |
| While Cedar reported `rebuilding` | Version 7,385 to 7,757 across eight samples. Cedar copied 8,392,768 bytes by the next report. |
| Continuous writes | Each sampled owner lagged the newest commit. Strict `verified_owners` showed zero while block acknowledgements and volume versions continued to advance. |
| After the writer went idle | Two verified preferred owners. The manual scrub reached index 12,441 on both with zero unresolved IDs. |
| Independent backup verification | The 8 MiB seed matched its SHA-256 in each export. Both counter pages passed their own SHA-256 checks. The counter advanced from 6,129 to 12,410, matching 6,281 writes plus one mount in the volume version history. |

This checks recovery with a surviving leader and writer on one host. A separate-host test with real link contention and independent failure domains remains [planned](direction.md#planned-physical-fleet-benchmark).

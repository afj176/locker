# Phase 6.7 · Storage placement and checkpoint latency

[Locality](../examples/locality/locker.toml) runs a single writer on a replicated Linux volume. It creates a 4 MiB file with 1,024 small writes and checks its SHA-256 on every start. Set the three peer addresses, save the example as `locker.toml` and follow the [enrollment guide](native-fleet.md). No Docker engine is required.

## Tell Locker where the data belongs

```toml
[cluster.storage_policy]
replicas = 2
checkpoint_entries = 512
prefer_local = true
min_free_mib = 256

[cluster.storage_nodes.atlas]
domain = "east"
priority = 50

[cluster.storage_nodes.birch]
domain = "east"
priority = 100

[cluster.storage_nodes.cedar]
domain = "west"
priority = 20
```

- **Preferred replicas.** Higher priority comes first, then node name. Locker takes one voter from each domain before reusing a domain. A missing domain uses the node name. This example prefers Birch and Cedar. These preferences apply to the entire fleet's protected set. If there are too few domains, Locker can put multiple copies in one. Choose domain names that match actual failure boundaries.
- **Writer placement.** The scheduler prefers an eligible storage owner. It keeps an existing feasible owner, then favors owners that reported the complete protected set. CPU, memory, slots and labels still constrain the choice. The writer can run elsewhere if needed. Set `prefer_local = false` to turn off this preference. The writer and Raft leader can be different voters.
- **Disk headroom.** With an explicit replica count, set a free-space floor in MiB. Linux voters sample available space on the block store filesystem about once per second. A positive floor excludes voters with missing, stale or insufficient readings from new data placement. With too few qualifying voters, admission or new writes fail. The default is zero, which disables the check. This is sampled admission control. Leave extra room for in-flight batches, checkpoints, snapshots and compaction.
- **Recovery.** A spare can receive writes and repair missing blocks. Collection removes surplus copies only after the preferred owners are healthy and verified through the latest storage change. Temporary extra copies during rollouts and outages are expected.

Run `locker plan` for the static order. `locker preview --json` includes `preferred_owners`, the policy and proposed writer moves using live reports. `locker ps` shows free disk space, configured owners, the writer, checkpoint index, pending work and the number of local background checkpoints since startup.

## What leaves the foreground write path

At a committed cut, the voter captures its last checkpoint, immutable Raft entries, voting roster and hard state. One blocking worker replays the cut privately, serializes it, syncs the content-addressed snapshot and stages the replacement journal. New proposals can continue on the original journal during this work. Neither the worker nor its replay holds the live state lock.

The Raft loop rejects stale results after a snapshot or membership change. It verifies the cut term, syncs any intervening suffix and latest hard state, then atomically publishes the replacement journal. It restores later committed **and uncommitted** entries to memory. The old durable journal remains authoritative until the rename. Final publication can still delay individual operations. Installing a snapshot received from a peer is synchronous.

The default trigger is 512 committed entries. `checkpoint_entries` accepts 64–2,048. The 1 MiB entry-data trigger and membership refresh can start a checkpoint sooner. If a worker falls behind by 4,096 retained entries, new volume mutations receive a retry until it catches up. Write acknowledgements still require durable data copies and Raft commit.

## Phase 6.6 comparison on two physical drives

The median and p99 stayed close across releases. At p99.9, latency dropped 23%. Writes exceeding 3 ms fell from 74 to 35. One 6.7 write was slower than any 6.6 write, and neither maximum occurred in the measured checkpoint windows.

| Random 4 KiB overwrites, 4 KiB blocks | Phase 6.6 | Phase 6.7 |
|---|---:|---:|
| Median | 1.28 ms | 1.29 ms |
| p95 | 1.55 ms | 1.57 ms |
| p99 | 1.86 ms | 1.86 ms |
| p99.9 | 5.43 ms | 4.20 ms |
| Maximum | 15.63 ms | 17.38 ms |
| p95 around checkpoints | 5.45 ms | 3.32 ms |
| Peak around checkpoints | 6.44 ms | 3.82 ms |

The release-mode Block Bench workload ran three times per version. Each run filled a 1 MiB file then issued 4,096 consecutive, individually acknowledged overwrites at offset 20 KiB. The table pools all 12,288 samples per version and uses nearest-rank percentiles. Each trial elected a different leader in each set. All three voters received data with majority acknowledgement. The per-trial p99.9 values were 4.97, 5.64 and 4.95 ms on 6.6, and 3.55, 3.62 and 4.50 ms on 6.7.

The checkpoint window covers the write at each 512-entry threshold and the next three writes, including 96 samples per version. It measures latency near the trigger. Actual background completion varies. Expanding the window to eight writes gives p95 values of 4.70 ms and 3.04 ms. No outliers were discarded.

Storage Lab required both Atlas and Birch to acknowledge changes on separate drives. With 64 KiB blocks, one 4,096-overwrite run per version measured p95 of 1.85 ms on 6.6 and 1.75 ms on 6.7. The p99.9 fell from 4.81 to 4.00 ms. A separate 1 GiB random fill using 1 MiB requests measured 115.4 MiB/s on 6.6 and 132.0 MiB/s on 6.7. Those were single throughput trials with different leaders. Both exceeded 100 MiB/s.

This was one Windows machine with two WD PC SN8000S NVMe drives. Atlas and Cedar used D on disk 1. Birch used C on disk 0. The harness measured the native storage protocol, TLS over loopback, disk syncs and Raft. It simulated worker readiness. The timer excludes data generation, checksum validation, FUSE, container startup and HTTP. Each run reopened the persisted journal and packs and verified the ordered file contents by SHA-256. Device caches, host scheduling and elections can influence these numbers. The Linux workload below is a separate functional check.

## Linux validation

Three unprivileged native voters ran inside a temporary WSL2 distro. Each voter completed checkpoints at indices 512 and 1,024. After rollout and collection, the two copies were on Birch and Cedar. Raising Atlas’s priority from 50 to 150 in `locker.toml` changed the desired owners to Atlas and Cedar. The live preview moved the writer to Cedar, which already had the data. The application verified the ledger, Atlas caught up and collection removed Birch’s extra copy. After stopping and restarting all nodes, the writer on Atlas checked the same ledger again. The lab used a ten-second collection interval. Its domain names were simulated.

## Reproduce the local measurements

Use a source checkout on one disk and a system temporary directory on another. Run in PowerShell. Each invocation creates a disposable three-voter group. The harness expects `atlas`, `birch`, `cedar` and a volume named `scratch`. It never connects to a deployed project. Remove `-Summary` to keep the individual latencies and Raft indices.

```powershell
1..3 | ForEach-Object {
    ./scripts/measure-storage.ps1 -File ./examples/block-bench/locker.toml -Patches 4096 -Summary
}
./scripts/measure-storage.ps1 -File ./examples/storage-lab/locker.toml -Patches 4096 -Summary
./scripts/measure-storage.ps1 -MiB 1024 -Summary
```

The [raw trials](storage-latency.json) include each timing, initial applied index, checksum, leader, writer and verified voter list. Each subsequent applied index increases by one, which the export verified. The Phase 6.6 reference used the original production code with the same test-only recording of applied indices outside the timed call. Its original PowerShell wrapper lacks `-Summary`. The timing comparison uses the same stock TOML settings in both releases.

Independent-machine performance and failure testing are deferred. The [measurement plan](direction.md#planned-physical-fleet-benchmark) lists the equipment, topology and controls for that work.

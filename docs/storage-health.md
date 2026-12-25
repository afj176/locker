# Phase 6.8 · Storage health and repair

Locker checks the blocks on each storage owner while the application is idle or running. If a copy fails a checksum, the owner asks its peers for the original bytes. A voter running low on space can give up its copy once the remaining owners have verified theirs. The native fleet runs these tasks without Docker or a separate monitoring service.

## Try Infirmary

Use matching preview builds on the operator and all Linux voters. Follow [fleet setup and recovery](storage-engine.md) with [Infirmary](../examples/infirmary/locker.toml) as the project file. Replace its peer addresses before enrollment. The example writes a 4 MiB file to `ledger`, stores a SHA-256 digest and checks the file before reporting ready on each start. The health check tests the readiness marker. Background storage checks continue even while the writer sleeps.

From the project directory with `LOCKER_FLEET_IDENTITY` set, run

```sh
locker preview --json
locker up
locker volume status
locker volume status --json
locker volume scrub
locker volume status --json
```

`scrub` asks the leader to propose a fresh pass on all current storage owners. Check that `scrub_request` advanced, then wait for every target's `metrics.scrubbed_through` to reach that index with `complete` true. A busy leader can ask you to retry. A successful proposal alone does not certify the data. The status commands require a reachable leader with a live majority.

[Writes during recovery](storage-recovery.md) explains how to pace repairs, interpret rebuild counters and measure foreground latency in Phase 6.9.

## Read the report

| Field | What it tells you |
|---|---|
| `health` | `healthy` means the required copies are current with no reported alerts. `attention` means there is a condition to inspect, such as a voter under pressure. `degraded` means there are fewer verified target owners than required for the retained volumes. |
| `verified_owners`, `required_copies`, `target_owners` | Compare current coverage with the configured count. With the default all-voter policy, the minimum is a majority. |
| `nodes.<name>` | An offline node has no fresh sample. Online nodes report role, status, effective free MiB, pressure, completeness and the storage index they have verified. |
| `metrics.stored_bytes`, `blocks`, `packs` | On-disk block file lengths, indexed records and pack count. Bytes include pack headers, obsolete records pending collection and any legacy loose blocks. Filesystem allocation, journal space and operator exports are separate. |
| `metrics.filesystem_free_mib`, `capacity_mib`, `pressure_events` | Compare physical filesystem headroom with the optional budget and count entries into pressure. |
| `metrics.scanning`, `scan_done`, `scan_total`, `last_scrub_unix` | Progress through unique block IDs and the last full pass time in Unix seconds. Inspect `last_error` and `unresolved` for the outcome. |
| `metrics.checked`, `faults`, `repairs`, `copied_blocks` | Checks include repeated work. Faults count known damaged records. Repairs count damaged records recovered and read back. Copies also include routine catch-up, such as a new owner filling an empty store. |
| `metrics.sweeps`, `sweep_errors`, `sweep_failed`, `reclaimed_bytes` | Number of completed collections, cumulative errors, latest failure flag and reclaimed file bytes. |
| `volumes.<name>` | Writer, version, logical bytes, page size and number of retained snapshots. Storage coverage is fleet-wide because volumes share a block store. |

Counters restart with each voter. Reports are sampled over authenticated peer links and can lag a write or repair. `locker ps` includes pressure, repair and integrity notices. To collect a history, poll `locker volume status --json` from an authorized operator and retain the results outside the fleet.

## Configure the checks

Merge these keys into the existing tables in `locker.toml`. Run `locker up` to apply a policy change.

```toml
[cluster.storage_policy]
replicas = 2
min_free_mib = 256
resume_free_mib = 384
pressure_gc_seconds = 10
scrub_seconds = 60
scrub_batch = 32
gc_seconds = 300

[cluster.storage_nodes.birch]
domain = "east"
priority = 100
capacity_mib = 1024
```

- **Integrity checks** run at startup and then after `scrub_seconds` from the previous full pass, default 300, range 2–86,400. Each pass rereads the unique blocks referenced by live files and retained snapshots, including previously verified blocks. `scrub_batch` defaults to 32 IDs, range 1–128. Full checks yield between batches. New writes and missing blocks also trigger incremental catch-up. Large scans and busy or unavailable peers can extend the interval.
- **Disk pressure** starts below `min_free_mib`. Zero disables this policy. A positive floor requires an explicit replica count. Linux samples the filesystem containing the node's block directory. Optional `capacity_mib` is a positive soft budget per node and needs a positive floor. Effective free space is the lower of filesystem free space and budget remaining after rounding stored bytes up to MiB. Leave room for in-flight writes, checkpoints and temporary copies during compaction. This sampled limit cannot enforce a filesystem quota.
- **Recovery** uses `resume_free_mib` above the floor. The default adds 10% of the floor or at least 1 MiB. While under pressure the voter also reserves the difference between peak and current usage so that releasing a copy cannot immediately pull it back. This local history resets on restart. A node with unknown headroom is ineligible when a floor is configured.
- **Collection** uses the shorter of `gc_seconds` and `pressure_gc_seconds` while any voter is under pressure. The latter defaults to 10 seconds, range 2–3,600. The leader waits for an active, stable project and a free commit boundary. Scans and membership changes can delay collection.

## When a disk needs attention

1. Compare `free_mib` and `filesystem_free_mib`. New block writes skip a pressured voter. The scheduler can move the writer when another node satisfies its placement constraints. A peer can still read a good block from the old copy during evacuation.
2. Watch the replacement owners catch up. Before releasing the old copy, Locker requires the configured count of eligible owners, current verification and a fresh pass for the pressure change. A committed Raft sweep protects live files, retained snapshots and in-flight writes. When space is insufficient for the required copies, Locker keeps protected data and refuses writes that cannot meet the policy.
3. Free unrelated space, raise the budget if the physical disk permits it, or add capacity. Avoid editing packs by hand. Run `locker volume status` again after the next checks. When disk headroom returns, preferred placement can resume.

For a disposable trial with Infirmary, start with `min_free_mib = 4`, `resume_free_mib = 6`, `pressure_gc_seconds = 2`, `gc_seconds = 10` and `scrub_seconds = 5`. Once the writer is ready, reduce Birch's `capacity_mib` from 1024 to 6 and run `locker up`. Expect two other verified owners and an empty block store on Birch after evacuation. Restore 1024 and run `locker up` again. These small thresholds are for the sample workload only.

## Repair limits

A read checks framing and the digest of the decoded block. A failed read invalidates earlier verification. The repair worker checks received bytes against the requested ID, persists a valid replacement and reads it back before counting a repair. Later collection can reclaim the damaged record. If no good source is available, the worker reports the failure and retries. A missing pack can be repopulated from peers. Invalid record boundaries, a replaced file or a damaged journal can require offline recovery.

Infirmary keeps two manual snapshot versions. Run `locker volume snapshot ledger` to save one. Use `locker volume backup ledger` to export the current version, then copy the complete `.locker-backups` directory to [independent storage](storage-engine.md). An in-fleet snapshot can share the exact block that failed. If every copy is lost, recover from a verified export. A checksum also cannot detect an application that wrote the wrong data successfully.

## Phase 6.8 verification

The [recorded status reports](storage-health-run.json) come from three Linux voters on one WSL2 host with separate accounts and block stores. They used loopback TLS and Locker's native runtime with FUSE. The pressure test changed a soft budget. Independent machines and physical disk exhaustion remain untested.

| Test | Observed outcome |
|---|---|
| Change one payload byte on Birch while the writer sleeps | The periodic pass reported one fault, one repair and zero unresolved blocks. Two owners were verified without a manual scrub. |
| Lower Birch's budget to 6 MiB | Atlas took over the writer and passed its startup checksum. Atlas and Cedar held verified copies. Birch reported zero stored bytes and one pressure event. |
| Restore the budget and request a scrub | Birch and Cedar both reached the requested index. The writer returned to Birch. |
| Restart all voters from their existing directories | The writer passed its checksum. Both replicas and the snapshot survived. A new export reused all 1,025 blocks. |

The Rust tests also damage live and snapshot-only data, remove a pack, reject release with stale replacement reports and check that a block with no good source stays degraded until valid bytes become available. Run `cargo test --locked -p locker --bin locker cluster::fleet::tests` from the source checkout.

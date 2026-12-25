# Phase 6.4 · Block storage and recovery

> Historical design and RAM-backed benchmark. See [replicated storage](storage-engine.md) for current limits, automatic collection, scheduled backups and physical NVMe measurements.

Locker stores volume data in 4 KiB blocks on the Linux voters. Raft orders file metadata, block references, writer assignments and snapshot versions. New file **contents** stay out of the Raft journal and its checkpoints. A volume is still single-writer. Losing a machine can cause a pause while a replacement mounts the data.

This is an unsigned source preview. Use the same build on every peer and operator. The signed v0.2.2 release predates native fleets.

## Start a counter

Use [Keepsake](../examples/keepsake/locker.toml) as `keepsake/locker.toml`. The [Redis example](../examples/keepsake-redis/locker.toml) uses an append-only log on `records`. These are unauthenticated demos for private labs. Set the three addresses in `cluster.peers` to your own Linux hosts. Each needs a separate persistent state directory, user namespaces, TUN and a readable and writable `/dev/fuse`. Use the [native fleet instructions](native-fleet.md) for host setup. No Docker daemon or shared filesystem is required.

The volume and its protection policy live in the project file. Capacity is in KiB. For example, this fragment reserves 64 MiB.

```toml
[cluster.storage]
ledger = 65536

[cluster.protection.ledger]
keep = 3
backup_dir = ".locker-backups"

[counter]
image = "busybox:1.37"
volumes = ["ledger:/data"]
```

Use the complete example for its command, health check and ports. From the project directory on the operator run these commands once for a new fleet.

```sh
locker plan
locker fleet init --out credentials
```

Privately transfer each machine's ticket to that machine alone. Run these commands on Atlas and use the corresponding ticket on each other node. After a reboot run only `serve` with the same state directory.

```sh
locker node join --ticket atlas.locker-ticket --state "$HOME/.locker/keepsake"
locker node serve --state "$HOME/.locker/keepsake"
```

Set `LOCKER_FLEET_IDENTITY` in each operator terminal. In PowerShell use `$env:LOCKER_FLEET_IDENTITY = (Resolve-Path ./credentials/operator.locker-id).Path`. On Linux use `export LOCKER_FLEET_IDENTITY="$PWD/credentials/operator.locker-id"`.

```sh
locker preview --json
locker up
locker ps
locker fleet forward
```

Leave the forwarder running. In another terminal in the same directory, increment the counter, create a snapshot, then list the saved versions. On Windows use `curl.exe`.

```sh
curl -fsS -d x http://127.0.0.1:8097/cgi-bin/count
locker volume snapshot ledger
locker volume list ledger
locker volume backup ledger
```

## Choose a recovery point

- **Snapshots** pin metadata and existing blocks inside the fleet. Each saved version is immutable. Repeating a snapshot of the same version reuses it. `keep` retains the newest 1–16 distinct versions, default 3. Rotation happens on snapshot and restore. These are operator-triggered actions. There is no timer. A snapshot captures a committed filesystem version. Pause application writes and flush the database first if it needs consistency across multiple operations.
- **Backups** are independent copies on the operator. `backup_dir` is relative to the directory containing `locker.toml`. The backup command checks existing blocks, fetches missing or damaged ones, then publishes a checksummed JSON manifest. Use `locker volume backup ledger --snapshot VERSION` to export a saved snapshot. Without the flag it exports the current committed version. Record the printed ID separately. Preserve the **whole** `.locker-backups/ledger` directory including `blocks/`. Manifests share blocks. Copy the directory to a protected, independent disk. Keep backup data out of build contexts, source control and published bundles. These files are plaintext and the hashes detect corruption. The IDs do not authenticate the sender.
- **Restore** requires the project to be down. Stop the project, then choose one restore command. Replace the placeholders with a listed version or backup ID. A successful restore retains a pre-restore version when a current volume exists, subject to `keep`. Restoring a snapshot can rotate the oldest snapshot out. The new writer receives a fresh generation.

```sh
locker down
locker volume restore ledger --snapshot VERSION
# Or use the exported set
# locker volume restore ledger --backup BACKUP_ID
locker up
curl -fsS http://127.0.0.1:8097/cgi-bin/count
```

For disaster recovery, enroll a **fresh** fleet using the same volume name and enough capacity. Place the saved directory under the new operator's configured backup path. With the new identity set, restore by backup ID **before** the first `locker up`. Recover the project file, application secrets and image separately. A volume backup includes none of the fleet credentials, deployment history or images.

## Write path and limits

1. Linux FUSE uses a private socket to the owning node. Locker checks the assignment, version and quota. The leader merges unaligned writes into just the affected pages, computes SHA-256 identifiers and skips unchanged pages. Holes and newly exposed truncated regions read as zeros.
2. A dedicated authenticated data connection transfers changed pages to voters. Each recipient verifies and persists immutable files. The leader waits for a storage majority, rechecks membership and ownership, then proposes only the metadata change to Raft. Linux receives success after commit. This is still a synchronous Raft operation per mutation. A disconnected writer cannot acknowledge changes. Lost replies can leave a write's outcome unknown.
3. A new mount loads a manifest. Reads fetch verified pages as needed. A private 2 MiB cache holds complete pages per mount and reads ahead up to 32 KiB for small reads. It is discarded across mounts. Isolated readers may see old data until the lease expires. Missing blocks can be fetched from peers. Background repair includes retained snapshots. Learner promotion and node removal check block catch-up. `locker ps` reports leader-local byte counters since startup. Sent bytes count acknowledged replication payloads, excluding framing, retries without acknowledgement, repair reads and operator traffic.
4. Locker checkpoints the metadata log at a stable boundary after 32 entries or 1 MiB. The logical reservation limit is **128 MiB total** across 16 named volumes, up from 4 MiB. Retained contents count against capacity. Each volume permits 256 entries plus the root, a single writable mount and one replica. One service can mount one fleet volume. The 6 MiB snapshot metadata budget is shared. A very large manifest can reduce effective retention. The filesystem supports ordinary files and directories with a limited set of operations. It is intended for small workloads.
5. **Plan for extra disk space.** Deleting files or expiring snapshots releases logical references. This preview does not reclaim unreferenced block files or age out exported backups. Repeated overwrites can exceed the logical quota on disk. Monitor space on every voter and the operator. Never delete individual block files by hand.
6. For upgrades, stop the Phase 6.3 project and let all peers catch up. Stop the nodes and save complete state directories before changing binaries. Phase 6.4 can convert committed inline data into block files during replay and refuses unresolved legacy storage commands. Keep `blocks/` with the journal, referenced checkpoint and identity. Never run two copies of one voter. Mixed versions and downgrades of converted directories are unsupported.

## Performance and recovery checks

To reproduce, copy the [benchmark example](../examples/block-bench/locker.toml) into a separate directory as `locker.toml`. Use a disposable private fleet and replace the sample addresses. Enroll it and run `locker up` and `locker fleet forward` as above. With the forwarder on localhost port 8097 run the [script](../scripts/measure-blocks.ps1) from a PowerShell terminal. It overwrites `/data/blob`. Use a new fleet for clean byte counters. The counter demo uses the same port, so run one demo at a time.

```powershell
./scripts/measure-blocks.ps1 -OverwriteScratch
locker ps
```

The script uses Windows curl through the TCP forwarder. Each POST includes the BusyBox CGI process, random data generation, write, `wc -c` and HTTP reply. A separate GET checks file size and SHA-256 before and after the overwrite series. Each run starts with a 1 MiB fill followed by twenty 4 KiB overwrites at offset 20,480. Median averages the two middle values. p95 is the 19th sorted observation. The fill is a single observation. See the [raw measurements](block-measurements.json).

One Windows host ran three independent ARM64 Alpine guests under QEMU in WSL2. Each had two virtual CPUs, 768 MiB RAM, a separate Linux kernel and RAM-backed storage. All ran the same BusyBox workload under Locker. Phase 6.3 used the maximum 4 MiB reservation and omitted the protection table. Phase 6.4 used 128 MiB. The final script adds an endpoint probe outside the timed region. The writer was Atlas. These are end-to-end lab measurements with emulated CPUs and networking. They cannot establish physical disk durability, sustained throughput or production latency.

| Build | Leader | 1 MiB fill | 4 KiB median | 4 KiB p95 |
| --- | --- | ---: | ---: | ---: |
| 6.3 | Atlas | 1,168.03 ms | 216.73 ms | 244.27 ms |
| 6.4 | Atlas | 909.12 ms | 201.18 ms | 217.23 ms |
| 6.3 | Cedar | 1,141.65 ms | 225.43 ms | 246.86 ms |
| 6.4 before read caching | Cedar | 1,177.90 ms | 515.03 ms | 534.04 ms |
| 6.4 | Cedar | 861.62 ms | 204.24 ms | 225.13 ms |

The two final runs reduced fill time by 22–25% and median overwrite time by 7–9% versus the corresponding Phase 6.3 runs. The initial 6.4 data path made the CGI's repeated reads costly. A per-mount cache and read-ahead reduced the observed latency. The sample is too small to predict performance for other applications.

In each 6.4 run the leader stored **1,130,496 bytes** and sent **2,260,992 bytes** to its two peers. That equals a 1 MiB fill plus twenty changed pages per peer. Both phases reached commit 41. Phase 6.3 checkpointed at 17 with 24 tail entries. Phase 6.4 checkpointed at 32 with nine remaining entries. The byte counters measure file payload. They exclude the Raft traffic and disk space for older versions.

### Recovery checks

- Exporting a random 1 MiB file copied 256 blocks. One additional overwrite made the next export copy one block and reuse 255. A live restore was refused. After shutdown, restoring snapshot version 38 recovered the original digest. Tests also cover missing pages, corrupt blocks, altered manifests, truncate and regrow, cross-page writes, compaction, a new learner and process restart.
- A separate fresh fleet enrolled with new identities and no original journals or node block files. Restoring a 6 MiB operator backup before first deployment took 7.37 s, excluding application startup. The result matched the original SHA-256. This run used the first block reader. The final cache-enabled build also restored the same backup after an independent workload.
- With the final build, Atlas held both the writer and leadership. Terminating that guest triggered an election. Cedar became leader and Birch served the same 6 MiB checksum after 13.39 s including polling and hashing. All machines ran on one physical host.
- A separate final run filled 6 MiB with fresh random bytes in 5.00 s. The first export took 2.10 s for 1,536 blocks. A repeat export took 185 ms, reused all blocks and produced the same ID. Restarting the project forced a fresh mount and the digest still matched.

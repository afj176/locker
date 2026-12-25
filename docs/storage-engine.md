# Phase 6.13 · Replicated storage

Use [Storage Lab](../examples/storage-lab/locker.toml) for a disposable two-copy test or [Keepsake](../examples/keepsake/locker.toml) for a persistent counter. The native Linux nodes own the storage. No Docker engine or external storage service is required.

This unsigned preview works with matching Phase 6.13 nodes and operator. The signed v0.2.2 downloads predate native fleets. For an existing fleet, stop the project, shut down all nodes and save the complete state directory from each machine before upgrading. Locker reads Phase 6.6 and 6.5 journals, loose raw and DEFLATE blocks and backup manifests. New packs, LZ4 blocks, journal records, heartbeat reports and retry frames require the new binaries. Restart all voters, workers and operators with the matching build. Roll back by restoring the saved state directories with the old binaries. Avoid mixed versions and in-place downgrades.

[Storage health and repair](storage-health.md) covers the status command, background integrity checks, disk budgets and how Locker replaces a damaged replica. Use the same build on all voters so each one understands the new journal commands.

[Writes during recovery](storage-recovery.md) covers the repair bandwidth budget, adaptive checks and how a spare can help acknowledge a slow write.

[Storage under load](storage-resilience.md) explains the live verification index, recovery priorities, five-voter failure tests and comparison with Phase 6.9.

[Writer failover](storage-failover.md) covers peer expiry, bounded retries, multiple silent replicas and automatic recovery from a split between voters.

[Warm standby writers](storage-standby.md) explains the faster opt-in settings, how to check standby readiness and what happened when two successive writers failed.

[Adaptive failover and chaos testing](storage-chaos.md) covers the optional heartbeat window, disk and link forecasts, and a repeatable native Linux stress test.

## Configure a fleet

Use three or more Linux machines with separate persistent state directories and trusted peer connectivity. Enable user namespaces and grant the unprivileged node accounts access to `/dev/net/tun` and `/dev/fuse`. Follow the [native fleet guide](native-fleet.md) for host setup. Copy the complete example to a fresh project directory as `locker.toml` and replace the reserved addresses in `cluster.peers`. The storage settings below are from Storage Lab.

```toml
[cluster.storage]
scratch = 2097152

[cluster.storage_policy]
replicas = 2
compression = true
batch_kib = 1024
gc_seconds = 300

[cluster.protection.scratch]
keep = 3
backup_dir = ".locker-backups"
every_seconds = 1800

[bench]
image = "busybox:1.37"
volumes = ["scratch:/data"]
```

The full example includes the workload command, node slots, health check and HTTP port. The demo overwrites its test file on request. Use an isolated private network.

- **Capacity** is expressed in KiB. The whole fleet reserves up to 2 GiB across at most 16 named volumes and 65,536 reserved blocks. A new volume at or below 128 MiB uses 4 KiB blocks. Larger new volumes use 64 KiB blocks. Existing volumes and restored backups keep their original geometry. A large increase to an old 4 KiB volume may need application-level migration to a fresh volume. Use one writable volume per service, one writer per volume, at most 256 entries plus the root. A changed byte can require replicating its full block.
- **Replication** applies across the fleet. Omit `replicas` for the previous default of all voters with a majority required for acknowledgement. An explicit count from 2 through the voter count requires that many successful copies of every changed block before the metadata commit. A majority of Raft voters is always required for metadata. With three voters and three required copies, losing one blocks new file writes. With two copies the fleet can use the remaining two voters. Without storage node settings, voter name order determines preferred replicas. [Storage placement](storage-locality.md) shows how to declare priority, failure domains and a disk headroom check.
- **Compression** defaults to true. Locker samples data and uses LZ4 for eligible blocks only when the encoded result saves space. The protocol and node stores can use compressed blocks. Hashes always identify the original bytes. Disabling compression changes future writes. Existing blocks keep their encoding. Backup exports follow the operator's TOML setting. Storage counters report original and encoded payload lengths. Pack headers, filesystem allocation, metadata and Raft writes add overhead.
- **Batch size** defaults to 1,024 KiB. Choose `batch_kib` of 128, 256, 512 or 1024 for a fleet. The Linux mount requests that maximum from FUSE. The kernel and application can issue smaller requests. A change remounts the writer on the next rollout. A 1 MiB aligned write on a large volume can commit sixteen 64 KiB blocks together. A small write proceeds immediately without waiting to fill a batch. Separate application calls can still incur separate commits.
- **Collection** defaults to every 300 seconds. The accepted interval is 2–86,400 seconds. The active fleet needs a stable leader and an idle commit boundary. Collection pauses while stopped or reconfiguring. Live files and retained snapshots keep their block references. A committed generation change prevents an old upload from being published after collection. A concurrent upload protects reused blocks during the scan. Non-owners remove surplus copies only when the preferred owners report complete data through the latest storage change. Repair can temporarily create extra copies after outages or changes to the replica count. Allow disk headroom for this, historical blocks, queued writes, file allocation and checkpoints.
- **Backups** run on the operator. Set `every_seconds` on a protected volume to opt in, from 2 seconds to one year. Start `locker volume watch`, or keep `locker fleet forward` running to include the scheduler with the forwarder. The operator must stay online with project credentials and a writable backup directory. `watch --once` performs a single check for due jobs. A successful export records the completion time locally. Restarting checks overdue work. Concurrent schedulers sharing the same directory use a file lock. Errors go to stderr and the watcher retries. Restart the operator process after changing the schedule.
- **Retention** uses `keep` for manual in-fleet snapshots and pre-restore points, default 3, range 1–16, subject to a shared 6 MiB snapshot metadata limit. The schedule exports a committed version directly. A changed version creates a new manifest. Identical exports reuse the same ID. Node garbage collection never deletes operator backups. There is no automatic expiration of exported backups. Keep the full directory, including shared blocks. Copy it to separate protected storage and keep it out of build inputs. Backups are checksummed and unencrypted. Pause or flush the application when consistency across multiple writes matters.

## How a write commits

1. The mount sends the offset and bytes in a bounded binary frame. The leader checks the writer assignment and file version. It reads existing blocks only where a partial overwrite needs the old bytes.
2. The leader identifies changed blocks by the SHA-256 of their original bytes, compresses eligible blocks once and distributes the encoded batch. Each recipient calculates its own hashes. Each owner appends new records to a local segment of up to 16 MiB, syncs the batch and publishes the new offsets. The block index is rebuilt from the segment headers at restart. A read checks the data against its digest.
3. After enough replicas confirm durability, the leader proposes the file changes to Raft. Only metadata enters the journal. Raft can send eligible leader appends while the leader syncs its own journal. Replies that require persistence still wait for it. The writer sees success only after commit and application.
4. Each journal change records the hard state and any replaced suffix. A background worker prepares checkpoints after 512 committed entries by default or 1 MiB of entry data. Set `checkpoint_entries` to 64–2,048 to tune the entry trigger. Publication preserves later journal entries. Membership changes refresh existing checkpoints. Recovery discards a partial final record and reports invalid checksums on complete journal deltas or pack headers.
5. The collector skips fully live packs, removes obsolete packs and atomically replaces partially live ones. Allow space for the new copy during compaction. Backups retain the portable loose-block layout so an export is independent of the node's pack offsets.

## Run and recover

Run these commands on the operator from the new project directory.

```sh
locker plan
locker fleet init --out credentials
```

Privately transfer each ticket to its own machine. On Atlas run the following. Use the appropriate ticket on each other node. After reboot, run only `serve` with the same directory.

```sh
locker node join --ticket atlas.locker-ticket --state "$HOME/.locker/storage-lab"
locker node serve --state "$HOME/.locker/storage-lab"
```

Set `LOCKER_FLEET_IDENTITY` in each operator terminal. In PowerShell use `$env:LOCKER_FLEET_IDENTITY = (Resolve-Path ./credentials/operator.locker-id).Path`. In a POSIX shell use `export LOCKER_FLEET_IDENTITY="$PWD/credentials/operator.locker-id"`.

```sh
locker preview --json
locker up
locker ps
locker volume status
locker fleet forward
```

Use another operator terminal for the following. On Windows call `curl.exe`. The test writes random data to a disposable file.

```sh
curl -fsS -d x 'http://127.0.0.1:8097/cgi-bin/io?fill'
locker volume snapshot scratch
locker volume list scratch
locker volume backup scratch
locker ps
```

For a headless operator without a forwarder, run `locker volume watch` as a foreground process under your service manager. Store the backup ID separately. To restore, stop the entire project and choose **one** of the two recovery sources.

```sh
locker down
locker volume restore scratch --backup BACKUP_ID
# Or use locker volume restore scratch --snapshot VERSION
locker up
```

For independent recovery, enroll a fresh fleet with the same volume name and sufficient capacity. Place the entire backup set in the configured relative path on the new operator, restore before first deployment and then run `locker up`. Back up TOML, application secrets and images separately. A snapshot lives on the same fleet as its source.

## Phase 6.6 upgrade and recovery checks

The Linux test ran three unprivileged voters in an isolated WSL2 distro. Phase 6.5 wrote random and zero-filled data, saved checksums, snapshotted the volume and exported a backup. With the project stopped, all three voters restarted on Phase 6.6 using their original data directories.

The new container checked the original files and wrote another 16 MiB of random data plus 2 MiB of zeros through FUSE. The next export reused 11 blocks and added 258. Changing `batch_kib` from 1024 to 128 produced a writer restart in `locker preview --json`. Restoring the old and new exports returned the volume to 655,521 and 19,529,972 bytes respectively. After another full restart the application verified its data, and the operator exported the restored volume with 269 reused blocks and no new ones.

These checks cover the real Linux runtime on one host. The physical-drive timings below measure the storage protocol separately. Independent machine failures, power loss and multi-host network performance still need testing.

## Physical storage measurements

[Phase 6.7](storage-locality.md) adds a comparison of tail latency during checkpoints and a live placement and restart test.

[Phase 6.6 write performance](storage-performance.md) compares this build with a fresh Phase 6.5 baseline on two physical NVMe drives. It includes matched 128 KiB requests, 1 MiB batches, 4 KiB overwrite latency and a 64 KiB block comparison. The [Phase 6.5 report](storage-65.md) preserves the earlier runs.

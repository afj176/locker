# Phase 6.3 · Keepsake

> Historical storage design and measurements. For the current preview use [Phase 6.6 replicated storage](storage-engine.md). The examples now include a protection table. Omit that table with the older binaries.

[Keepsake](../examples/keepsake/locker.toml) is a small HTTP counter. It writes a temporary file under `/data` and renames it into place before replying. The [Redis example](../examples/keepsake-redis/locker.toml) uses the same storage with Redis's own append-only files.

Each volume has a **single writer**. All voters keep the application data. A replacement process mounts the committed contents on another machine. Expect a pause while Locker detects a failure, acquires write authority, pulls the image if needed, starts the app and checks readiness.

## Prepare a fleet

Use matching Phase 6.3 preview binaries. The signed v0.2.2 release predates fleets. The local kit is unsigned. Back up older state before upgrading. Phase 6.3 reads the Phase 6.1 and 6.2 log format and upgrades it on a persistent write. Keep older binaries away from upgraded state. Mixed versions are unsupported.

Follow the [native fleet walkthrough](native-fleet.md) using the Keepsake file and project name `keepsake` throughout. Use three Linux nodes with independent persistent disks, stable addresses and mutual TCP connectivity. Each eligible writer needs user namespaces, the kernel FUSE driver and read/write access to `/dev/fuse` as the unprivileged Locker user. The runtime mounts into a private namespace. It does not need a Docker daemon, a shared host directory or a separate storage server.

On every machine eligible to host the app, check device access before deployment.

```sh
test -c /dev/fuse && test -r /dev/fuse && test -w /dev/fuse
```

## Configure storage

The service consumes a normal named volume. The storage table reserves capacity in KiB. The complete example also declares node slots, addresses, an HTTP command and a health check.

```toml
[cluster.storage]
ledger = 1024

[counter]
image = "busybox:1.37"
volumes = ["ledger:/data"]
ports = ["8097:8000"]
restart = "always"
```

Copy the complete example into `keepsake/locker.toml` and change the three peer addresses to your own. From that directory run the following once for a new fleet.

```sh
locker plan
locker fleet init --out credentials
```

Privately transfer just the corresponding ticket to each node. For example, run these commands on Atlas. Repeat with Birch and Cedar's own tickets. Keep the state directory on persistent storage. After a reboot run only `serve` against the same directory.

```sh
locker node join --ticket atlas.locker-ticket --state "$HOME/.locker/keepsake"
locker node serve --state "$HOME/.locker/keepsake"
```

Point the operator at `credentials/operator.locker-id`. In PowerShell use `$env:LOCKER_FLEET_IDENTITY = (Resolve-Path ./credentials/operator.locker-id).Path`. On Linux use `export LOCKER_FLEET_IDENTITY="$PWD/credentials/operator.locker-id"`. Set it in each operator shell.

```sh
locker preview --json
locker up
locker ps
locker fleet forward
```

Leave the forwarder open. In a second terminal use `curl.exe` on Windows or `curl` on Linux.

```sh
curl -fsS -d x http://127.0.0.1:8097/cgi-bin/count
curl -fsS http://127.0.0.1:8097/cgi-bin/count
```

POST increments the count and GET reads it. Both return the node and value. Check `locker ps` for the current volume owner, byte count and version, then the checkpoint index and number of remaining Raft entries. A volume version advances on each mount and committed file change. It is independent of the application counter.

## Move or recover the writer

- **Planned move.** In the same file, mark a different node with a placement label and request that label for `counter`. Run `locker preview` followed by `locker up`. Remove the constraint after the test to let other nodes recover the service.
- **Outage.** In a disposable fleet, stop the writer's node process while two eligible voters remain healthy. Poll `locker ps` until the replacement is ready. GET should return the last successful count from the new machine. Restart the old node against its original state.
- **Workload restart.** Use `locker down` and `locker up`. While stopped the ledger is listed as retained. Reusing the name restores the files. Removing a volume declaration keeps its data too. This preview has no automatic deletion or volume purge command.

```toml
[cluster.capacity.birch]
labels = ["store"]

[cluster.requests.counter]
labels = ["store"]
```

## Write and recovery behavior

1. The scheduler commits a writer assignment. When a replacement takes ownership, Locker withdraws the old writer. A stateful change can cause a short interruption. Other independent stateless services can still roll normally.
2. A mount loads a committed copy of the file tree and increments its version. Reads use that private mirror. Creates, writes, truncations, renames, metadata changes and removals pass through the Linux FUSE driver. Each mutation checks the authenticated node, assignment key, quota and version. The driver reports success only after the Raft leader commits and applies that operation.
3. An isolated writer cannot acknowledge new writes without a majority. Its cached reads may be stale until the lease expires. A lost response can leave the result of a request unknown. Use application-level idempotency for retried requests. A process restart reopens the latest committed files. Application rollbacks do not reverse stored data.
4. At a stable applied boundary, 32 log entries or 1 MiB of entry data triggers an automatic checkpoint. Subsequent membership changes refresh it so new learners can catch up. A checkpoint includes the durable file trees, writer versions, workload, rollout progress and voting roster. The journal retains the term, vote, commit index and subsequent entries.
5. Locker writes and syncs the checkpoint before atomically publishing a journal that references its digest. It then retires the prior checkpoint. Restart verifies the digest and replays only the committed suffix. A corrupt or missing referenced checkpoint stops recovery. Never substitute empty state for a missing checkpoint.

## Limits and operations

- Use this preview for small workloads. It supports one writable volume per singleton service, up to 16 distinct names and 4 MiB of aggregate data per fleet. Each volume allows 256 files and directories combined. Retained files count against capacity. Stop a service before shrinking its reservation and keep the new limit above existing usage. Quotas cover file bytes. Leave extra RAM and disk space for replication, metadata, checkpoints and the log.
- Replication shares the control-plane Raft group. A write incurs network and journal I/O. This is a bounded filesystem prototype. Large data sets, shared writers, arbitrary host binds, hard links, symlinks, memory-mapped databases and complete POSIX semantics are outside its scope. File names must be UTF-8. Multiple file operations do not constitute one transaction.
- The control log and checkpoints contain application files and environment values in plaintext on disk. Restrict access to each state directory and keep encrypted backups outside the fleet. Back up the whole stopped state directory including `node.locker-id`, `state.locker-raft` and the referenced `snapshot-*.locker-raft` together. Never clone the same voter into two running nodes. Replication cannot reverse accidental application writes or replace independent backups.
- A fresh replacement must enroll through [dynamic membership](membership.md). Loss of the majority prevents further commits. The SSH mode remains stateless. An ordinary local named volume has separate data from a fleet volume of the same name.

## Redis example

To try the second example instead, copy the Redis file into a separate directory with the name `locker.toml` before creating a fresh fleet and follow the same enrollment steps. The Redis example reserves all 4096 KiB. Use dedicated machines or different peer ports if a fleet already occupies those addresses.

Use the example only in a private lab. It has no application password and exposes TCP port 16379 on each node's loopback and on the forwarding operator. Redis uses append-only persistence with `appendfsync always`. Its append-only files, manifest and any temporary rewrite files share the same quota. Keep the dataset small and watch file growth.

```sh
redis-cli -h 127.0.0.1 -p 16379 SET delivery locker-63
redis-cli -h 127.0.0.1 -p 16379 INCR parcels
redis-cli -h 127.0.0.1 -p 16379 GET delivery
```

## Verification

The tests below used independent ARM64 Alpine guests under QEMU on a single Windows host. Locker ran the containers and the Windows operator forwarded the connections. Timing includes the lab network and replacement startup.

| Scenario | Observed result |
|---|---|
| Counter writes through two compactions | At commit 79 the latest checkpoint was 64 and the journal held 15 entries. |
| Power off the writer after acknowledging 26 | Birch recovered 26 in 9.7 seconds and accepted 27 and 28. |
| Replace the failed node and move the writer | A blank machine installed checkpoint 92 and served 28. |
| Stop and recreate the workload | The retained ledger reopened at 30. |
| Pause two of three voters | The isolated increment returned no success. On recovery the count was still 30 and a new increment returned 31. |
| Restart all three node processes with the workload active | After checkpoint 32 and eight further entries, the new leader recovered 12. The next write returned 13. |
| Power off both Redis and the leader on Atlas | Cedar became leader. Birch recovered the test key and all 30 increments in 10.1 seconds. The next increment returned 31. |

These are functional checks on one host. Physical disk failures, separate physical failure domains, sustained database load and production durability remain untested.

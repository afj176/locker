# Volume recovery in Desktop · Phase 7.8

[Locker Desktop 0.2.14](desktop-install.md) can protect named volumes on a Linux machine or an enrolled cluster. Use the bundled CLI and [update the Linux runtime](desktop-maintenance.md) on every machine, including all cluster voters.

**Fixed in 0.2.14** · When a spare takes a write, the preferred owner can finish receiving its copy in the background. Locker checks the contents before counting that copy. If the count stays low, inspect the owner and run **Check & repair**. [How verification handles delayed writes](storage-resilience.md#late-writes-during-a-scrub)

## Choose a volume

- **Cluster** — Open **Remotes → Open → Storage**. Select a volume name to see its committed version, size, configured capacity, snapshot retention and recent backups. Provision volumes and adjust capacity, replication and retention through [locker.toml](storage.md) and **Deploy project**.
- **Linux machine** — Open **Remotes → Open** and choose **Manage** under **Named volumes**. Check the project name if two projects use the same volume name. Bind mounts and writable container layers are outside this view.

Use [Remotes](desktop-remotes.md) to set up the connection. A cluster needs a reachable majority and its operator credential. A standalone machine uses the saved OpenSSH alias and verified host key. Keep each alias assigned to one machine. Pause its schedule before changing the alias.

## Save and verify a recovery point

**Snapshot** keeps a copy on the target. **Back up now** saves a copy to this computer. Each operation covers one volume. Pause writes or use the application's own backup tools when consistency across files, volumes or transactions matters.

| | Cluster | Linux machine |
| --- | --- | --- |
| Snapshot | Committed file metadata references replicated blocks. The configured retention limit applies, with three versions by default. | Locker saves a compressed archive in the remote user's Locker data directory under `recovery/<project>/<volume>`. |
| Backup | An incremental block store and manifests in the Desktop profile. Identical blocks are shared across versions of the same volume. | A compressed archive streamed over SSH. Desktop checks its SHA-256 digest before saving it. |
| Verify | Checks the manifest and reads the data blocks for the selected point. | Validates the digest and reads the archive on the remote machine. Verifying a Desktop backup sends it over SSH. |

Open **Snapshots** or **Backups** and choose **Details → Verify**. Choose **Back up snapshot** to save a specific snapshot to this computer. An unchanged version can reuse an existing recovery point. The history shows up to 100 recent backups or machine snapshots. Desktop lists damaged cluster manifests but disables recovery from them.

Expand **Backup location** to see the directory for that connection and volume. Protect the directory with disk encryption and keep an independent copy. Locker does not encrypt the stored files or automatically expire Desktop backups or standalone snapshots. Copy the entire cluster backup directory together because its manifests share data blocks. Forgetting a connection removes its Desktop schedules and keeps the backups.

## Schedule backups

Choose **Schedule**, set an interval from 60 to 2,592,000 seconds and save. For example, an hour is 3,600 seconds. Desktop suggests the active volume's `[cluster.protection.<name>].every_seconds` when configured. The Desktop schedule is opt-in and independent of the [CLI backup process](storage.md). It writes to this computer's Desktop profile.

- The first backup is due immediately. Jobs run one at a time, oldest deadline first. Runtime maintenance can delay a run.
- Desktop must be open, including in the tray or menu bar. After a full quit, an overdue job runs once when Desktop next opens.
- Reopen the volume to inspect the last success, result and next deadline. An unsuccessful automatic run retries after the shorter of the configured interval and five minutes. **Schedule → Pause schedule** retains existing copies.

## Recover a volume

1. First check the target, project, volume and recovery point. Choose **Verify**. A healthy replica can repair a damaged block. A snapshot or backup can recover data that the application changed or deleted.
2. If the project is running, choose **Stop project** from the point's details and type the project name. This stops every service, interrupts traffic and discards writable layers. Named volumes remain. Coordinate with any other operators.
3. Reopen the volume, select the recovery point again and choose **Restore**. Type the exact `project/volume` and confirm. Locker checks the selected data and saves the current state as a safety snapshot before replacement. Cluster retention may expire the oldest snapshot. A changed target requires a new review.
4. The project stays stopped. Review **Deploy project** with the intended project file to restart services. Check the application before resuming traffic.

Restores target an existing volume on its original connection. An older, stopped cluster may lack a recorded capacity. Deploy its configuration once on upgraded voters to record the limit. A machine restore needs a stopped managed project, free space for staging and the safety copy, and a filesystem supporting atomic directory exchange. Locker checks project locks and the files' identities and change times. Keep external writers stopped throughout recovery.

Standalone capture supports up to 8 GiB of regular files and 100,000 entries, including directories. It preserves ordinary permission bits and modification times. It runs as the SSH account and excludes ownership mapping, ACLs and extended attributes. Links, special files, nested mounts and changes detected during capture fail the operation.

## Check and repair replicas

On a cluster, choose **Storage → Check & repair** to request a background integrity scan across storage owners. Follow the owner count, then select a node under **Replica health** for scan progress, copied bytes, repair rate and unresolved errors. Acknowledging the request only starts the scan. An offline owner needs to reconnect. If no healthy copy remains, recover from a verified independent backup.

## Validation

The Windows Desktop bridge exercised one SSH machine and three mutually authenticated Locker node processes in a single WSL2 guest. It saved and verified snapshots, reloaded schedules, ran and paused backups, requested a cluster scan, rejected active restores, stopped the test projects and restored their volumes. The separate three-voter test checks restored contents on each voter and rejects a stale review. Independent physical machines and native macOS and Linux Desktop runs remain untested for this milestone.

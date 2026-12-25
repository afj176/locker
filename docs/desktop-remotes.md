# Desktop Remotes · Phase 7.10

**New in 0.2.13** · [Global services](global-services.md) show the nodes that match. Use placement labels to change coverage. Update every voter before deploying a project with global services.

The [Traffic tab](desktop-traffic.md) adds a local gateway, service demand and reviewed policy changes.

[Protect and recover a volume](desktop-storage.md) from **Storage** on a cluster or **Named volumes** on a machine. Use the matching Linux runtime on each machine.

Use [Runtime](desktop-maintenance.md) to install Locker over SSH, schedule updates and configure startup after a reboot.

To set up a new cluster or deploy a project, start with [Create clusters, deploy and inspect](desktop-operations.md).

Use [Locker Desktop 0.2.13](https://locker.wiki/#downloads) and [matching Linux nodes](native-fleet.md#1-prepare-three-nodes-and-an-operator). Each Desktop installer includes the operator CLI. The separate CLI-only channel remains on 0.2.2 for local projects.

![Three voting nodes in the Remotes view of a sample cluster](../website/assets/remotes.webp)

Choose **Remotes** in the sidebar. Select a saved connection to start monitoring it. The target name stays in the header, with an operator fingerprint for clusters. **All remotes** returns to the list. **Forget** removes the saved connection from this Desktop profile. It leaves the credential, workloads and volumes in place.

## Connect a Linux machine

1. Prepare a [rootless Linux account](desktop-operations.md#prepare-the-machines) on an x64 or ARM64 machine.
2. Configure a dedicated alias in your OpenSSH config. Set the hostname, user, key and optional port there. Verify the server's host key independently and ensure that batch authentication works. Keep the alias free of custom commands. The SSH client must be available to Desktop. An absolute `LOCKER_SSH_CONFIG` path selects a separate client config.
3. Choose **Add machine**, enter the alias, then **Save machine**. Choose **Runtime → Install Locker** if needed, then **Open**. Desktop uses strict known-host checks, disables agent and port forwarding, and never asks for a password or private key.
4. Inspect projects, instances, state, memory and task counts. The header shows image and volume counts. Choose **Stop**, **Start** or **Restart** on one instance. Confirm the machine, project and service. Desktop checks the inventory again before sending the command. This is a preflight check. Another operator can still change the target between that check and execution.

Use **Deploy project** to preview a native or Compose deployment. Choose **Logs** on a running instance to filter its output or open **Terminal**. The older [SSH fleet manager](cluster.md) and remote file browsing remain outside this view.

## Connect an enrolled cluster

Create a cluster in [Desktop](desktop-operations.md#create-a-native-cluster) or use the [native fleet walkthrough](native-fleet.md) to enroll at least three voting nodes with the CLI. Keep `operator.locker-id` in a private, writable directory on your computer. Each operator has administrative access to the enrolled project.

Choose **Import cluster**, select the operator file and open the saved cluster. You can also pass its path as the sole Desktop launch argument. The bridge stores the path, project and public fingerprint in the local profile. The CLI reads the private key and contacts the fleet directly over mutual TLS. It maintains a peer cache beside the operator file. Reconnect explicitly if the credential changes.

| View | What to check |
| --- | --- |
| Nodes | Leader, live voters, majority, term, commit, peer addresses and placement counts. Select a node for CPU, RAM, disk, constraints and assigned replicas. |
| Services | Ready and desired counts, target machines, single writers, manual scaling and autoscaling bounds. |
| Storage | Verified owners versus required copies, writer readiness, warm standbys, logical size, snapshots and disk pressure. Select a node for scan progress, faults, transfers and repairs. |
| [Traffic](desktop-traffic.md) | Gateway addresses, domains, TLS generation, canaries, rate limits and active connections per replica. Requires 0.2.12 or later on all voters. |
| Rollout | Queued, checking and promoted replicas, current assignments, readiness, failure reason and rollback when available. |

Only the open target is polled for live status. Enabled Desktop backup schedules also contact saved connections when a backup is due. Storage verification runs on the Storage tab. The cluster overview and storage proof are separate reads from the same leadership term. Refresh pauses while a dialog is open or the webview is hidden. On a connection failure the last reading is marked disconnected and writes are disabled. Desktop retries. A live majority is required to read cluster state and commit changes.

If the cluster goes offline, return to **All remotes** and choose **Stop here** beside the connection. Type the project name to stop this computer’s gateway. This closes active connections on it and leaves other gateways alone. You can do this while a backup or runtime update is running.

## Scale and deploy

**Scale a running service.** On **Services**, choose **Scale**, set a target between 1 and 64 and select **Preview placement**. Check additions, moves and removals before **Apply changes**. The leader validates available resources, placement labels, slots and total replica limits. Scaling uses the committed workload. It leaves your local file untouched. Update the file to retain that count on the next file deployment. Single-writer volumes stay at one replica. Change automatic scaling bounds in `locker.toml`.

**Roll out a file.** Choose **Deploy project** and select a trusted native project with `cluster.peers`. Its project directory name must match the operator's enrolled project. Review sends the resolved bundle, including environment and declared files, to the elected manager. The view lists affected replicas, images, placements and membership changes. The CLI reads the bundle again before applying. The leader checks the reviewed workload, placement, operator, membership epoch, term and deployment revision. If any change, review again. Allow extra capacity for overlapping generations.

**Change machines.** [Invite or remove a node](desktop-operations.md#grow-or-shrink) from **Nodes**, or change the roster and matching capacity entries in the project file. Review invitations, drains and removals. On apply, the operator writes new private tickets beside its identity. Choose **Start nodes** to send tickets over SSH or use the [manual join procedure](membership.md). Mirror live membership changes in `locker.toml` before the next file deployment.

**Watch or cancel.** Submission means the leader accepted a proposal. Follow **Rollout** through promotion and verify the ready counts. An unconfirmed submission needs a fresh status check. A failed health check rolls the release back. During an eligible rollout choose **Roll back** to restore the previous active service revision. If a promotion won the race, review the updated progress again. Initial deployments and membership transitions have no manual rollback button. To revert a completed release, review and apply the previous file.

Replacing or removing replicas discards their writable layers. Rollback renews writer authority and can briefly restart volume writers, including a writer whose service was unchanged. Persistent data keeps the latest committed contents. Use [snapshots or backups](storage.md) for data recovery.

## Verification

In the development lab, three Linux voters ran in one WSL2 guest. The Windows operator deployed an Alpine writer and two web replicas, scaled the web service to four, cancelled an update, rejected a stale review and rolled all four replicas. In the native Desktop window a fifth web replica was added. Pausing the elected leader for 19 seconds caused a new election and replacement placements. After it returned, the six instances were ready across all three machines. The storage view showed two verified copies for two required. This exercise shares one physical host.

The standalone test used Windows OpenSSH and a loopback SSH fixture with a pinned ephemeral host key. Its restricted endpoint sent only inventory and disposable worker commands to the Linux CLI. The test covered restart, stop and start. A separate physical SSH server and native macOS and Linux GUI testing remain open.

Run the [Desktop tests](desktop.md#verify). For the optional read-only fleet test, set `LOCKER_TEST_CLI` to the matching CLI, `LOCKER_TEST_OPERATOR` to an absolute path to a trusted test operator file, and optionally `LOCKER_TEST_FLEET_FILE` to a matching test project to preview. Only set `LOCKER_TEST_SSH` to a disposable SSH alias with a running `deskhost75` project containing an Alpine 3.22 instance named `worker`. That test restarts, stops and starts that instance.

The same read-only operator snapshots are available from the CLI after setting `LOCKER_FLEET_IDENTITY`.

```sh
locker fleet console
locker fleet console --storage
locker fleet console --scale web --replicas 3
locker fleet console --file ./locker.toml
```

The last two commands return previews. Pass the matching review token with `--expect` to submit a reviewed change. See `locker fleet console --help` for the full command surface.

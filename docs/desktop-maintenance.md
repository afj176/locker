# Phase 7.7 · Maintain remote Locker installations

[Locker Desktop 0.2.17](desktop-install.md) can install signed Linux packages over SSH, keep them up to date, roll back a release and start managed workloads when a machine reboots. Open **Remotes → Runtime** to review each connection.

## Install from Desktop

1. Prepare a regular Linux account on each x64 or ARM64 machine. Check [rootless runtime requirements](install.md#linux), a persistent home directory, a POSIX shell, `flock`, `sha256sum`, `tar` with gzip, `readlink -f`, `mv -T`, `nohup` and `setsid`. Prepare a trusted OpenSSH alias and verify its host key independently. Check that `ssh -o BatchMode=yes build-box id` works without a prompt.
2. Open **Remotes → Add machine**. Save the alias. In the connection list, choose **Runtime → Install Locker**. Check the architecture, destination and version, then confirm. Open the machine to deploy a project.
3. For a new cluster, choose **Create cluster** and select its `locker.toml`. Back up the operator credentials. In **Start nodes**, map each member to its own SSH alias. Review the destinations and leave **Install signed Locker packages where missing** selected. Desktop installs the runtime before sending that node’s enrollment ticket. An existing installation older than 0.2.9 needs a separate update from the machine’s Runtime dialog.
4. For an existing cluster, open it and choose **Runtime**. Each voter must have a matching Desktop-managed identity, SSH alias and serial. Use **Start nodes** from the connection list to reconnect original destinations when needed. Never copy a live identity to a second machine.

The operator checks signed, unexpired Desktop release metadata, verifies the package signature and transfers the selected archive over SSH. Releases after 0.2.9 also bind the archive name, size and digest to a signed version. Each target checks the transfer digest, reported version, required binaries and a rootless process launch before activation. A machine can receive packages without direct access to GitHub. Image pulls still need access to the registry or a populated cache.

Desktop selects `~/.locker/engine/current` for the host and a separate `engine/current` under each managed voter’s state directory. Installing creates `~/.local/bin/locker` only when the entry is free. An existing launcher may continue to point at an older version. A standalone update changes the binaries used by new commands. Running supervisors and containers keep their existing processes until restarted. Keep old release directories while a supervisor or voter may still reference them.

![Example upgrade plan for three Linux voters in the Runtime dialog](../website/assets/runtime.webp)

## Choose an update policy

**Daily updates → Enable** opts in one saved connection. Desktop checks when due at launch or while running, including in the tray. The first check is due immediately. Subsequent successful checks are spaced 24 hours apart. Quitting Desktop stops the scheduler. A temporary failure to read the feed, reach a machine or meet the readiness checks defers the automatic attempt for an hour.

The policy belongs to the saved profile, including the operator, SSH mappings and voter serials. Review it again after a membership change. A failed upgrade, interrupted switch or manual rollback pauses automatic updates. Review the last result and installed versions in **Runtime** before enabling them again. Forgetting a connection removes its local schedule. It leaves remote services and startup units in place.

## Keep a service available during maintenance

Use a redundant ingress or `locker fleet forward` and configure application health checks. Run at least two ready replicas of **every** service on different voters. Keep enough capacity for the remaining nodes to carry traffic.

- Desktop requires at least three voters, full membership health, a surviving majority, healthy storage and no competing deployment or membership change. It blocks single-writer services and co-located replicas. Use a planned maintenance window for those workloads.
- Desktop stages every needed package before switching the first voter. It holds a remote maintenance lock and rechecks identities, placement and service readiness between steps. The original leader goes last.
- A drain-capable voter stops accepting new routes and waits for active streams to finish. If they cannot drain within about 30 seconds, the upgrade stops. A dropped drain request expires automatically. After each restart, Desktop waits for three consecutive healthy observations before continuing.
- **Roll back** reinstalls the previous signed release when every target has a known older version. The operator must still be able to fetch those signed packages. If a switch fails mid-rollout, Desktop attempts to restore the original local binaries in reverse order. It stops if restoration would endanger quorum or the last available replica. Check the installed versions and cluster health before resuming an interrupted run.

Rolling maintenance protects access through a redundant route. Direct node connections, terminals and long-lived streams can be interrupted. The first switch from a 0.2.9 voter uses its older stop mechanism with no connection drain. Schedule that migration for a quiet period. Replaced containers may lose their writable layers. Runtime rollback preserves journals and volumes and does not undo data or schema changes. Back up data before upgrading.

## Start after reboot

Enable **Runtime → Start at boot**. This requires systemd user services and lingering for the SSH account. If the option is unavailable, an administrator can enable lingering with `loginctl enable-linger <user>`. Desktop uses no sudo. The user’s home and required files must be available at boot. Once enabled, the units run independently of Desktop.

| Target | What starts |
| --- | --- |
| Cluster | Each managed voter reopens its original identity and journal. Retired voters are excluded. |
| Standalone | `locker-projects.service` starts the projects deployed from Desktop **after** enabling startup. Deploy any existing project again to register it. |

Desktop saves each successful standalone deployment in `~/.locker/engine/projects/<project>.json`. These private files include resolved project files and environment values, which may contain plaintext secrets. Treat them as sensitive. Stopping a project from the CLI does not unregister its saved deployment. Disable startup to leave workloads running and mark saved definitions inactive. After re-enabling it, deploy the desired projects again.

After a reboot, check `systemctl --user list-units 'locker*'`, service readiness and application logs. The standalone unit can show `active (exited)` after launching its supervisors.

## What we tested

The lab used Windows OpenSSH, disposable Linux accounts with isolated network namespaces on one physical host, and a separate Debian 13 virtual machine. The rolling test used two privately signed builds of this change, labeled 0.2.10 and 0.2.11 for version ordering. These were isolated test builds with a separate key. The public 0.2.10 package uses Locker’s release key.

| Exercise | Result |
| --- | --- |
| Standalone machine | Installed signed 0.2.8, kept the daily policy through a simulated feed outage, updated to signed 0.2.9, then rolled back and paused the policy. A modified archive failed signature verification. |
| Three voters, three healthy HTTP replicas | The scheduled update and manual rollback took 30.40 s and 29.40 s including review and postchecks. A 105-second probe through the fleet forwarder received 1,899 valid responses with zero failed requests. The 95th percentile was 43 ms and the maximum was 108 ms. All three voters served requests. |
| Block the last switch | After two voters switched, a held lock on the last voter caused automatic restoration of the two changed voters. All three were ready on the original version afterward. |
| Debian guest reboot | A new boot ID, active voter unit and a running worker with a fresh startup log confirmed unattended startup. The isolated voter also switched and reverted under systemd. |

These checks cover short HTTP requests over a redundant route on one host. Independent physical machines, ARM64 execution, full-cluster cold boot and long-lived sessions have separate failure modes and still need testing.

### Repeat the availability check

Use the disposable [crew77 workload](../desktop/tests/lab/crew77/locker.toml) with three dedicated test SSH aliases and matching peer addresses. The BusyBox image must be available. Keep the test profile and keys separate from normal Desktop data. The opt-in Rust tests in [remote_test.rs](../desktop/src/remote_test.rs) use `LOCKER_TEST_LAB` for the profile directory and fixtures, `LOCKER_SSH_CONFIG` for the pinned test configuration, `LOCKER_TEST_CLI` for the matching operator binary and `LOCKER_NODE_FEED` for an isolated signed channel.

After enrollment and deployment, point `LOCKER_FLEET_IDENTITY` at the disposable operator file and run `node desktop/tests/lab/crew77/traffic.mjs 105` in a second shell. Wait for the ready message. Run the ignored `upgrade_lab` test first with `LOCKER_TEST_MODE=daily` and then with `LOCKER_TEST_MODE=rollback` against the newer channel. The probe opens fresh HTTP connections about every 50 ms, caps concurrency at eight, uses a three-second timeout and checks both HTTP status and the responding node’s identity. It does not retry requests.

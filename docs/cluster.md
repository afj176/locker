# Phase 6 · The SSH fleet

This guide describes the SSH mode selected by `[cluster.nodes]` alone. For native enrollment, manager failover, service discovery and resource reservations, see [Phase 6.1](native-fleet.md).

One `locker.toml` can spread a stateless service across multiple Linux machines. The CLI starts one manager on the machine where you run `up`. It holds the desired state and listens on a stable loopback address. Each worker runs Locker’s existing rootless Linux supervisor, runtime and image store. Docker Engine, Swarm and a central registry service for Locker are unnecessary.

**Source preview.** This code is newer than the signed `v0.2.2` release. Phase numbers track development milestones. Use matching preview builds on the manager and workers. The local, unsigned test kit is in `target/phase6/preview/` on the build machine. Its executable still reports the workspace version. It is separate from the distribution channel.

## Prepare the machines

Use three independent Linux hosts for the [example](../examples/fleet/locker.toml). Choose ordinary, dedicated accounts with the [Linux isolation prerequisites](install.md#linux). Workers must have SSH access from the manager, local TCP forwarding to worker loopback, `readlink -f` and a POSIX shell. Each worker needs access to its image source or a preloaded cache. No ports on the workers need to accept external application traffic.

Use a fresh account to try the local preview archive for each worker’s architecture. Copy the archive to that machine and check its SHA-256 against your local build. From the directory containing the archive, run the following once per worker.

```sh
set -eu
dest="$HOME/.local/opt/locker-fleet"
mkdir -p "$HOME/.local/bin" "$HOME/.local/opt"
mkdir "$dest"
tar -xzf "locker-linux-$(uname -m).tgz" -C "$dest"
"$dest/locker" run --builtin true
ln -s "$dest/locker" "$HOME/.local/bin/locker"
```

Alternatively, build from the checkout on each Linux host with `cargo build --release --locked --workspace`. For the BusyBox example, place `locker`, `locker-project`, `locker-images` and `locker-runtime` from `target/release` together in the fresh destination, renaming `locker-runtime` to `locker-runtime-v1`. Create the same CLI symlink. The full [packaging build](install.md#build-the-packages) also supplies the built-in filesystem and outbound networking helper.

The manager needs the preview CLI and the OpenSSH client. Build the CLI with `cargo build --release --locked -p locker` or use the local Windows preview executable. Put its directory on PATH for the commands below. On Windows the manager talks directly to SSH without starting WSL.

Define SSH aliases in the manager account’s SSH configuration. Use your own addresses, users and key paths. Verify each host key independently before adding it to your known hosts. Check all three connections with `ssh -o BatchMode=yes -o StrictHostKeyChecking=yes crew1 true`, substituting the alias each time. Dedicated aliases should have no other forwards or remote commands. To use a separate trusted config, set `LOCKER_SSH_CONFIG` to its absolute path before the first `up`. Restart the project to change that path.

```sshconfig
Host crew1
    HostName worker-a.example.org
Host crew2
    HostName worker-b.example.org
Host crew3
    HostName worker-c.example.org
Host crew1 crew2 crew3
    User locker
    IdentityFile ~/.ssh/id_ed25519
    IdentitiesOnly yes
```

Only deploy trusted files. A cluster document selects SSH destinations, transfers its service files and environment and runs the specified image under your remote accounts. Keep credentials out of the project file. The CLI requires known host keys and disables interactive authentication and agent forwarding.

## Run the fleet

From the repository root, use the [complete workload](../examples/fleet/locker.toml). The only new section assigns a maximum number of steady-state replicas to each alias for this project.

```toml
[cluster.nodes]
crew1 = 2
crew2 = 2
crew3 = 2
```

```sh
locker plan -f examples/fleet/locker.toml
locker up -f examples/fleet/locker.toml
locker ps -p fleet
curl http://127.0.0.1:8096/
```

Call `curl` several times with new connections. Expect `blue crew1 web-1`, `blue crew2 web-2` and `blue crew3 web-3`. Locker supplies `LOCKER_NODE` and `LOCKER_REPLICA`. With a loose copy of the file, use `-p fleet -f ./locker.toml` to keep the same project name. Use separate names for local and cluster projects.

1. Change `RELEASE` from `blue` to `green`. Run `locker preview -f examples/fleet/locker.toml` and then `locker up -f examples/fleet/locker.toml`. A second unchanged `up` should report `keep`. Use `--json` with plan or preview for a machine-readable placement table.
2. Stop a disposable worker VM. Leave the manager running. Check `locker ps -p fleet` and repeat the HTTP request. A surviving node takes the missing slot automatically. If all remaining nodes are full, the slot stays pending and the manager retries. Returning workers become eligible for new work without moving healthy replicas.
3. Run `locker down -p fleet` to remove the listeners and release the worker sessions. Image caches remain on the workers.

## Scheduling and failure boundaries

- The deterministic scheduler keeps existing placements where possible. It spreads each service first, then prefers the least loaded eligible machine. An offline plan assumes all configured machines can accept work. Preview uses live placements when the manager is active. Each alias must represent a distinct host. The limits are 32 nodes, 64 total replicas and 16 TCP publications per service.
- One SSH session per replica carries a length-prefixed workload, heartbeats and local forwards. The worker verifies the actual forwarding paths with the manager and waits for TCP readiness and any configured health check. The manager balances new connections round-robin across ready replicas. Open streams stay on their original replica. It never replays a partially sent request.
- Replacements start one at a time. Healthy candidates enter rotation immediately. Previous instances stay available for rollback until all replacements pass, so allow temporary capacity for both generations. A failed rollout restores the previous routes. A healthy candidate can serve requests before a later candidate fails. Retiring connections get up to ten seconds to drain.
- A closed session or four seconds without a heartbeat removes a replica from rotation. The manager gives an unhealthy worker up to eight seconds to recover locally before replacement. A worker exits on channel closure or after eight seconds without a renewal once serving. SSH failures trigger ten seconds of placement backoff. A hard disconnect can break in-flight requests. A silent partition can also lose requests during detection. These leases do not provide storage fencing or exactly-once execution.
- One manager owns ingress, scheduling and in-memory desired state. Keep it running. Manager failure interrupts the project and workers expire. Run `up` again to recover. Control operations and repairs run sequentially, so a slow pull can delay a status request or another repair. Each replica startup has a 120-second deadline. The manager accepts up to 1,024 simultaneous proxied connections.
- This preview supports independent services using prebuilt images and the `missing` pull policy. Each node verifies and caches images independently. Mutable tags can resolve differently across nodes. Use an immutable published reference where possible. Writable layers belong to individual leases. Mounts, distributed builds, custom networks and service dependencies are rejected. There is no shared storage, cross-host discovery, remote log collection, distributed manager election or automatic manager restart. Stack and Compose imports keep their local behavior.

## Verification

Run `cargo test --locked --workspace` for the standard suite. With all three aliases ready and port 8096 free, run `cargo test --locked -p locker --test cluster -- --ignored --nocapture`. The [live test](../tests/cluster.rs) verifies rotation, unchanged updates, HTTP during a rollout, rollback on an unhealthy second candidate, scaling and shutdown. It leaves host power control to the operator.

The development lab used three separate ARM64 Alpine kernels under QEMU on one Windows machine. A Linux x64 manager ran inside a disposable WSL2 distribution. A native Windows x64 manager was tested separately. All workers pulled the ARM64 BusyBox image directly. These are observations from this lab, with no physical-machine or wide-area latency guarantee.

| Check | Observation |
|---|---|
| Nine Windows HTTP connections | Three responses per worker |
| Windows rolling update | 41 successful probes with no observed failure |
| Failed health check on replica two | All three original green replicas served again |
| Abrupt VM shutdown from the Linux test | First HTTP response from the moved replica after 0.78 seconds, 45 successful probes and zero observed failures |
| One worker unavailable | Scaled from three to four across the two survivors and started fresh on those two hosts |
| Two services on the preview binaries | Changing `web` kept `api` in place while both web replicas rolled to green |
| Shutdown | Both surviving worker project directories were empty after release |

# Native fleets · Relay

For a worker on each eligible machine, see [global services](global-services.md). Update every voter to 0.2.13 or later before deploying a global service.

[Locker Desktop 0.2.15](desktop-operations.md) can [install and update Locker](desktop-maintenance.md), enroll nodes over SSH, deploy a project, change the roster and inspect individual replicas. The CLI walkthrough below uses manual ticket delivery.

Start with this three-node walkthrough. [Phase 6.2](membership.md) adds live expansion, removal and rebalancing to any fleet running matching builds.

For adaptive routing, automatic replica counts and application checks during updates, see [Traffic and availability](traffic.md). The Rush Hour exercise runs in its own disposable fleet.

For multiple gateways sharing a certificate and rate limits, follow [Night Shift](gateways.md). Each named gateway can receive new connections if another stops. The example also exercises HTTP/2, streaming responses and WebSockets.

For named HTTP routes, automatic TLS, request limits and weighted releases, see [Front Desk](ingress.md). Start `locker fleet ingress` on the operator machine to serve only the configured HTTP and HTTPS listeners.

[Relay](../examples/relay/locker.toml) runs a web service and an API across three Linux machines. Each web request resolves `api` inside the container and calls `http://api:8000/`. The response identifies both machines. When a replica moves, the service name stays the same.

Use the operator CLI bundled with [Desktop 0.2.15](desktop-install.md) or the matching portable Linux archive. The standalone CLI channel at 0.2.2 predates native fleets.

## 1. Prepare three nodes and an operator

Use three distinct [Linux hosts](install.md#linux) and ordinary user accounts. All three machines vote, run replicas and provide ingress. They need stable peer IPs, mutually reachable TCP ports, durable local state and either access to the image registry or preloaded images. The operator needs the CLI and connectivity to the three peer ports. The operator can run on Windows or Linux. Neither OpenSSH nor Docker participates in this workflow.

Download the [Linux x64 archive](https://github.com/afj176/locker/releases/download/v0.2.15/locker-node-0.2.15-linux-x86_64.tgz) and [signature](https://github.com/afj176/locker/releases/download/v0.2.15/locker-node-0.2.15-linux-x86_64.tgz.sig), or the [Linux ARM64 archive](https://github.com/afj176/locker/releases/download/v0.2.15/locker-node-0.2.15-linux-aarch64.tgz) and [signature](https://github.com/afj176/locker/releases/download/v0.2.15/locker-node-0.2.15-linux-aarch64.tgz.sig). The archives contain the CLI, Linux runtime, image and project tools and networking helper. They run without a graphical session. Use a trusted checkout to check the [release public key](releases.md#verification-and-trust). Run the following with Python 3.11+ and OpenSSL from a trusted checkout of the matching version, with the archive and its signature in your Downloads directory.

```sh
set -eu
file="$HOME/Downloads/locker-node-0.2.15-linux-$(uname -m).tgz"
dest="$HOME/locker-node-0.2.15"
mkdir "$dest"
python3 scripts/ci/release.py desktop-key 0.2.15 > "$dest/locker-public.der"
openssl rsa -RSAPublicKey_in -inform DER -in "$dest/locker-public.der" -pubout -out "$dest/locker-public.pem"
openssl dgst -sha256 -verify "$dest/locker-public.pem" -signature "$file.sig" \
  -sigopt rsa_padding_mode:pss -sigopt rsa_pss_saltlen:32 "$file"
tar -xzf "$file" -C "$dest"
test "$("$dest/locker" --version)" = "locker 0.2.15"
"$dest/locker" run --builtin true
export PATH="$dest:$PATH"
```

Check for `Verified OK` and a successful version check. Portable nodes are upgraded independently. Preserve the identity and Raft state directory across upgrades. To build from source, use `cargo build --locked --release --workspace` on Linux. Keep `locker`, `locker-project` and `locker-images` together and install the `locker-runtime` binary next to them as `locker-runtime-v1`. The [packaging build](install.md#build-the-packages) adds the built-in test filesystem and network helper.

## 2. Declare the fleet and issue credentials

Copy the example to a private directory named `relay`. Replace **all three** documentation addresses with real peer addresses before enrollment. Keep the example's service sections. Node names link slot counts, addresses, capacity and scheduler labels.

```toml
[cluster.nodes]
atlas = 3
birch = 3
cedar = 3

[cluster.peers]
atlas = "192.0.2.11:7441"
birch = "192.0.2.12:7442"
cedar = "192.0.2.13:7443"

[cluster.capacity.atlas]
cpu_millis = 1000
memory_mb = 256
labels = ["backend"]

[cluster.requests.api]
cpu_millis = 600
memory_mb = 80
labels = ["backend"]
```

Run the operator commands from the `relay` directory. Use `-p relay` consistently if the directory has another name. The project name stays fixed. [Edit the roster](membership.md) with `locker.toml` after enrollment.

```sh
locker plan
locker fleet init --out credentials
```

The command creates a separate `.locker-ticket` for each node and an `operator.locker-id` for administrative access. Each credential includes a private key, the roster, the fleet trust root and a certificate fingerprint for each member. The issuer private key exists only during initialization. Peers check certificates and identities over mutual TLS. The operator can deploy and forward services, while node credentials authenticate replication and service traffic.

Keep credentials private. Deliver each ticket only to its named machine over a trusted channel. Never clone one identity onto multiple machines. Tickets are reusable private credentials, so remove transfer copies after enrollment. Each node stores a local copy of its own identity. Protect the state directory and its backups. The Raft journal contains project files and environment values, including previous versions, in plaintext on disk.

## 3. Join each machine

On Atlas, run the following commands as the user who will own the workloads. Substitute the correct ticket on Birch and Cedar.

```sh
locker node join --ticket atlas.locker-ticket --state "$HOME/.locker/relay"
locker node serve --state "$HOME/.locker/relay"
```

Join creates the identity file exclusively. Serve runs in the foreground. Keep it running on all three hosts, using a service manager if desired. Restart with `serve` and the **same** state directory. A new empty state directory loses the vote history. Avoid copying, deleting or recreating state for a live roster. The example requires three provisioned members and a majority of two for changes.

By default a node binds its peer address. For address translation, `--bind` selects the local interface while retaining the advertised port. Restrict network access to the peers and operator. The optional `LOCKER_FLEET_GATEWAY` operator setting substitutes one IP for the peer IPs while retaining distinct ports and identity checks. The VM lab used it for loopback forwarding.

## 4. Deploy from the operator

PowerShell on Windows, with the preview CLI on PATH, uses the following commands.

```powershell
$env:LOCKER_FLEET_IDENTITY = (Resolve-Path ./credentials/operator.locker-id).Path
locker ps
locker preview
locker up
locker ps
locker fleet forward
```

In a Linux shell, set `export LOCKER_FLEET_IDENTITY="$PWD/credentials/operator.locker-id"` and use the same CLI commands. Use a separate terminal to test the application.

```sh
curl http://127.0.0.1:8099/cgi-bin/hello
```

Expect a response such as `web@birch -> blue api@atlas`. Each node also exposes its fleet's published ports on its own loopback. The optional `fleet forward` process serves those addresses on the operator machine. Stop it with Ctrl+C. Closing the operator terminal leaves the fleet running.

Change `RELEASE` to `green`. Run `locker preview` and `locker up`. The API rolls while the web replicas stay in place. To exercise failover with redundant APIs, add `replicas = 2` under `[api]` and set `cpu_millis = 300` under `[cluster.requests.api]`. This leaves room for both APIs and one web replica on Cedar during an Atlas outage. Use independent failure domains for real hosts.

Run `locker down` to commit an empty workload. The node processes, identities, journal and image caches remain available. Use `locker ps -p relay` from elsewhere with the operator identity selected. To retire individual machines, follow [the drain procedure](membership.md#remove-machines) while the workload stays up.

## What the controller does

- **Placement.** An offline plan uses the declared capacity. Live preview and deployment cap it by observed CPU and memory, including visible cgroup constraints. New placements also check available memory. Requests default to a service's existing hard limits or 100 mCPU and 16 MiB per replica. 1,000 mCPU represents one CPU. A reservation affects scheduling. Service `cpus`, `memory_mb` and `pids` still control runtime limits. Labels in a request must all exist on the selected node.
- **Scheduling.** Constrained and large tasks go first. The scheduler prefers keeping feasible assignments, spreading replicas across nodes and minimizing the most utilized resource. Bounded backtracking can revise earlier choices. A failed search rejects deployment before changes. Automatic repair waits when the remaining capacity cannot fit the desired service set. Budgets are steady-state, scoped to one project. Leave extra headroom for overlapping generations. CPU utilization history and unrelated projects' reservations are outside the scheduler.
- **Failover.** The members use Raft to replicate desired workloads, assignments, readiness promotions, rollback and shutdown. Each member persists its term, vote and log before acknowledging writes. Replacements only act on committed changes. A healthy worker keeps its own leases during an election. After sustained loss of contact with a majority, local leases expire. Each change requires more than half of the current voters. Relay can lose one of three voters. A five-voter fleet can lose two.
- **Discovery.** Service names map to private virtual addresses in the workload's hosts file. A bridge routes declared container TCP ports to the node's service router. The router uses reported readiness to select a local replica or a mutually authenticated connection to another node. No external DNS server is required. This covers the declared TCP publications. There is no general overlay network, UDP discovery or cross-project DNS.
- **Rollout.** The controller follows startup waves. Each candidate passes port readiness and configured health checks before promotion. Earlier replicas stay available for rollback. A later failure can roll back an already promoted candidate. The original generation drains existing connections for up to ten seconds. Requests can still fail during detection, especially when the only copy of a service disappears.

[Phase 6.3](storage.md) introduced single-writer volumes and automatic checkpoints. [Phase 6.7](storage-engine.md) covers current capacity limits, block replication, automatic maintenance and recovery. Desktop can [read recent logs and open a shell](desktop-operations.md#read-logs-and-open-a-shell) on a ready replica. Certificate rotation, bind mounts and distributed builds remain open. The original [SSH mode](cluster.md) remains available when `cluster.peers` is absent.

## Verification

The default test suite includes the [scheduler, identity, rollout and three-voter tests](../src/cluster/fleet/tests.rs). The latter uses actual TLS sockets, removes the elected manager, commits a new marker and replays both surviving journals.

The end-to-end lab used three ARM64 Alpine VMs under QEMU on a single Windows machine and a native Windows operator. No SSH server or Docker engine ran in the test fleet. These observations are specific to that lab.

| Scenario | Observed result |
|---|---|
| Reduce Atlas's CPU budget below the API request | The API moved to Cedar. Both web replicas kept resolving `api` without restarting. |
| Request 2,000 mCPU against 1,000 mCPU node budgets | The deployment was rejected. |
| Power off the leader hosting a single API replica | The survivors elected a leader and recovered the API. Some requests failed before the replacement answered. |
| Pause a second voter | A lone voter could not commit an update. The previous release served after quorum returned. |
| Reject an unhealthy API update on two voters | The previous green API continued serving. |
| Power off Atlas with two API replicas and two web replicas | Birch became leader in term 2. All 36 requests returned a successful web-to-API response. The replacement leader restored four ready replicas and rolled both APIs to green. |

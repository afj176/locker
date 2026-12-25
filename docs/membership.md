# Phase 6.2 · Room for one more

[Cubbies](../examples/cubbies/locker.toml) serves five replicas from a native Locker fleet. Each HTTP response tells you which machine and replica answered. This walkthrough starts on three machines, grows to five, then retires two. It uses the same `locker.toml`, operator and project throughout. No Docker engine or SSH manager is involved.

These are unsigned local preview builds. Use the same Phase 6.2 build on the operator and every Linux worker. The public v0.2.2 release predates native fleets. Do not run older readers against a journal after changing membership.

## Start three machines

1. Follow [Linux setup](native-fleet.md#1-prepare-three-nodes-and-an-operator). Use distinct Linux machines with stable addresses, mutual TCP reachability, persistent local disks, compatible rootless networking and access to the BusyBox image. Run the operator on Windows or Linux.
2. Copy `examples/cubbies/locker.toml` into a directory named `cubbies`. Replace the documentation addresses with your real ones. For this walkthrough, remove Amber and Dune from **both** cluster tables for now. Keep the resource requests and the web service as supplied.
3. Run the following commands from the project directory. Keep credentials outside version control. Initialize this fleet only once.

```sh
locker plan
locker fleet init --out credentials
```

Privately deliver only each node's own ticket. On Atlas, run the following commands as the workload owner. Substitute the matching ticket on Birch and Cedar. Keep each `node serve` process running. After a reboot, restart only `node serve` using the existing directory.

```sh
locker node join --ticket atlas.locker-ticket --state "$HOME/.locker/cubbies"
locker node serve --state "$HOME/.locker/cubbies"
```

In each operator shell, set `LOCKER_FLEET_IDENTITY` to the absolute path of `credentials/operator.locker-id`. In PowerShell use `$env:LOCKER_FLEET_IDENTITY = (Resolve-Path ./credentials/operator.locker-id).Path`. In a Unix shell use `export LOCKER_FLEET_IDENTITY="$PWD/credentials/operator.locker-id"`.

```sh
locker up
locker ps
locker fleet forward
```

Leave the forwarder open. From a second shell, run `curl http://127.0.0.1:8096/` repeatedly. A typical answer is `blue atlas web-1`. The forwarder follows changes to the fleet. Restart it if you change the set of published ports.

## Grow to five

Restore the two entries in each table with your machines' real addresses. A node's number in `cluster.nodes` limits its steady-state replica slots. The two tables must have the same names.

```toml
[cluster.nodes]
atlas = 3
birch = 3
cedar = 3
amber = 3
dune = 3

[cluster.peers]
atlas = "192.0.2.11:7441"
birch = "192.0.2.12:7442"
cedar = "192.0.2.13:7443"
amber = "192.0.2.14:7444"
dune = "192.0.2.15:7445"
```

```sh
locker preview --json
locker up
locker ps
```

With credentials, the preview reports membership actions and replica moves. It estimates unjoined machines from declared budgets. `locker plan` works offline. `locker up` records the desired change and writes private tickets beside the operator identity. It reports **waiting** once the invitations commit. The original replicas continue serving.

On a fresh machine, install its ticket using the actual path printed by `up`. For example, on Amber use the following commands.

```sh
locker node join --ticket amber.4.locker-ticket --state "$HOME/.locker/cubbies"
locker node serve --state "$HOME/.locker/cubbies"
```

Repeat with Dune's ticket. The newcomers first join as non-voting **learners**. All newcomers in this change must catch up before voting starts. The leader promotes them one at a time, verifies measured capacity and stages the new placement. No second apply is necessary. Check `locker ps` for five voters, five ready replicas and the active state.

To cancel a pending invitation, take the missing machine out of the two tables and any capacity settings, then apply again. A machine that has already joined can be drained the same way.

## Remove machines

Delete each departing machine from `cluster.nodes`, `cluster.peers` and its optional `cluster.capacity` entry. Keep at least three voters. Leave spare slots, memory and CPU for replacements.

```sh
locker preview
locker up
locker ps
```

The plan must fit the target fleet. Locker starts replacements, checks readiness, switches traffic and drains old connections with a bounded grace period. A departing leader hands control to a caught-up remaining voter. Removal revokes the retired ID and certificate. Wait for `active` and verify the retired names are absent before stopping their `node serve` processes. `locker down` stops the entire workload and retains membership.

To change an existing address or reuse a retired name, finish its removal first. Re-add it with a fresh ticket and empty state directory. Never reuse an old journal with a new identity.

## Operational limits

- A stable roster can contain 3–32 voters. A majority is required to change it. Three voters tolerate one outage, four also tolerate one, and five tolerate two. Keep a majority online throughout the operation. Removing an unreachable node still requires quorum.
- The scheduler checks labels, slots, CPU, RAM and reported headroom. It reduces pairs of same-service replicas sharing a host first, then evens out normalized load. It keeps tied placements. Returning capacity triggers a fresh assessment while the fleet is stable. This is a bounded placement search. A service with a replicated volume pauses during a handoff. Reserve extra space for overlapping generations.
- Back up the operator identity **and** the adjacent `operator-*.locker-peers` file together. This writable file tracks trusted public membership as original voters leave. Protect both against changes. Tickets contain private keys. Transfer them securely, keep each identity on one machine and remove transfer copies. The replicated log includes workload environment values and files in plaintext on disk.
- A pending change survives leader elections. A failed rollout keeps the prior workload. Already committed membership changes stay committed. Check `locker ps`, correct any placement or readiness issue and apply the intended tables again. An abrupt outage can interrupt connections. A disconnected machine must be stopped before reuse.
- The preview uses a full mesh. [Phase 6.3](storage.md) introduces automatic checkpoints and a compact journal. Five Linux VMs on one host establish functional coverage. Larger deployments and independent physical failure domains remain untested.

## Verification

The [fleet tests](../src/cluster/fleet/tests.rs) use real localhost TLS connections, elections and persistent journals with synthetic worker health for the membership scenarios. Run `cargo test --locked -p locker --bin locker cluster::fleet`.

The live test used ARM64 Alpine guests under QEMU on one Windows host, the native Locker runtime and a Windows operator forwarding port 8096. The guests had distinct kernels, network stacks, credentials and journals. No Docker or SSH daemon ran in the fleet.

| Scenario | Observation |
|---|---|
| Grow from three machines to five | Two of five replicas moved, matching preview. Each machine served one replica. |
| Pause Dune, then resume it | Web replica 2 recovered on Atlas and returned to Dune without applying the file again. |
| Drain two voters including the elected manager | An initial run lost one HTTP probe on scale-in. After closing ingress on retiring nodes before revocation, a fresh run passed all 320 HTTP probes over growth and removal. Atlas transferred leadership to Amber. A repeat apply kept all five replicas. |
| Power off Amber after committing Fern's invitation | Dune became leader, restored five ready replicas on the two survivors, caught up Fern and completed the replacement without another apply. HTTP checks resumed after recovery. |

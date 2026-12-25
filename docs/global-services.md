# Global services

Use a global service to run an agent on each eligible machine in a native Locker cluster. A log forwarder or a node health reporter often fits this model. Other services in the same project can still use replicas or autoscaling.

**Development preview.** Build the CLI, Desktop and Linux voter binaries from the same checkout. The published 0.2.12 packages predate this feature, even though the development build still has that version number. Upgrade every voter before submitting a global project. Keep its journal on global-aware builds.

## Try Lookout

[Lookout](../examples/lookout/locker.toml) is a complete three-node example. Its worker prints the machine name, replica number and current release, then reports readiness. The service setting is a single line.

```toml
[lookout]
mode = "global"
image = "alpine:3.22"
command = ["sh", "-ec", 'echo "$LOCKER_NODE"; exec tail -f /dev/null']
```

1. Run `locker plan -f examples/lookout/locker.toml --json` offline. Expect one assignment on Atlas, Birch and Cedar and a global count of three.
2. Replace the documentation addresses in the example with your own peer addresses. Follow [native enrollment](native-fleet.md) for a **new** project named `lookout`, using your matching development builds. Provide the operator identity and run the following commands from the example directory.

```sh
locker preview --json
locker up
locker ps
```

3. Open **Remotes → Services** in development Desktop. The Scaling column reads **Global**. Inspect each worker’s logs to check its node. Use `LOCKER_NODE` as the node identifier. Replica numbers can be reused after removals.
4. Change Cedar’s label from `edge` to `backend`. Preview the removal before applying it. Restore the label to bring its worker back. Change `RELEASE` from `blue` to `green` to roll the service.
5. For a new member, add its slots, address and labels to the file and follow the [membership guide](membership.md). A matching learner gets a worker after promotion. A departing member drains before removal.

## Placement and recovery

- A voter must match all requested labels and have enough CPU and memory for the service. The plan uses declared capacity. Live scheduling also checks reported capacity and available memory for new placements. Every global task consumes a slot. If combined reservations cannot fit, the scheduler reports a placement error. No matching nodes is valid and produces zero copies.
- A failed voter’s global task stays off the surviving voters. Its replacement starts on the recovered voter once it is eligible again. A failed process retries on its own machine. Ordinary service replicas can move to another eligible machine.
- On a global rollout, Locker stops the previous worker on one node, starts its replacement and waits for readiness before proceeding. That node can briefly have no worker. A failed probe rolls back the revision. Use a health check that exercises the agent’s real work.
- Omit `replicas`, autoscaling and shared single-writer volumes. Desktop disables manual scaling. Control coverage with `cluster.requests.<service>.labels` and `cluster.capacity.<node>.labels`. The cluster-wide limit of 64 tasks includes matching global workers.
- This mode targets native `cluster.peers` fleets. Local projects, static SSH deployments and Compose import do not accept global mode.

## Repeat the drill

On an isolated Linux development host, put matching Locker binaries on PATH, cache `alpine:3.22` and leave loopback ports 28881–28884 free. From the repository root run `sh scripts/test-global.sh` as the regular Locker user. It creates disposable node state and tickets, checks placement through join, failure, rejoin, filtering, rollout, rollback and removal, then shuts down the test fleet. It uses four processes on one physical host. Independent machine and network failure tests remain open.

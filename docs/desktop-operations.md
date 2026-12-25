# Phase 7.6 · Create clusters, deploy and inspect

Open **Remotes** in [Locker Desktop 0.2.9](desktop-install.md). Use the bundled operator CLI and matching Linux node packages. The standalone 0.2.2 CLI predates these features.

## Prepare the machines

Use Linux accounts that can run Locker rootless. Set up [the Linux runtime](install.md#linux) and a separate OpenSSH alias for each destination. Verify host keys independently and check batch login before opening Desktop. Desktop uses OpenSSH with strict host-key checking, no forwarding and no password prompts. The optional `LOCKER_SSH_CONFIG` selects an absolute OpenSSH config path.

[Verify and unpack the signed node archive](native-fleet.md#1-prepare-three-nodes-and-an-operator) for each host. On a fresh account, run `mkdir -p "$HOME/.local/bin"` and `ln -s "$dest/locker" "$HOME/.local/bin/locker"` in the same shell. When upgrading, check the existing launcher first. Update the link to the new binary if it points to an older portable release. Verify `~/.local/bin/locker --version`, `~/.local/bin/locker node provision --help` and `~/.local/bin/locker local list` over SSH.

Desktop updates the operator machine. Upgrade servers separately. Back up the credentials and preserve each node’s existing state directory, journals and volumes. Restart one voter at a time with the new binary and its original state. Wait for it to rejoin and catch up before proceeding so the cluster keeps a majority.

## Run on one machine

1. Choose **Add machine**, enter a trusted alias and open the saved machine.
2. Choose **Deploy project**. Select a trusted `locker.toml` or supported Compose file. Preview sends the normalized workload, including resolved environment values and declared project files, over SSH. The bundle limit is 2 MiB. Use published images, named volumes or declared files. Host bind mounts and local builds are rejected.
3. Review the project name, service actions, replica counts and blockers. An existing project with that name is updated in place. **Deploy project** rechecks the local inputs and the destination's change plan. Review again if either changed. A competing operator can still race the final apply.
4. Check the instance state. **Logs** opens the remote drawer. Start, stop and restart remain scoped to the chosen instance.

## Create a native cluster

Prepare three or more separate Linux hosts. The operator needs access to every peer port, and the nodes must be able to reach one another. Use stable, routable peer addresses. SSH aliases are for setup and cleanup. Native operations use Locker's mutually authenticated connections.

For example, save the following as `workshop/locker.toml`, replacing the documentation addresses with your own.

```toml
[cluster.nodes]
atlas = 3
birch = 3
cedar = 3

[cluster.peers]
atlas = "192.0.2.11:7441"
birch = "192.0.2.12:7442"
cedar = "192.0.2.13:7443"

[worker]
image = "alpine:3.22"
replicas = 3
rolling = true
command = ["sh", "-c", "while true; do echo working; sleep 5; done"]
```

1. Choose **Create cluster**, select the file and check the roster and slots. Confirm to issue a private identity for the operator and one ticket per node. Creation and workload deployment are separate decisions.
2. Back up the displayed credential folder securely, including the peer cache as it changes. The folder lives under Desktop's local profile. Keep private credentials out of source control. **Import cluster** opens an existing `operator.locker-id`.
3. Enter each intended SSH alias, review the alias and IP pairs, then choose **Send tickets and start**. Only the node's own ticket goes to that machine. Leave a field blank to skip it. After a failure, use **Start nodes** on the saved cluster to retry with the original aliases. Never assign a single node identity to multiple machines.
4. Open the cluster. Wait for a leader and a majority. Choose **Deploy project**, select the same file and review placement before applying. Use **Rollout** to follow progress and **Services** to confirm readiness. Each cluster is scoped to its enrolled project. The folder name must match.
5. For later changes, use the same review flow. [Scale, storage and rollback](desktop-remotes.md#scale-and-deploy) continue to use the live cluster state. Preview transfers the resolved bundle to the leader. Protect the operator file as an administrative credential.

### Grow or shrink

After the first deployment, open **Nodes → Add node**. Enter a unique name, peer IP and port, and 1–64 slots. Review and apply the invitation, then use **Start nodes** to provision the learner. It catches up before it can vote. A pending invitation can be retried. To revise a stuck request, use the [membership CLI procedure](membership.md#grow-to-five).

Select a node's name and **Preview removal** to review moves before applying. Keep at least three voters and enough capacity to replace the affected replicas. Wait for readiness, drain and membership revocation. Keep the cluster view open while Desktop releases the retired listener through the saved SSH alias. An unavailable SSH destination is retried. Manually started voters need to be stopped separately after removal. Old journals stay on disk. Reusing a name requires a fresh ticket.

Direct scaling and membership edits change the running configuration. Mirror them in `locker.toml` before deploying that file again. The review shows proposed membership differences.

Desktop starts background processes under the SSH account. State and `node.log` live in `~/.locker/fleets/<operator fingerprint>/<node>-<serial>/`. This preview does not install a boot service. After a reboot, reopen **Start nodes** and use the same aliases, or restart `locker node serve --state` with the existing state directory. Servers whose SSH policy kills background processes at logout need a service manager.

## Read logs and open a shell

On a machine choose **Logs**. On a cluster choose **Services → Replicas → Logs & terminal** on a ready replica. Check the target in the drawer before opening **Terminal**. The interactive PTY runs inside that container, with the workload's access to mounted volumes. A shell must exist in the image. File browsing remains local.

Log tails are bounded and polled while the drawer is visible. The drawer supports search, filtering, pause and resize. It is not a durable log archive. Switching targets closes the session. Cluster tools connect to the selected voter directly, outside Raft. A changed launch cannot inherit the old terminal. A voter also closes the session if it loses majority contact. Select the replacement to reconnect.

## Verification

The Windows development app displayed logs from a Compose machine and a cluster replica. The integration tests used OpenSSH, four Linux voter processes and real containers in one WSL2 guest. They covered three-to-four-to-three membership, address reuse, deployment review, replacement and PTY I/O. Additional live checks removed a replica while connected, rejected the original handle on its replacement and interrupted a session during a majority loss. This is single-host functional coverage. Physical-machine failover, native macOS and Linux GUI testing are still pending.

The [opt-in tests](../desktop/src/remote_test.rs) mutate disposable targets. Copy [the sample fixtures](../desktop/tests/lab) into a fresh private directory outside version control. Set `LOCKER_TEST_LAB` to that directory, `LOCKER_TEST_CLI` to the matching absolute CLI path and `LOCKER_SSH_CONFIG` to a test-only config with aliases `v76`, `atlas`, `birch`, `cedar` and `dune`. The loopback fixtures require one isolated Linux guest with ports 28671–28674 free, accessible from the operator. Use a fresh lab for every new identity.

```sh
cargo test --manifest-path desktop/Cargo.toml --locked --release remote_test -- --ignored --test-threads=1
```

The tests leave the two projects running for inspection. Stop `deskhost76` on the machine. With the test operator identity selected, run `locker down -p crew76`. Stop the remaining lab voters and dispose of the isolated guest and private test credentials.

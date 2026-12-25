# Phase 6.13 · Adaptive failover and automated chaos tests

[Fire Drill](../examples/fire-drill/locker.toml) runs a checksummed writer through five temporary Linux voters. Use it to check how quickly an application writes again after a fault, whether a short delay moves the writer unnecessarily and how the replicas recover.

## Run the drill

Use matching Linux binaries with user namespaces, FUSE and the Locker runtime available. Run as a regular user in a disposable environment with local disk space for five stores. Locker can pull the image itself. Preload it before running offline. The example writes continuously until the lab stops it.

```sh
locker pull python:3.13-alpine
locker plan -f ../examples/fire-drill/locker.toml -p fire-drill
locker fleet chaos -f ../examples/fire-drill/locker.toml -p fire-drill --json > report.json
```

The paths above are relative to this guide. From the example directory, `locker fleet chaos` uses `locker.toml` directly. Omit `--json` for a human-readable report. The Windows CLI can preview placement. Run the drill inside Linux or WSL2. Use the [native storage guide](storage-engine.md) for a persistent deployment.

The explicit chaos command replaces all peer addresses with temporary loopback addresses, generates new identities and starts five child voters with private state. A local TCP proxy can delay traffic to an individual voter without modifying firewall rules. The operator observes the voters directly. The command ignores deployment credentials and fleet gateway overrides. Only its own children are killed or restarted. Normal completion and handled errors remove the temporary fleet. Locker's local image cache remains. Use a trusted test image and workload.

The test plan is local to the operator. `locker up` never injects faults. The two policy switches also work independently on a deployed native fleet.

```toml
[cluster.storage_policy]
replicas = 3
warm_standbys = 2
adaptive_failover = true
failover_ms = 600
predictive_standbys = true
write_retry_ms = 9000

[cluster.chaos]
scenarios = ["jitter", "leader_writer", "partition", "cascade"]
load_seconds = 5
max_failover_ms = 1000
probe_file = "pulse"
```

### How Locker decides

- **Peer expiry.** Both new switches default to false. With `adaptive_failover` enabled, fresh single-use echoes arrive over independent authenticated streams. Each receiver learns the spacing of accepted reports plus their round-trip age. After twelve samples, it takes the larger of three times the moving mean plus five times the absolute deviation and twice a decaying peak. The result stays between half of `failover_ms` (at least 300 ms) and the configured maximum. The example uses 300–600 ms. Silence alone never extends the deadline. Raft ticks remain tied to the configured maximum.
- **Standby placement.** With `predictive_standbys` enabled, the leader ranks feasible candidates by recent link disruption, projected disk headroom and existing repair or integrity problems. A gap or echo age of three reporting periods flags a peer for five seconds. The disk forecast uses the smoothed decline in usable MiB per second, including any configured capacity budget. A projected crossing of the free-space floor within 30 seconds lowers priority. This is a short-term trend estimate. A burst or another application on the same disk can influence it.
- **Ownership.** A change in risk can move a waiting supervisor. Only a committed Raft assignment can give it a writable mount. Existing capacity, labels, disk-pressure exclusions and quorum rules still apply. At equal risk Locker preserves its configured storage order. During recovery, health and preparation take precedence over the risk tie-breaker. See [warm standby writers](storage-standby.md).
- **Observability.** In `locker volume status --json` look at `failure_detection` per voter for `expiry_ms`, timing samples and instability. A risk of 1 indicates recent link trouble, 2 low projected space and 4 repair or integrity trouble. Values add together. The leader has no network samples for itself. Compare `standby_plan` with `warm_standbys` under the volume to distinguish the preferred nodes from prepared supervisors.

### What counts as a pass

The local harness expects five voters, three copies, two warm standbys and one isolated writer with one named volume, no published ports, no egress and no external project files. Choose 1–12 scenarios. Each starts with 1–60 seconds of load and requires version progress at every one-second sample without an unplanned writer change.

| Scenario | Injected fault and checks |
|---|---|
| `jitter` | Briefly hold traffic to a standby. Require a wider deadline, a new standby, continued writes and subsequent timeout contraction while the leader and writer stay put. Requires both switches and at least 500 ms configured expiry. |
| `writer` | Kill the current writer and require a warm replacement. |
| `leader_writer` | Stop the leader and writer in succession without waiting for an election. They must be different voters. |
| `partition` | Hold inbound requests to the writer on existing and new connections while its separate outbound connections remain available. Resume traffic after takeover. |
| `cascade` | Kill the writer and then its ready replacement while the original is still absent. Check each handoff separately. |

Every failure must advance the writer epoch, promote a warm supervisor and produce new volume versions. Each trial ends with all five voters online, three verified replicas, two standbys and the replacement still in place. A timing miss produces a nonzero exit and a report with `passed = false`. Setup, integrity or convergence failures stop the drill with a diagnostic. Logs go to stderr.

The optional `probe_file` points to a root-level file written by the example. Each 4 KiB page starts with `LKPULSE1` and five little-endian 64-bit integers holding the counter, previous acknowledgement time, first acknowledgement time on this launch, first sequence on this launch and last recorded acknowledgement on the prior launch. The final 32 bytes are the SHA-256 of the preceding bytes. Locker reads the committed page through the storage API and checks the checksum and sequence at handoff. The application also reads back every write.

`failover_ms` in a handoff measures the fault marker to the successor's first successful `pwrite` using one shared Linux monotonic clock. The previous writer can continue briefly during a one-way fault. `ack_gap_ms` covers the gap between recorded acknowledgements and includes one extra write interval. `observed_ready_ms` includes status polling. Without a probe file the timing target applies to observed readiness and version progress. This fallback cannot measure the application's first acknowledgement.

## Measured on one WSL2 host

[Raw reports](storage-chaos.json) contain the CLI output from each run. These Linux x86-64 release tests used five real voter processes, loopback mTLS, a FUSE mount, a shared image cache and one host clock. The Windows host also ran builds during some trials. Independent-host latency, power loss and sustained network jitter remain unmeasured.

The preview ran all four scenarios twice with a one-second threshold. Each column gives the load interval before each scenario. The cascade includes two separate takeovers while the first voter remains offline.

| Fault | 5 s load, first write | 20 s load, first write | 20 s load, ready observed |
|---|---:|---:|---:|
| Leader and writer | 587.9 ms | 604.6 ms | 693.8 ms |
| One-way partition | 345.5 ms | 334.3 ms | 526.9 ms |
| Cascade, first stop | 269.5 ms | 330.0 ms | 444.3 ms |
| Cascade, second stop | 325.4 ms | 344.8 ms | 398.2 ms |

The eight load windows measured 196–257 successful 4 KiB writes per second including readback. The last counters across the two independent preview runs totaled 27,821. In the longer jitter drill, holding traffic to cedar for 200 ms changed the observed expiry from 300 to 468 ms and back to 300 ms. Standbys changed from cedar and dune to atlas and dune with no writer change. Every scenario recovered three verified owners and two prepared supervisors.

For a negative control, we changed the plan to one `writer` fault, two seconds of load and a 100 ms target. The first write took 377.7 ms, the report marked the run failed and the process exited with status 1. The cluster still recovered.

The report also preserves two earlier runs before the disk forecast used KiB/s internally. Those eight handoffs met the one-second write target. In the slowest case, the partitioned writer was also the leader. Writes resumed at 954.5 ms and the first ready status arrived at 1,005.3 ms. The timing budget covers the first completed write in this example. It does not bound health polling, full repair or all future elections.

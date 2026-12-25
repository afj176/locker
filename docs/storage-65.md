# Phase 6.5 · Storage measurements

This page preserves the original Phase 6.5 results. Use the [current storage guide](storage-engine.md) for setup and [Phase 6.6 comparison](storage-performance.md) for the new physical-drive runs.

## Linux verification

A Linux FUSE workload ran under three separate unprivileged node processes in one disposable WSL2 distro. A sparse write crossed 1 GiB. The operator exported three successive versions on a three-second schedule. With the first version snapshotted, the collector removed the intermediate data from every node and kept the current version. Restoring the scheduled intermediate backup brought back the exact bytes on both owners. Changing the factor from two to three copied all five referenced blocks to Cedar. Reducing it to two removed Cedar's surplus after catch-up. After restarting from persistent state, pausing Birch caused Cedar to copy the protected set. Resuming Birch brought the fleet back to two copies.

## Physical storage measurements

Two separate WD PC SN8000S NVMe SSDs on one Windows host held the three voter directories. Atlas and Cedar used D: on disk 1, Birch used C: on disk 0. The release-mode harness used the actual TLS transport, storage protocol, immutable file writes, syncs, Raft and checkpoints. It simulated worker readiness and issued writes directly through Locker's storage protocol. This excludes application, container startup, HTTP and FUSE latency. The Linux workload above was a separate functional test. These are buffered filesystem measurements on a single host. They do not simulate independent power failures or a physical network.

### Matched small writes

The Phase 6.4 reference and Phase 6.5 used the same 128 MiB `block-bench` workload and three voters with default majority acknowledgement. Each phase ran three trials per input type in alternating order. A trial filled 1 MiB in eight 128 KiB mutations, then overwrote the same 4 KiB region with new random bytes twenty times. Each metric is the median of the three per-trial values. Within a trial, p95 uses the 19th sorted sample. The writer was Atlas. Leaders varied with elections. The [raw measurements](storage-measurements.json) include each election, elapsed time, checksum and file length total. These numbers cannot be compared directly with the HTTP timings in Phase 6.4.

| Initial content | Phase | 1 MiB fill | Patch median | Patch p95 | Stored bytes per voter |
| --- | --- | ---: | ---: | ---: | ---: |
| Random | 6.4 | 259.38 ms | 5.57 ms | 6.25 ms | 1,130,496 |
| Random | 6.5 | 254.44 ms | 6.32 ms | 6.89 ms | 1,130,496 |
| Repeated pattern with unique page numbers | 6.4 | 230.39 ms | 5.45 ms | 5.78 ms | 1,130,496 |
| Repeated pattern with unique page numbers | 6.5 | 378.23 ms | 5.52 ms | 5.77 ms | 93,345 |

The compressible case used 91.7% fewer encoded bytes after the overwrites. Its initial fill took 64% longer. The random fill was within 2% of the earlier result, while median patch latency rose 13.5%. The small sample and changing election results limit what we can conclude. For latency-sensitive data, compare `compression = false` on the actual workload. The stored lengths include the old random pages before the five-minute collection interval. A small compressed block still occupies filesystem allocation units.

### Dense gigabyte volumes

For the large runs, Storage Lab reserved 2 GiB and required two copies. Each run wrote a full 1 GiB through 8,192 acknowledged 128 KiB writes. All 16,384 extents were distinct. The harness timed the mutations and excluded input generation and final verification. It then reread every extent in order on both drives, decompressed where needed and compared SHA-256 against the original input. Cedar held the journal and zero payload files. The compressible input uses repeating bytes with a distinct sequence number every 4 KiB. It is a synthetic stress case. The random run is the better guide for high-entropy data.

| 1 GiB input | Acknowledged write time | MiB/s | Encoded bytes per copy |
|---|---:|---:|---:|
| Random | 62.25 s | 16.45 | 1,073,741,824 |
| Repeated pattern | 65.92 s | 15.53 | 6,278,182 |

These are single dense runs on the final test harness. Each used two storage owners on separate drives. The small-write runs used all three voters. The two tests answer different questions. For a latency comparison, use the same settings and input on both builds.

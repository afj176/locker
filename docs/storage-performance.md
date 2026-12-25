# Phase 6.6 · Replicated writes

Random writes reached **143.7 MiB/s** across two NVMe drives, the median of three trials. The Phase 6.5 baseline measured 16.6 MiB/s. With 4 KiB blocks, **97.8% of 2,048 small writes** finished in under 2 ms. The 95th percentile was 1.66 ms. The 64 KiB block run reached 2.13 ms at the same percentile. These are measured latencies, with no guarantee for any single write.

[Storage configuration and recovery](storage-engine.md) · [Raw trials, checksums and latencies](storage-performance.json) · [Earlier Phase 6.5 report](storage-65.md)

## What the numbers cover

Three Raft voters ran on one Windows host using separate state directories. Atlas and Cedar were on D (disk 1). Birch was on C (disk 0). Both physical drives were WD PC SN8000S NVMe SSDs. The release harness read `locker.toml`, simulated worker readiness and used Locker's real TLS connections over loopback, replicated block storage, syncs, Raft and checkpoints. No Docker engine was involved.

The timer covers storage calls through acknowledgement. Rates divide logical input MiB by the sum of those timings. Input generation, election, final verification, application overhead, HTTP and the Linux FUSE mount are outside the timer. This measures buffered filesystem writes with syncs. It does not measure direct device bandwidth, a multi-machine network, or power-loss behavior. The leader could differ between runs. The [Linux upgrade test](storage-engine.md#phase-66-upgrade-and-recovery-checks) exercised the mount separately.

### Bulk writes

Storage Lab reserved 2 GiB. Each trial filled 1 GiB with 16,384 distinct 64 KiB blocks. Both Atlas and Birch had to confirm each batch before the metadata commit. Cedar held the journal and no payload. Every owner’s ordered bytes matched the input SHA-256. Phase 6.6 reopened the journal and rebuilt the pack index for verification.

| Logical input | Phase 6.5 | Phase 6.6 | Requests per GiB in 6.6 |
|---|---:|---:|---:|
| Random, matched 128 KiB | 16.6 MiB/s | 77.4 MiB/s | 8,192 |
| Random, default batch for each version | 16.6 MiB/s | 143.7 MiB/s | 1,024 |
| Repeating pattern with a unique counter every 4 KiB | 16.1 MiB/s | 243.9 MiB/s | 1,024 |

Phase 6.5 used 128 KiB requests. Both random rows use the same baseline. The three 1 GiB trials with 1 MiB requests reached 147.7, 143.7 and 116.4 MiB/s. The table uses the median. Each other bulk result is one run. The matched setting shows the gain before increasing the request size. The extra gain depends on actually issuing larger writes.

With random input, each new replica used 69 pack files totaling 1,074,642,944 bytes including 55 bytes of header per extent. The prior layout used 16,384 individual files totaling 1,073,741,824 bytes. On the synthetic pattern LZ4 and pack headers used 6,528,248 bytes per replica, up 4.0% from 6,278,182 with DEFLATE. The compressed input was identical across phases. File lengths exclude allocation overhead and the separate Raft journal.

### Individual 4 KiB overwrites

Each trial filled a 1 MiB file, then wrote fresh random bytes to the same aligned 4 KiB region at offset 20 KiB. Each request waited for the previous acknowledgement. The first two rows pool three 20-write trials per phase using identical 128 KiB fills. The longer trials use the default fill size for each version. Both 6.6 long runs crossed four checkpoint intervals. All percentiles use nearest rank. The median averages the two middle samples.

| Version and block size | Median | p95 | p99 | Maximum | Below 2 ms |
|---|---:|---:|---:|---:|---:|
| 6.5 · 4 KiB, matched | 6.38 ms | 7.20 ms | 10.70 ms | 10.70 ms | 0 / 60 |
| 6.6 · 4 KiB, matched | 1.27 ms | 1.51 ms | 1.82 ms | 1.82 ms | 60 / 60 |
| 6.5 · 4 KiB | 5.58 ms | 7.57 ms | 9.19 ms | 17.16 ms | 0 / 2,048 |
| 6.6 · 4 KiB | 1.32 ms | 1.66 ms | 2.64 ms | 55.02 ms | 2,002 / 2,048 |
| 6.5 · 64 KiB | 5.69 ms | 7.47 ms | 10.33 ms | 17.20 ms | 0 / 2,048 |
| 6.6 · 64 KiB | 1.70 ms | 2.13 ms | 3.01 ms | 10.14 ms | 1,861 / 2,048 |

One 4 KiB sample took 55.02 ms, longer than the worst Phase 6.5 sample. The test records elapsed time only, so the cause of that outlier is unknown.

Block Bench reserves 128 MiB and uses the default three-voter fan-out with majority acknowledgement. All three copies verified. Storage Lab uses two required copies and 64 KiB blocks. A partial write there reads and merges the original block and replicates up to 64 KiB. Both the geometry and the replication policy differ. Compare versions within a pair.

Use a small volume for latency-sensitive records when capacity allows. Large sequential applications benefit most when they issue 1 MiB writes. The mount negotiates a maximum and never waits for unrelated small writes to accumulate. A client issuing 128 KiB at a time should use the matched result as its reference.

## Reproduce the storage benchmark

From a source checkout, run the [disk harness](../scripts/measure-storage.ps1) in PowerShell. The test reads a native three-node `locker.toml` with Atlas, Birch, Cedar and `scratch`. It substitutes ephemeral loopback addresses and creates isolated directories. No existing fleet, Docker daemon or image pull is needed. Place the checkout and system temporary directory on separate physical disks and allow several GiB of free space. The harness prints both paths.

```powershell
./scripts/measure-storage.ps1 -MiB 1024
./scripts/measure-storage.ps1 -MiB 1024 -Compressible
./scripts/measure-storage.ps1 -File ./examples/block-bench/locker.toml -Patches 2048
./scripts/measure-storage.ps1 -File ./examples/storage-lab/locker.toml -Patches 2048
```

For the 128 KiB control, copy the Storage Lab file and set `batch_kib = 128` under `[cluster.storage_policy]`. Use `-File` to select the copy. To match the short latency trials, add that table and setting to a copy of Block Bench and use `-Patches 20`. Phase 6.5 used its original files with 128 KiB requests fixed in the harness. Omit `batch_kib` and `-Patches` on the old version.

Each run returns JSON. Compute logical MiB/s as `1000 * mib / fill_ms`. Only the 1 MiB run performs overwrites. Its `patch_ms` values are individual acknowledgement times in milliseconds. The test fails on a missing acknowledgement or mismatched digest.

The reference was taken from the Phase 6.5 workspace before the implementation changes. For the two extended 6.5 latency runs only, the test loop and percentile indices were adjusted from 20 samples to 2,048. All production code stayed unchanged for those runs.

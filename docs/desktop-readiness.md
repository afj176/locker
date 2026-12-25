# Desktop readiness · Phase 7.10

[Desktop 0.2.11](https://github.com/afj176/locker/releases/tag/v0.2.11) is the public preview. It ships [7.8 volume recovery](desktop-storage.md). [7.9 traffic controls](desktop-traffic.md) and 7.10 are development work. The development build still reports 0.2.11. Use matching builds of Desktop, the CLI and all voters from the same checkout when trying Traffic.

## What changed

- Desktop waits for the next scheduled backup or runtime update. It checks at least once a minute for externally changed schedules on saved profiles. Editing schedules or connections in this window invalidates the deadline immediately. An active job gets a two-second check. The oldest due backup runs first, after any due runtime maintenance. Desktop needs to be running, including in the tray.
- If a gateway cannot bind, Desktop reports the final error. Release the conflicting port or change the deployment, then retry. If the cluster is disconnected, choose **All remotes → Stop here** and confirm the project name. This closes only the gateway started in this Desktop process.
- The packaging check can build and inspect all five GUI targets without creating installers, signing, or publishing. It checks the CPU, embedded version and UI assets. Linux checks include the loader and GTK/WebKit libraries. Mac checks include framework dependencies and the presence of an ARM signature.

## Repeat the checks

On the Windows build machine with the [packaging toolchain](desktop-install.md), matching Locker development guest and a cached `alpine:3.22`, run from the repository root in PowerShell 7.4 or newer.

```powershell
./scripts/test-desktop-readiness.ps1 -CheckTargets -TestGuest
```

Omit `-CheckTargets` to skip cross-compilation. Omit `-TestGuest` to skip the three additional Desktop project tests. Standard workspace integration tests still need WSL and free test ports. The command builds the development GUI and CLI under `target/locker-desktop`. It leaves the installed Desktop and its release channel alone.

Run the [traffic exercise](desktop-traffic.md#local-exercise) separately. It requires disposable credentials and changes a live test cluster. Avoid running all ignored tests together because some operate on remote resources.

## Evidence from this checkout

The readiness run passed 123 workspace tests, 15 Desktop tests and 25 JavaScript tests. Three opt-in Desktop project tests, the timing sample and the separate live traffic exercise also passed. Other opt-in suites were excluded.

| Area | Result | Scope |
| --- | --- | --- |
| Released 7.8 | Windows updated automatically from 0.2.10 to 0.2.11. The worker retained its process ID. A Debian 12 x64 test upgraded, rejected tampering and downgrade, and kept a volume marker on uninstall. | Windows x64 and a disposable WSL2 filesystem on one computer. |
| Traffic | 20 baseline responses from blue, then 15 blue and 5 green at 25%, then 20 blue after rollback. One request passed and four returned HTTP 429 under the limit. The HTTPS client verified a new certificate after rotation. | Three voter processes in one guest and one local Desktop gateway. Local certificate authority. |
| Recovery | An occupied HTTP port produced a diagnostic. The same operator retried successfully once the port was available. A stale stop request was rejected and the connection list could stop the gateway without contacting the leader. | Loopback on the development host. |
| Idle scheduling | A full scan every 60 seconds instead of every five seconds means 1 instead of 12 scans per idle minute. Two runs with 32 synthetic profiles measured median full scans of 1.64 and 4.18 ms. Each run timed 21 scans. | Filesystem microbenchmark. This measures schedule work only. Total app CPU, battery use and visible monitoring refreshes were outside the benchmark. |
| Platform checks | Windows x64, Linux x64/ARM64 and macOS Intel/Apple silicon passed GUI binary checks. Debian 12 x64 resolved the Linux GUI dependencies and ran the CLI. | The cross-build host lacks Xcode and emitted SDK discovery warnings. Binary checks alone cannot verify a native launch, trust prompts or successful updates. |

## Open work

Three Desktop follow-ups and three cluster follow-ups remain. These are proposed work items with acceptance criteria. No further numbered phase is scheduled.

| Order | Work | Completion test |
| --- | --- | --- |
| D1 | Prepare a combined 7.9 and 7.10 preview | Give the release a distinct version. Build fresh packages, verify the signed manifest and every payload, exercise the 0.2.11 upgrade in a staged channel with a running workload, and check mixed-version behavior before and after rolling the voters. Confirm the site and update feed agree after publication. |
| D2 | Run the native platform matrix | On Intel Mac, Apple silicon and Linux ARM64, install from scratch, launch, open and apply a project, close to the tray or menu bar, reopen, update and uninstall with preserved data. Repeat on Windows and Linux x64 for the release candidate. Record OS versions and results for each build. |
| D3 | Add OS publisher trust when credentials are available | Sign and timestamp the Windows binaries, verify the publisher on a clean account, then sign, notarize and staple the Mac app on a credentialed Mac. Check Gatekeeper and the Locker manifest independently. |
| C1 | Support a global service in `locker.toml` | Preview and run exactly one replica per eligible node. Test join, drain, failure, rejoin, constraint changes and a rolling update without duplicates. |
| C2 | Exercise public DNS and ACME | On a dedicated test hostname, verify staging issuance, shared certificate delivery, renewal and gateway failover from an external client. Keep the documentation domain separate. |
| C3 | Repeat the physical storage and failure drills when machines are available | Use at least three independently powered Linux hosts and disks. Compare throughput and p50/p95/p99 write latency at rest and during rebuilds. Record failover gaps, confirm acknowledged writes survive, and check replica convergence after partition repair. |

D1 can start on the current host. Run D2 when the other platforms are available. D3 depends on publisher credentials. C1 is the next cluster change that can be developed locally. C2 and C3 require a separate test endpoint and independent machines respectively.

# Desktop readiness · Phase 7.10

[Desktop 0.2.12](https://github.com/afj176/locker/releases/tag/v0.2.12) combines [7.9 traffic controls](desktop-traffic.md) and 7.10. Use the bundled CLI and update all voters before opening Traffic.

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
| Rolling upgrade | Three voters started on 0.2.11. The operator could read the cluster during sequential replacements. Traffic was unavailable with an older leader and worked after all three upgrades. The old operator still read the dashboard. | Loopback WSL2. A replica briefly reported pending during leader restart. This drill did not measure request continuity. |
| Traffic | 20 baseline responses from blue, then 15 blue and 5 green at 25%, then 20 blue after rollback. One request passed and four returned HTTP 429 under the limit. The HTTPS client verified a new certificate after rotation. | Three voter processes in one guest and one local Desktop gateway. Local certificate authority. |
| Recovery | An occupied HTTP port produced a diagnostic. The same operator retried successfully once the port was available. A stale stop request was rejected and the connection list could stop the gateway without contacting the leader. | Loopback on the development host. |
| Idle scheduling | A full scan every 60 seconds instead of every five seconds means 1 instead of 12 scans per idle minute. Two runs with 32 synthetic profiles measured median full scans of 1.64 and 4.18 ms. Each run timed 21 scans. | Filesystem microbenchmark. This measures schedule work only. Total app CPU, battery use and visible monitoring refreshes were outside the benchmark. |
| Platform checks | Windows x64, Linux x64/ARM64 and macOS Intel/Apple silicon passed GUI binary checks. Debian 12 x64 resolved the Linux GUI dependencies and ran the CLI. | The cross-build host lacks Xcode and emitted SDK discovery warnings. Binary checks alone cannot verify a native launch, trust prompts or successful updates. |

## Open work

The combined 7.9 and 7.10 release shipped as 0.2.12. [Global services](global-services.md) shipped in 0.2.13. A four-voter loopback drill on one WSL2 host verified join, loss and rejoin, label filtering, rollout, rollback and drain.

Two Desktop follow-ups and two cluster follow-ups remain. These are proposed work items with acceptance criteria. No further numbered phase is scheduled.

| Order | Work | Completion test |
| --- | --- | --- |
| D2 | Run the native platform matrix | On Intel Mac, Apple silicon and Linux ARM64, install from scratch, launch, open and apply a project, close to the tray or menu bar, reopen, update and uninstall with preserved data. Repeat on Windows and Linux x64 for the release candidate. Record OS versions and results for each build. |
| D3 | Add OS publisher trust when credentials are available | Sign and timestamp the Windows binaries, verify the publisher on a clean account, then sign, notarize and staple the Mac app on a credentialed Mac. Check Gatekeeper and the Locker manifest independently. |
| C2 | [Public DNS and ACME](public-acme.md) | The documentation DNS and HTTPS checks passed. A local ACME authority verified HTTP-01, renewal after issuer loss and restart with the CA offline. A dedicated hostname and approval are still needed for external staging issuance, failover and renewal. |
| C3 | Repeat the physical storage and failure drills when machines are available | Use at least three independently powered Linux hosts and disks. Compare throughput and p50/p95/p99 write latency at rest and during rebuilds. Record failover gaps, confirm acknowledged writes survive, and check replica convergence after partition repair. |

During the December 25 follow-up, `live_probes_cover_new_commits_during_a_full_scan` twice reported two of three verified owners during concurrent test/build activity. Birch reported index 9 of 14 in debug and 376 of 380 in release. Both samples reported zero faults. Three isolated tests, a two-thread suite and the separate full debug and release reruns passed. Keep this intermittent verification lag in the C3 investigation. The samples alone do not distinguish stale reporting from a replica falling behind.

Run D2 when the other platforms are available. D3 depends on publisher credentials. C2 and C3 require a separate test endpoint and independent machines respectively.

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

## Apple silicon installation test

On 25 December 2026, a Mac mini (Macmini9,1, 8 GiB) running macOS 27.0.1 (26A434) ran the published ARM64 packages. Lima 2.3.2 started the pinned Debian 13 ARM64 image with Apple virtualization (`vz`), two CPUs and 2 GiB of guest memory.

| Check | Observed result |
| --- | --- |
| Download integrity | OpenSSL verified the detached Locker signatures for Desktop 0.2.12 and 0.2.13 with the repository key. Appending bytes to a copy of 0.2.13 produced `Installer checksum mismatch`. |
| Fresh Desktop 0.2.12 | Installed into an empty temporary home. WebKit showed the local runtime connected. Opened the [volume test project](../packaging/preserve/locker.toml) from a path containing spaces, reviewed the plan and started it in Desktop. The Mac fetched the generated marker from `http://127.0.0.1:18092/`. |
| Upgrade to 0.2.13 | With daily updates disabled for this test, `locker update --check` found 0.2.13 on GitHub. `locker update` switched both launchers. The web worker retained PID 1570, zero restarts and the same HTTP response. Settings prompted for a relaunch. The new window showed 0.2.13 and the running project. The 0.2.12 installer refused to downgrade. |
| Live removal and reinstall | After **Quit Locker**, `locker uninstall` removed the app link, CLI link and receipt. The project history remained and HTTP still returned the same bytes. Reinstalling 0.2.13 found the original worker. After `down` and `up --pull never`, a new worker served the same named-volume marker. Uninstall with the guest stopped retained its disk. |
| Fresh Desktop 0.2.13 | Ran the installer without arguments in the login account. The window showed **Local runtime Connected**. After **Quit Locker**, opening `~/Applications/Locker Desktop.app` in Finder connected again. Closing the window kept Desktop running with a menu bar icon. Reopening from Finder restored the connected window. Settings showed 0.2.13. |
| Apple trust | Both downloaded installers ran from the shell. The bundles had ad hoc signatures. `spctl --assess --type execute` failed on both with “code has no resources but signature indicates they must be present”. These results describe the published downloads. See the signed copies below. |

For a Finder test, install and open Desktop in the same login account. During the isolated run, launching with a different home from the installation showed “Place the Locker CLI alongside Locker Desktop.” A later automation attempt referenced the deleted temporary 0.2.12 bundle and Finder reported “The file can’t be found.” Neither alert recurred when opening the installed 0.2.13 launcher directly in Finder.

### Developer ID retest

On the same Mac, Apple accepted a single notarization submission containing locally signed copies of the verified Desktop 0.2.13 app and bundled CLI for each Mac architecture. The notary log reported no issues. Both apps passed `xcrun stapler validate`, `syspolicy_check distribution` and `spctl --assess --type execute -vv` with source `Notarized Developer ID`. Both CLIs passed `codesign --verify --strict --check-notarization`. The ARM64 CLI reported 0.2.13.

The initial distribution check also found missing executable bits after extraction under `umask 077`. The signing and installation scripts now restore mode 0755 on the two binaries within the private directory. A local round trip through the Mac repackaging code and installer extraction steps preserved the signed bytes and tickets. Both architectures passed the same checks again.

Those local checks left the 0.2.13 downloads unchanged.

### Published signing checks

The [0.2.15 release](https://github.com/afj176/locker/releases/tag/v0.2.15) introduced timestamped Authenticode signatures for the Windows installer, Desktop app and bundled CLI. A Windows installation updated automatically from 0.2.14. Both installed executables matched the signed build and passed signature and timestamp checks.

The [hosted build](https://github.com/afj176/locker/actions/runs/51874184410) verified Developer ID signatures and Apple notarization for both Mac architectures. Both apps passed Gatekeeper, and the final packages preserved the signed executables and stapled tickets. This check did not involve a browser download on a clean Mac.

## Open work

The combined 7.9 and 7.10 release shipped as 0.2.12. [Global services](global-services.md) shipped in 0.2.13. A four-voter loopback drill on one WSL2 host verified join, loss and rejoin, label filtering, rollout, rollback and drain.

Two Desktop follow-ups and two cluster follow-ups remain. These are proposed work items with acceptance criteria. No further numbered phase is scheduled.

| Order | Work | Completion test |
| --- | --- | --- |
| D2 | Finish the native platform matrix | On Intel Mac and Linux ARM64, install from scratch, launch, open and apply a project, close to the tray or menu bar, reopen, update and uninstall with preserved data. Repeat on Apple silicon, Windows and Linux x64 for the release candidate. Record OS versions and results for each build. |
| D3 | Check browser downloads on clean systems | Verify the signed Windows installer on a clean account. Install each Mac build from a browser download and check the Gatekeeper assessment with the quarantine attribute present. Record any prompts. |
| C2 | [Public DNS and ACME](public-acme.md) | The documentation DNS and HTTPS checks passed. A local ACME authority verified HTTP-01, renewal after issuer loss and restart with the CA offline. A dedicated hostname and approval are still needed for external staging issuance, failover and renewal. |
| C3 | Repeat the physical storage and failure drills when machines are available | Use at least three independently powered Linux hosts and disks. Compare throughput and p50/p95/p99 write latency at rest and during rebuilds. Record failover gaps, confirm acknowledged writes survive, and check replica convergence after partition repair. |

The [verification lag regression](storage-resilience.md#late-writes-during-a-scrub) reproduced the two-of-three reports during concurrent testing. A spare could win the write while the preferred owner missed subsequent pages and failed to recognize late arrivals. The fix in [0.2.14](https://github.com/afj176/locker/releases/tag/v0.2.14) preserves the copy requirement and checks late arrivals against their original digests. Include the sustained verification drill in C3 on independent hosts.

Run D2 when the other platforms are available. C2 and C3 require a separate test endpoint and independent machines respectively.

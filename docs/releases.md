# Signed releases and maintenance

Locker ships the Rust CLI and its own Linux runtime for [Windows, Linux and macOS](quickstart.md). [GitHub Releases](https://github.com/afj176/locker/releases) is the stable channel. The public source tree contains the verification keys. The original private key stays in the Windows account that created it. [Desktop key migration](github-releases.md#one-time-transition-from-the-windows-key) describes the separately pinned cloud key and the legacy update path.

For label-driven Desktop releases, see [GitHub Actions setup and signing key migration](github-releases.md).

## Updates

For the [Desktop preview](desktop-install.md), `locker install --desktop` selects a separate signed manifest. Subsequent updates keep the GUI, CLI and runtime together. Existing clients check [locker-desktop-release.json](https://github.com/afj176/locker/releases/latest/download/locker-desktop-release.json). After migration this URL serves the transition release, and upgraded clients use `locker-desktop-v2.json`. The Desktop manifest includes both Linux node packages for [remote maintenance](desktop-maintenance.md). The v0.2.16 Desktop release carries the unchanged signed v0.2.2 standalone CLI manifest so existing CLI users stay on their own release.

```sh
locker update --status
locker update --check
locker update
locker update --auto off
locker update --auto on
```

The first command reports the version, channel, automatic setting and last result. A check verifies metadata without applying changes. A manual update verifies the release and installs it immediately. Disabling automatic updates leaves manual updates available. To skip background checks for a single invocation, set `LOCKER_NO_UPDATE=1`.

Automatic checks default to once per day, triggered by `up`, `ps`, `inspect` or `images`. Desktop also checks when opened and periodically while running. Enabling automatic updates schedules a check on the next eligible invocation. A detached child runs the check, backs off for an hour on failure and exits. There is no daemon or scheduled task. A failed background update is visible in `locker update --status`. An idle machine with no Locker processes performs no checks.

The new CLI takes effect on the next invocation. Active supervisors keep their own runtime binaries. Existing services keep their current PIDs and data. To move a running project to new runtime code, use `locker down` followed by `locker up` when you are ready for that project to restart. Plan downtime for this step. Locker does not silently restart applications to apply CLI upgrades.

## Uninstall and return

```sh
locker uninstall
```

This removes the installed CLI entry, its automatic updates and its unmodified generated welcome file. On Windows, it removes the user PATH entry only if Locker added it. On Unix, it leaves shell configuration alone. A local lock file and highest accepted version protect subsequent installations.

Running projects continue serving requests. Project definitions, active writable layers, named volumes, image caches and project logs are preserved. Reinstall to manage the same projects again. If you want them stopped first, run `locker down` for each. Stopping a project discards ephemeral writable layers. Use named volumes for durable files.

| Host | What remains |
|---|---|
| Windows | The `Locker-Runtime` WSL2 distribution and its data under `%LOCALAPPDATA%\Locker\package`. A live port helper can keep an old executable mapped. |
| Linux | State under `~/.local/share/locker`. Active supervisors may still need versioned runtime files. A later uninstall with no projects running can reclaim them. |
| macOS | The VM and its data under `~/.locker/lima`. Files used by a running VM remain available. |

There is no destructive purge option. Avoid deleting a WSL distribution or VM without backing up its data.

## Verification and trust

The [quickstart scripts](quickstart.md) pin a specific bootstrap executable for each OS and CPU. The bootstrap and updater use [ring’s RSA-PSS verifier](https://docs.rs/ring/latest/ring/signature/static.RSA_PSS_2048_8192_SHA256.html) and an embedded 3072-bit public key. Verify the [public DER key](../packaging/release-public.der) independently against its SHA-256 fingerprint.

```text
e7674201694e6922b4c10b2e3fedf5d479ce97aeaa79b5ad3f2912b8e69240d8
```

[Latest release metadata](https://github.com/afj176/locker/releases/latest/download/locker-release.json) contains a base64 payload and signature. Locker verifies the exact payload bytes before parsing the product identifier, version, expiry, and the byte count and SHA-256 for each file. It constructs a version-specific download URL using the local OS and CPU, rejects older versions and validates the installer before execution. The same checks apply to local channels. Release metadata normally expires after 180 days. Expiry or an unavailable channel leaves the current installation usable.

This manifest covers the standalone CLI. For the Desktop app and bundled CLI, see [publisher signatures and verification](desktop-install.md#verify-a-download). Trust the source of the initial command. Substituting both a bootstrap and the hash in an untrusted copy of the instructions defeats the initial pin. Raw `.run` and `.exe` packages are also available for offline installation. Verify those first using the manifest. Their built-in payload checks alone cannot establish publisher identity.

To audit all downloaded assets offline, use a trusted checkout, PowerShell 7.4+ and a folder containing the five bootstraps, five installers, `SHA256SUMS` and `locker-release.json`.

```powershell
.\scripts\verify-release.ps1 -Directory .\downloads
```

## Standalone CLI release process

Use [the packaging prerequisites](install.md#build-the-packages) on the signing workstation. Update the stable three-component workspace version and lockfile. Run the tests and review the source and asset list.

```powershell
.\scripts\package.ps1
python scripts/check-packages.py
python scripts/third-party.py
.\scripts\sign-release.ps1
.\scripts\verify-release.ps1 -Directory .\target\channel\download\v0.2.2
```

The signer uses the current Windows account’s non-exportable CNG key `Locker-release-v1`. It rejects mismatched public keys and previously staged versions. `scripts/new-release-key.ps1` is for the initial setup of a new trust root. The private key is tied to that Windows profile. Losing access requires a separately trusted bootstrap and key transition. Never replace the repository key to work around a signing failure.

Test a staged channel with `locker install --from /absolute/path/to/channel --install-only`. The channel contains `latest/download/locker-release.json` and `download/vX.Y.Z/`. Switch an installation back to GitHub with `locker update --from https://github.com/afj176/locker/releases`. HTTP feeds and arbitrary file URLs are rejected.

Before publishing, exercise two signed versions in a disposable account using [the Windows test](../scripts/test-release.ps1) or [the Linux test](../scripts/test-release.sh). Both preserve an HTTP worker and a random marker in a named volume through upgrade and uninstall. The Windows test also injects tampered metadata and an altered installer. Upload only the verified version directory to a matching GitHub tag, then test installation from the public channel. Keep older version URLs immutable so pinned bootstraps remain usable. See [third-party components](third-party.md).

## Phase 5.2 validation

The Windows x64 and Linux x64 lifecycle tests used two signed versions, 0.2.0 and 0.2.2, against an isolated local channel. Both servers kept their PIDs across the automatic update. HTTP remained available after CLI removal. Reinstallation connected to the running supervisor, and an offline restart returned the same randomly generated value from the named volume. Windows rejected a forged signature, a one-byte installer edit and an older signed manifest. Linux also rejected the older manifest.

The public build includes two Mac targets and Linux ARM64. They were cross-built and their release payloads inspected. The [Apple silicon Desktop run](desktop-readiness.md#apple-silicon-installation-test) verified a manual signed upgrade and live uninstall. The standalone CLI upgrade and Intel Mac lifecycle still need native testing. The Linux ARM64 runtime was previously exercised under full-system emulation.

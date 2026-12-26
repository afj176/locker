# Install Locker Desktop · Phase 7.10

Locker Desktop manages local projects, [remote Linux machines and native clusters](desktop-remotes.md). Each installer includes the app, the CLI and Locker’s own runtime. The window uses the system webview. You can close it while services continue to run.

**[Download Desktop 0.2.16](https://locker.wiki/#downloads)**

[Windows x64](https://github.com/afj176/locker/releases/download/v0.2.16/locker-desktop-windows-x86_64.exe) · [Mac Apple silicon](https://github.com/afj176/locker/releases/download/v0.2.16/locker-desktop-macos-aarch64.run) · [Mac Intel](https://github.com/afj176/locker/releases/download/v0.2.16/locker-desktop-macos-x86_64.run) · [Linux x64](https://github.com/afj176/locker/releases/download/v0.2.16/locker-desktop-linux-x86_64.run) · [Linux ARM64](https://github.com/afj176/locker/releases/download/v0.2.16/locker-desktop-linux-aarch64.run)

## Install and open

Use a trusted copy of the installer for your CPU. [Verify the signature](#verify-a-download) before running a standalone download. Run setup as your regular user. For macOS releases after 0.2.16, quit Locker Desktop, double-click the signed and notarized `.pkg` and follow Installer. Stay online during setup. Then choose **Go → Home → Applications** in Finder and open **Locker Desktop**. For 0.2.16 and earlier, run `sh` followed by the verified Mac `.run` filename in Terminal. Shell installers open the app by default and accept `--install-only` for unattended setup.

| Platform | Install | Open again |
| --- | --- | --- |
| Windows x64 | Double-click `locker-desktop-windows-x86_64.exe` | Start → Locker Desktop |
| Linux x64 | `sh ./locker-desktop-linux-x86_64.run` | Applications → Locker Desktop |
| Linux ARM64 | `sh ./locker-desktop-linux-aarch64.run` | Applications → Locker Desktop |
| Mac with Apple silicon | Double-click `locker-desktop-macos-aarch64.pkg` | `~/Applications/Locker Desktop.app` |
| Mac with Intel | Double-click `locker-desktop-macos-x86_64.pkg` | `~/Applications/Locker Desktop.app` |

Choose **Open project** to select one or more `.toml`, `.yaml` or `.yml` files. Review the plan before starting services. See [using Desktop](desktop.md) for projects, logs and local resources.

For [Terminal and Files](desktop.md#container-tools), start a project with a supervisor running version 0.2.7 or later. Upgrading Desktop keeps existing projects running. If an older project needs these tools, save any changes in its writable layers before using **Stop project** and starting it again from its file. Named volumes survive.

Open [Remotes → Runtime](desktop-maintenance.md) to install and update Locker on Linux hosts. Each connection has its own opt-in schedule. **Start nodes** can install missing packages when enrolling a cluster. [Manual node setup](native-fleet.md#1-prepare-three-nodes-and-an-operator) remains available.

- **Windows** uses WebView2 and a dedicated `Locker-Runtime` WSL2 distribution. Setup checks for WebView2 and can download the Microsoft bootstrapper, verifying the publisher before launch. Enabling WSL2 may require administrator approval and a restart. Repeat setup after a restart. Development builds use a separate distribution named `Locker`. A recent file can appear in both windows even though each distribution has its own projects and volumes.
- **Linux** needs a glibc desktop, GTK 3, WebKitGTK 4.1, working graphics drivers and unprivileged user namespaces. Debian 12 is the build baseline. On Debian 12, install missing webview libraries with `sudo apt install libgtk-3-0 libwebkit2gtk-4.1-0`. Run the installer without sudo. The launcher is `~/.local/bin/locker-desktop`.

On Ubuntu 24.04, `mapping uid: Operation not permitted` during installation can mean AppArmor restricts user namespaces. Ask your administrator to allow `userns` for the installed `locker-runtime-v1` executable under `~/.local/share/locker/releases/` using [Ubuntu’s guidance](https://documentation.ubuntu.com/release-notes/24.04/). Keep the system-wide protection enabled.
- **macOS** uses WebKit and a private Lima guest with Apple virtualization. The app targets macOS 12 or later. The host also needs to support the [pinned Lima version and guest configuration](install.md#macos). Setup downloads Lima and a pinned Debian image on first use. Host bind mounts are unavailable in this guest. See the [Apple silicon test results](desktop-readiness.md#apple-silicon-installation-test). Intel Mac testing remains open.

## Tray and menu bar

Close the window to keep Desktop in the notification area on Windows, the menu bar on macOS or the Linux system tray. Use **Open Locker** or the normal app launcher to restore it. A system without a tray host gets a minimized window. **Quit Locker** in the tray menu or Settings exits Desktop. Closing or quitting the app leaves running services alone.

## Updates and removal

**Settings → Daily updates** is enabled by default. Desktop checks whether an update is due on launch and hourly while idle. The CLI can also trigger a due check during `up`, `ps`, `images` or `inspect`. When due, a background process verifies the release and applies a newer bundle. Failed checks retry after an hour. There is no persistent update service. Quitting the app and leaving the CLI unused pauses checks.

**Update now** checks and installs immediately. Choose **Quit Locker** and start Desktop again to load a new version. Running projects keep their existing supervisors until you restart them. To check from a terminal, use the installed CLI at `%LOCALAPPDATA%\Locker\package\bin\locker.exe` or `~/.local/bin/locker`.

```sh
locker update --status
locker update --check
locker update
locker update --auto off
locker update --auto on
```

Fresh installs use [GitHub Releases](https://github.com/afj176/locker/releases). For a local preview installation, run `locker update --from https://github.com/afj176/locker/releases` to switch to GitHub. The standalone CLI and Desktop have separate signed manifests.

Locker checks for unused versions after activation and on Desktop startup. A checked-out project, named volume or cache is never a cleanup target. Locked programs and active runtime dependencies can stay until a later check. Run `locker update --cleanup` to retry local program cleanup without contacting GitHub. Guest runtime cleanup runs during upgrades.

Choose **Quit Locker** and run `locker uninstall` to remove the managed launchers, CLI and automatic updates. The [workloads, images, volumes and guest data](releases.md#uninstall-and-return) stay in place. Recent project paths are preserved. Stop projects explicitly before removal if you want to stop serving traffic.

## Verify a download

Locker signs each complete installer and the Desktop release manifest with RSA-PSS/SHA-256. Follow the [signing key transition](github-releases.md#one-time-transition-from-the-windows-key) for the key that applies to the version you are checking. The manifest binds each filename, byte length and digest to the product `locker-desktop-v1`, a stable version and an expiration. The CLI verifies the signed manifest, selects its own architecture and checks the downloaded bytes. It rejects a CLI-only manifest and downgrades. Starting with 0.2.10, the signed Desktop manifest also includes both Linux node archives. The detached `.sig` files are for independent verification of standalone installers.

Starting with 0.2.15, the Windows app, CLI and installer carry timestamped Authenticode signatures. Both Mac builds include the app and CLI, signed with Developer ID and notarized by Apple. The Mac app carries a stapled ticket. After 0.2.16 the Mac downloads also carry a timestamped Developer ID Installer signature and a stapled Apple notarization ticket. The `.pkg` runs the same per-user setup as the matching `.run` update. Existing installations continue to use the signed `.run` files for unattended updates. To check a package on a Mac, run `pkgutil --check-signature` and `spctl --assess --type install --verbose=2` with its path. Both formats also have Locker detached signatures in the release.

**Upgrading from 0.2.14 or earlier?** The first update installs 0.2.15, which trusts the new signing key for later releases. Wait for the next automatic check or run `locker update` again. If the running version in Settings is older than the installed version, choose **Quit Locker** and reopen the app. Your projects keep running.

From a trusted checkout, PowerShell 7.4 or later can check the entire version directory, including all installers and update bundles, the manifest and the checksum file. Add `-IncludeNodes` to check the two portable Linux archives and their detached signatures too.

```powershell
.\scripts\verify-desktop.ps1 -Directory .\target\desktop-channel\download\v0.2.16
```

For a single installer on Unix, use a trusted checkout of the matching release, Python 3.11+ and OpenSSL with the [trusted public key and fingerprint](releases.md#verification-and-trust). Set `file` to the package for your machine, with its matching `.sig` beside it. Expect `Verified OK`. The standalone check authenticates the bytes. Use the CLI for freshness and downgrade checks.

```sh
file=target/desktop-channel/download/v0.2.16/locker-desktop-linux-x86_64.run
python3 scripts/ci/release.py desktop-key 0.2.16 > locker-public.der
openssl rsa -RSAPublicKey_in -inform DER -in locker-public.der -pubout -out locker-public.pem
openssl dgst -sha256 -verify locker-public.pem -signature "$file.sig" \
  -sigopt rsa_padding_mode:pss -sigopt rsa_pss_saltlen:32 "$file"
```

## Build and sign

[GitHub Actions](github-releases.md) builds and signs production releases. The protected Apple and Windows jobs sign the native binaries before packaging. The protected Locker signing job uses Azure Key Vault to sign five desktop downloads, two Mac updater bundles, two Linux node archives and update manifest for versions after 0.2.15. The original Windows key remains available for legacy manifest renewal.

To build locally for inspection, use the [Windows packaging prerequisites](install.md#build-the-packages), install the Windows SDK resource compiler and keep both workspace versions and lockfiles in sync.

```powershell
rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu
.\scripts\package-desktop.ps1
```

### Local publisher checks

- For Windows, pass `-WindowsCertificate <thumbprint>` to `package-desktop.ps1` with a certificate available to [SignTool](https://learn.microsoft.com/en-us/dotnet/framework/tools/signtool-exe).
- For macOS, copy the two trusted, unsigned Desktop `.run` files to a Mac with Xcode and Python 3.9 or newer. Set `VERSION`, `DEVELOPER_ID_APPLICATION`, `DEVELOPER_ID_INSTALLER` and `NOTARY_PROFILE` to the release version, the respective identity names and the stored notarytool profile. Run `sh scripts/sign-desktop-macos.sh desktop-dist signed-apps`. It signs and notarizes both native executables, staples the app and builds a timestamped, notarized and stapled per-user `.pkg` for each CPU. Return both `.pkg` and both `.run` files from `signed-apps` to the builder. Repackage with `-ReuseRuntime -ReuseDesktop -SignedMacApps <signed-apps>` and any Windows signing option. See [Apple signing](github-releases.md#apple-signing).

For a Linux update regression test, use `sh scripts/test-desktop-update.sh /path/to/trusted/locker /old/channel /new/channel` as a regular user. The script works in a disposable home with two authentic signed releases and checks update failures, activation, rollback protection and removal.

## Phase 7.1 validation

All five 0.2.4 installers passed the package checks, manifest verification and an independent OpenSSL check of their detached signatures. The following tests used a local channel with real signed 0.2.3 and 0.2.4 builds.

| Target | Checks performed |
| --- | --- |
| Windows x64 | Per-user setup, Start menu launch, WSL2 isolation, review and apply, service controls, resource readings and logs. Starting Desktop with a due update upgraded the installation while the original window remained responsive. A running worker retained its PID and log output. The window prompted for a reopen, and the new window confirmed 0.2.4. The updater rejected an altered signature, a CLI-only manifest and a downgrade. |
| Linux x64 | A temporary Debian 12 filesystem under WSL2 with WSLg ran the GTK window and isolated containers. Tests covered opt-out, a forged signature, appended bytes, an equal-length edit, a failed background check, a retry after restoring the installer, automatic activation and rollback protection. Uninstall preserved a volume marker. Both apps passed **Update now** against the staged feed. |
| Mac with Apple silicon | [macOS 27.0.1](desktop-readiness.md#apple-silicon-installation-test) ran Desktop 0.2.12 and upgraded to 0.2.13 with a running HTTP service. The named volume survived uninstall, reinstall and a cached restart. The public preview failed Gatekeeper assessment. Both [locally notarized Mac builds](desktop-readiness.md#developer-id-retest) passed after repackaging. |
| Linux ARM64 and Intel Mac | Cross-built and inspected for CPU, libraries, version, bundled components and signatures. Native launch and update tests remain open. |

To repeat the Windows upgrade test, use a test account with an older Desktop release installed from this checkout’s staged feed and automatic updates enabled. Stage a newer version, then run `.\scripts\test-desktop-update.ps1 -Version 0.2.4` with the new version number. The test opens the app and starts and stops a unique Alpine worker without published ports.

## Phase 7.2 validation

Windows x64 and Debian 12 x64 under WSL2 both upgraded from 0.2.4 to 0.2.5. The previous Windows guest binaries were reclaimed after ownership and process checks. Linux removed the old app and retained a volume marker through uninstall. Windows kept the app running on close, restored the original window on relaunch and exited from Settings. Linux minimized to the taskbar without a tray host. Linux ARM64 and both Mac packages were cross-built and inspected. The later [Apple silicon run](desktop-readiness.md#apple-silicon-installation-test) covered Desktop 0.2.12 and 0.2.13.

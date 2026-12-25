# Locker Desktop · Phase 7

Locker Desktop manages local `locker.toml` projects. [Install the packaged preview](desktop-install.md) on Windows, Linux or macOS, or run the Windows development build below. It shares the bundled CLI's project model, image store, network and supervisor. Desktop can close while your services continue running. Opening a file reads the plan and current state. Starting a project requires a separate review and confirmation.

On Windows, packaged builds use `Locker-Runtime`. The development build uses `Locker`. They can remember the same file paths, but they have separate workloads, volumes and supervisors. Check published ports before starting a second copy of a project.

## Run from the checkout

Use PowerShell 7.2 or later on Windows x64 with Rust, the Linux musl target, WebView2 and the dedicated Locker WSL2 distribution. See [setup instructions](../README.md). If the distribution already exists, skip its initial import.

```powershell
./scripts/desktop.ps1 -Deploy -Demo
```

`-Deploy` builds and updates the Locker guest binaries. Existing projects keep their supervisors. `-Demo` prepares a separate copy of the counter example named `mailroom` on port 18468. Subsequent runs preserve your edits to that copy. Choose **Review & start** and **Start project** to run the Python server and Redis. Visit [the demo](http://127.0.0.1:18468/) or [check its Redis connection](http://127.0.0.1:18468/health).

After deployment, run `./scripts/desktop.ps1` or double-click `target/locker-desktop/locker-desktop.exe`. Keep the bundled `locker.exe` alongside it. To build without opening a window, use `-BuildOnly`. Close Desktop before replacing its executable.

```powershell
./scripts/desktop.ps1 -Project .\examples\welcome\locker.toml
```

## Use the window

Closing the window keeps Locker in the tray or menu bar. Use **Open Locker** to return, or **Quit Locker** to exit. Desktops without a tray minimize the window instead.

- **Settings** shows the installed version and the last update result. Packaged copies can turn **Daily updates** on or off and run **Update now**. Choose **Quit Locker** and open Desktop again to load an update. Running projects keep their supervisors.
- **Open locker.toml** or **Ctrl+O** opens the system file picker. The sidebar remembers up to 16 paths in your local profile. Selecting a project reads its file and looks up the runtime by project name. Two folders with the same project name address the same supervisor.
- **Review changes** lists affected services, reasons, layer disposal and volume changes. Edit the file in your usual editor. Desktop checks periodically and reads it again on review. Applying compares the manifest, plan and preview again. A changed review must be opened again. As with the CLI, files and build inputs can change before deployment, and the runtime resolves the final workload at apply time.
- **Services** shows the running instances, or the file's services for an inactive project. A published port opens its HTTP address in your default browser. The dots reveal the process, restarts, limits and filtered logs. Start, stop and restart operate on one instance. Stopping an instance parks it, preserving its port reservation and writable layer and suppressing automatic restarts. Starting it here resumes that slot. Applying the project can replace a parked instance to reconcile it with the file.
- **Volumes** lists mounted volumes, paths and access. **Stop project** releases ports and discards writable layers. Named volumes survive.
- **Resources** samples cgroup CPU time, memory and task counts. 100% CPU represents one logical core. CPU needs two samples and resets on a process change. A dash means no reading is available. Choose the refresh interval in **Settings**. Polling pauses while the document is hidden or a dialog is open.
- **Logs** or **Ctrl+L** collapses the drawer to one line. Drag the top handle or use the arrow keys on it, expand to full height, pause output, select an instance or search with **Ctrl+F**. Height and collapse state are saved locally. Timestamps are local observation times. Existing output can arrive in one batch. Paused or collapsed views skip log reads. Resuming picks up the available tail and can miss older output.

## How it fits together

The Rust shell uses Tao and Wry with the system webview. The build embeds the UI, fonts, icons and Pip. The desktop workspace has its own lockfile so the CLI and Linux runtime builds have no graphical dependencies. The UI has no development server, remote scripts or dependency on Docker Engine.

A worker serializes requests to a sibling CLI executable. The picker and startup argument select paths. The bridge restricts service controls and localhost links to the inspected project. The CLI reads bounded log tails outside the supervisor loop, up to 64 KiB per instance and 256 KiB per snapshot. The UI retains up to 1,600 recent lines in memory, truncates individual lines after 4,096 characters and shows the last 600 matches. Treat logs as potentially sensitive. Desktop does not save them to its project history.

```powershell
$locker = '.\target\locker-desktop\locker.exe'
& $locker inspect -p mailroom --logs
& $locker service restart web -p mailroom
& $locker service stop web -p mailroom
& $locker service start web -p mailroom
```

Inspect returns version 1 JSON with the project, active state, instance names, live process IDs, limits, cumulative CPU microseconds, memory bytes and task counts. The optional logs include byte offsets. It omits service environment values and launch commands.

Older supervisors can keep running after the guest tools are updated. Desktop flags them and labels live state unknown. When downtime is acceptable, use **Stop project**, review the current file and start again. Confirm the file and named volumes first. Desktop never restarts an older project just to enable inspection.

The preview targets local projects. Use the CLI for cluster operations and compatibility imports. See [Desktop distribution](desktop-install.md) for platform requirements and testing status.

## Verify

```powershell
./scripts/desktop.ps1 -BuildOnly
cargo test --locked --release -p locker-core
cargo test --manifest-path desktop/Cargo.toml --locked --release
cargo clippy --manifest-path desktop/Cargo.toml --locked --release --all-targets -- -D warnings
```

For an opt-in integration run, deploy the matching guest first and make `alpine:3.22` available. This test uses a unique project with no forwarded ports. It checks stale reviews, apply, live stats and logs, unchanged previews, a manual stop with an always-restart policy, start, restart and shutdown.

```powershell
$env:LOCKER_TEST_CLI = (Resolve-Path target/locker-desktop/locker.exe).Path
cargo test --manifest-path desktop/Cargo.toml --locked --release -- --include-ignored
```

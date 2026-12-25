# Locker Desktop · Phase 7.3

[Locker Desktop 0.2.6](desktop-install.md) manages local `locker.toml` and Docker Compose projects together. It uses Locker’s own CLI, image store, network and supervisor. Opening a file reads the plan and current state. Starting a project requires a separate review and confirmation. You can switch projects or close the window while services keep running.

On Windows, the packaged app uses `Locker-Runtime`. The development script builds a window titled **Locker Desktop · Development** using the `Locker` guest, with separate recents, webview and tray state. Workloads, volumes and supervisors stay in their respective guests. Check published ports before starting a second copy of a project.

## Run from the checkout

Use PowerShell 7.2 or later on Windows x64 with Rust, the Linux musl target, WebView2 and the dedicated Locker WSL2 distribution. See [setup instructions](../README.md). If the distribution already exists, skip its initial import.

```powershell
./scripts/desktop.ps1 -Deploy
```

`-Deploy` builds and updates the Locker guest binaries. Existing projects keep their supervisors. `-Demo` prepares a separate copy of the counter example named `mailroom` on port 18468. Subsequent runs preserve your edits to that copy. Choose **Review & start** and **Start project** to run the Python server and Redis. Visit [the demo](http://127.0.0.1:18468/) or [check its Redis connection](http://127.0.0.1:18468/health).

After deployment, run `./scripts/desktop.ps1` or double-click `target/locker-desktop/locker-desktop.exe`. Keep the bundled `locker.exe` alongside it. To build without opening a window, use `-BuildOnly`. Close Desktop before replacing its executable.

```powershell
./scripts/desktop.ps1 -Project .\examples\welcome\locker.toml
```

## Use the window

Closing the window keeps Locker in the tray or menu bar. Use **Open Locker** to return, or **Quit Locker** to exit. Desktops without a tray minimize the window instead.

- **Settings** shows the installed version and the last update result. Packaged copies can turn **Daily updates** on or off and run **Update now**. Choose **Quit Locker** and open Desktop again to load an update. Running projects keep their supervisors.
- **Open project** or **Ctrl+O** opens the system file picker. Select one or more `.toml`, `.yaml` or `.yml` files. The sidebar remembers up to 16 paths in your local profile. You can also pass files as launch arguments. Compose uses the same supported subset, relative paths, `.env`, service environment files and build rules as the CLI. Unsupported options produce errors. Desktop never rewrites the source file.
- **Review changes** lists affected services, reasons, layer disposal and volume changes. Edit the file in your usual editor. Desktop periodically checks for changes. Applying compares the manifest, resolved workload, plan and preview with the review. Changes to interpolated environment values can invalidate a review even when the YAML stays the same. The runtime resolves the final workload at apply time. Files and build inputs can still change before deployment.
- **Services** shows the running instances, or the file's services for an inactive project. A published port opens its HTTP address in your default browser. The dots reveal the process, restarts, limits and filtered logs. Start, stop and restart operate on one instance. Stopping an instance parks it, preserving its port reservation and writable layer and suppressing automatic restarts. Starting it here resumes that slot. Applying the project can replace a parked instance to reconcile it with the file.
- **Volumes** lists mounted volumes, paths and access. **Stop project** releases ports and discards writable layers. Named volumes survive.
- **Resources** samples cgroup CPU time, memory and task counts. 100% CPU represents one logical core. CPU needs two samples and resets on a process change. A dash means no reading is available. Choose the refresh interval in **Settings**. Polling pauses while the document is hidden or a dialog is open.
- **Logs** or **Ctrl+L** collapses the drawer to one line. Drag the top handle or use the arrow keys on it, expand to full height, pause output, select an instance or search with **Ctrl+F**. Height and collapse state are saved locally. Timestamps are local observation times. Existing output can arrive in one batch. Paused or collapsed views skip log reads. Resuming picks up the available tail and can miss older output.

## Manage the local runtime

- **Projects** shows saved files alongside active supervisors, including projects launched outside Desktop. Select **Open** to inspect services and logs or stop a project. For a runtime-only entry, open the source file to preview changes or start it again. Removing a file from recents keeps the project running. Two files with the same resolved project name control the same supervisor. Use distinct names for independent projects.
- **Images** lists registry and local build references. Click the image to see digests, other references and reported service usage. **Pull image** refreshes a public Docker Hub reference using Locker. **Verify** checks the cached image offline. **Untag** removes an idle reference after confirmation. It keeps shared blobs and snapshots. A moved reference or active image lease blocks removal.
- **Volumes** lists local named volumes across projects, including retained data after shutdown. Click the name to see reported mounts and access. To pre-create a volume, enter the stopped project name and volume name, then reference it in the file. For permanent deletion, stop the whole project and type `project/volume` to confirm. Parked services still own their project. Bind mounts and fleet storage are excluded.
- **Networks** lists project bridges and shared loopback networks. Click the service count for addresses and aliases. **Pause** interrupts private bridge traffic until **Resume** or project shutdown. Other bridges and separate outbound links remain available. Resume paused bridges before applying changes. Add or remove memberships in the project file and review the changes. Shared loopback cannot be paused. Isolated services have no membership.

Use **Ctrl+F** to filter the current list. Desktop refreshes the inventory in one guest call. Older supervisors may omit network or image usage details. Stopping and starting a project with the new tools enables them when downtime is acceptable.

The same local operations are available through `locker local --help`. Inspect the versioned JSON inventory with `locker local list`. Pass `-f` once per saved file to resolve names on the host. The inventory excludes logs, commands and environment values. Requests to remove a tag or volume or toggle a network require the matching manifest digest, directory identity or network revision from that inventory.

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

The preview targets local projects. Use the CLI for cluster operations. See [Desktop distribution](desktop-install.md) for platform requirements and testing status.

## Verify

```powershell
./scripts/desktop.ps1 -BuildOnly
cargo test --locked --release -p locker-core
cargo test --manifest-path desktop/Cargo.toml --locked --release
cargo clippy --manifest-path desktop/Cargo.toml --locked --release --all-targets -- -D warnings
```

For opt-in integration tests, deploy the matching guest first and make `alpine:3.22` available. These tests use unique projects with no forwarded ports. They check stale reviews, live stats and logs, service controls, simultaneous native and Compose workloads, bridge traffic interruption and recovery, volume protection, cleanup and runtime-only selection.

```powershell
$env:LOCKER_TEST_CLI = (Resolve-Path target/locker-desktop/locker.exe).Path
cargo test --manifest-path desktop/Cargo.toml --locked --release -- --include-ignored
```

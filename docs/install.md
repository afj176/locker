# Install Locker and start a project

Start with [one-command installation](quickstart.md) for a signed download. This page covers the [release packages](https://github.com/afj176/locker/releases/latest), host requirements and developer builds. For offline installation, [verify the signed release](releases.md#verification-and-trust) first.

## First shift

Place the installer beside a trusted `locker.toml`, open a terminal in that directory and run **one** command.

| Machine | Install and start |
|---|---|
| Windows x64 | `.\locker-windows-x86_64.exe .\locker.toml` |
| Linux x64 | `sh ./locker-linux-x86_64.run ./locker.toml` |
| Linux ARM64 | `sh ./locker-linux-aarch64.run ./locker.toml` |
| Mac with Apple silicon | `sh ./locker-macos-aarch64.run ./locker.toml` |
| Intel Mac | `sh ./locker-macos-x86_64.run ./locker.toml` |

Omit the argument to run `locker.toml` in the current directory. A quoted path to a project elsewhere also works. The directory containing the file supplies the project name. Use a short lowercase name such as `hello`. Running a project can execute build steps, reach external services and change files in writable mounts. Review the project first.

**No project yet?** Replace the path with `--demo`. The installer runs the included [welcome project](../examples/welcome/locker.toml), which pulls BusyBox and starts an HTTP server on [localhost port 8090](http://127.0.0.1:8090/). Check it with `locker ps -p welcome` and stop it with `locker down -p welcome`. Use `--install-only` to install and run an isolated smoke check without starting a project.

Each package contains the Locker executable and matching Linux runtime, builder, supervisor, image manager and networking helper. No Rust toolchain, Docker daemon, Docker client or local image cache is required. A first image pull still needs registry access. The same installer can be run again. Locker compares workloads and keeps unchanged workers. Once images are cached, use `locker up --pull never -f ./locker.toml` to prevent registry pulls.

## Host details

### Windows

The installer imports a private Alpine filesystem into [WSL2](https://learn.microsoft.com/en-us/windows/wsl/basic-commands) as `Locker-Runtime`. The development distribution `Locker` stays separate. The packaged CLI is at `%LOCALAPPDATA%\Locker\package\bin\locker.exe`. Open a new terminal for the user PATH update or use the full path. Put `--no-path` before the project argument to skip that change.

A machine without modern WSL may need Windows administrator approval and a reboot. The installer requests Windows’ `wsl --install --no-distribution` when `wsl --version` is unavailable. After any required restart, repeat the command. Firmware virtualization and WSL2 must be available. Only WSL setup requests elevation. Project startup delegates resource controls inside the guest, then runs the workload as an unprivileged account.

The installer checks the guest registration and CLI ownership before reuse. Signed updates stage new runtime files in a versioned guest directory. [Manage updates and remove the CLI](releases.md) without disturbing running workloads. Unregistering the distribution deletes its images, projects and named volumes.

### Linux

Run as an ordinary user. The installer uses standard shell utilities, `tar` with gzip and a SHA-256 tool. It publishes a symlink at `~/.local/bin/locker`. Use that path directly or include `~/.local/bin` in PATH. The installer leaves shell startup files alone. Installed versions live under `~/.local/share/locker/releases`. Images, projects and named volumes live alongside that directory.

Use a recent Linux kernel with unprivileged user namespaces, private mount and network namespaces, and OverlayFS with `userxattr`. A policy blocking user namespaces or mounts will prevent isolation. The installer tests the built-in runtime and never executes a workload outside isolation. Outbound networking also needs `/dev/net/tun`. The packaged musl loader and libraries run the networking helper independently of the host C library.

When a systemd user manager is available, Locker starts a [delegated scope](https://man7.org/linux/man-pages/man1/systemd-run.1.html) for the supervisor. CPU, memory and PID limits require the matching [cgroup v2 controllers](https://docs.kernel.org/admin-guide/cgroup-v2.html). A host without a user manager can run projects with no requested limits. Locker rejects unenforceable limits. Inside the containers the caller maps to UID and GID 1000.

### macOS

Use a regular account on a Mac with [Apple virtualization support](https://lima-vm.io/docs/config/vmtype/vz/). The native Mac CLI reads the project on the host. The installer downloads [Lima 2.3.2](https://github.com/lima-vm/lima/releases/tag/v2.3.2) and checks the architecture-specific SHA-256. Lima boots a matching Debian 13 cloud image pinned by SHA-512 in [locker.yaml](../packaging/locker.yaml). The first run downloads several hundred megabytes. No Homebrew installation is required.

The VM has two virtual CPUs, 2 GiB of RAM and a 16 GiB virtual disk. Both containerd options are off. There are no host directory shares or forwarded SSH agents. Use project files, build contexts and named volumes. Host bind mounts are rejected on Mac. The CLI uses [Lima shell](https://lima-vm.io/docs/reference/limactl_shell/) to send operations and [localhost forwarding](https://lima-vm.io/docs/config/port/) to publish ports. A newly published port can take a moment to appear.

The CLI is `~/.local/bin/locker`. The private VM lives under `~/.locker/lima`. After stopping projects, use the installed release’s `lima/bin/limactl` with `LIMA_HOME="$HOME/.locker/lima"` and `stop locker` to release VM memory. The next runtime command starts the guest. The standalone 0.2.2 CLI uses Locker’s signature only. The [CLI bundled with Desktop](desktop-install.md#verify-a-download) has Developer ID signing and Apple notarization starting with 0.2.15. The CLI ran on Apple silicon with macOS 27.0.1. Intel Mac execution and browser download prompts remain unverified.

## Verify a package

See [manifest verification](releases.md#verification-and-trust). For a quick corruption check, compare the installer against an independently trusted copy of `SHA256SUMS`. On Windows use `Get-FileHash .\locker-windows-x86_64.exe -Algorithm SHA256`. Linux provides `sha256sum` and macOS provides `shasum -a 256`. The Unix self-extractors check their appended archives before unpacking. A checksum beside a file helps detect corruption. It cannot authenticate a publisher.

## Build the packages

These steps are for maintainers on a Windows x64 build host with PowerShell 7.4+, Rust MSVC, build tools and the [development WSL guest](../README.md#build-and-install). Run from the repository root.

```powershell
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-apple-darwin aarch64-apple-darwin
.\scripts\package.ps1
python scripts/check-packages.py
```

The [builder](../scripts/package.ps1) uses locked Cargo dependencies, Rust’s Linux linker and pinned Zig tooling. It verifies Alpine minirootfs checksums and uses architecture-specific signed Alpine repositories for the network libraries in a temporary staging directory. Builds can pick up newer signed Alpine package revisions. They are not byte-for-byte reproducible. The audit checks SHA-256 values, executable architectures and embedded guest contents. It requires Python 3 only on the build machine.

Run `sh scripts/test-package.sh ./target/dist/locker-linux-x86_64.run` with the matching installer on a disposable Linux or Mac account. It rejects corrupted bytes, installs from a path with spaces, builds a native workload with networking, checks HTTP on port 18091, repeats the install and restarts from cache. The script uses a temporary Linux home. On a Mac it uses that account’s private Locker VM.

On a clean Windows test account, run `.\scripts\test-package.ps1`. It checks loopback HTTP, limits and offline startup through the packaged CLI and leaves the package installed for inspection.

## Phase 5.1 verification

| Test environment | Observed result |
|---|---|
| Windows x64, existing WSL2, fresh Locker-Runtime distribution | Imported the embedded guest. Served the welcome page and kept the same PID on a second installation. A separate native build served HTTP with 0.5 CPU, 64 MiB and 32 PID limits. The test skipped persistent PATH changes. |
| Linux x64 on Alpine in WSL2, regular UID 1551 | Rejected a modified payload. Built, served and restarted the custom app from cache with the bundled networking helper. |
| Linux ARM64 on Alpine, QEMU system emulation, UID 501 | Booted an ARM64 kernel and pulled the ARM64 manifest. Passed the same build, HTTP, repeat and offline checks. |
| Debian 13 x64 guest under QEMU, UID 501 | Ran the Mac guest installation commands and isolated a process. After setting DNS for QEMU’s network, a fresh Linux install pulled the image, built the app and enforced CPU, memory and PID limits in a delegated systemd user scope. |
| Apple silicon, macOS 27.0.1 (26A434) | The public quickstart installed CLI 0.2.2 in a temporary home with a fresh Debian guest and a cached base image. The signed update check reported 0.2.2 current. [test-package.sh](../scripts/test-package.sh) rejected a modified payload, built a BusyBox-based service from a path containing spaces, ran as UID 1000, served `Locker unpacked` on port 18091, kept the service unchanged on repeat install and restarted from cache. See the separate [Desktop and Gatekeeper results](desktop-readiness.md#apple-silicon-installation-test). |
| Intel Mac | Cross-linked the CLI and validated the Lima configuration. Native startup and port forwarding remain unverified. |
| Existing replica tests against the packaged guest | Both passed, including worker recovery and draining. All 231 requests during a deployment and 227 during a rollback completed without failure. |

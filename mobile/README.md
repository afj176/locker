# Locker Remote

Locker Remote is the Remotes part of Locker Desktop on a phone: add a Linux
machine that runs Locker, see its projects and services, start, stop or restart
one, and read its logs.

![Locker Remote on Android](docs/android.png)

Both apps are native. Android is Kotlin with Jetpack Compose, iOS is Swift with
SwiftUI. They share one Rust library for everything that is not a screen.

| Folder | What it is |
| --- | --- |
| `core/` | The Rust library: saved machines, the device key, SSH, the Locker commands, and reading a cluster |
| `ffi/` | The same library exposed to Kotlin and Swift with UniFFI |
| `android/` | The Android app, `wiki.locker.remote` |
| `ios/` | The iOS app, `wiki.locker.remote` |
| `fonts/` | Fredoka, DM Sans and JetBrains Mono with their licences, used by both apps |

## What it does

- Saves up to 32 machines by name, address, port and account.
- Shows the machine's host key fingerprint before saving it, and refuses to
  connect if the machine later presents a different key.
- Makes one Ed25519 key on the device. A machine trusts the phone either when
  you paste that key into `~/.ssh/authorized_keys`, or when you type the account
  password once and the app adds the key for you. The password is not stored.
- Lists projects and services with state and memory, starts, stops and restarts
  a service, and shows its log.
- Refuses to act on a service that changed since the list was loaded.
- Opens [a demo machine](#the-demo-machine) built into the app, for looking
  around without a server.

It does not do these yet:

- **Native clusters in the apps.** The core can read a cluster, as described
  under [Clusters](#clusters), but the apps have no binding or screen for it.
- Terminal, files, deploys, and installing or updating Locker on the machine.
- Password-only sign-in, other key types, jump hosts, or an SSH agent. The
  machine must offer an Ed25519 host key, the `curve25519-sha256` key exchange
  and the `chacha20-poly1305@openssh.com` cipher, all OpenSSH defaults since
  6.5. A server with only RSA or ECDSA host keys, or one whose `Ciphers`
  setting leaves that cipher out, is refused.

## How the phone talks to a machine

The app opens an SSH session with [russh](https://crates.io/crates/russh) and
runs the same commands Locker Desktop runs for a host profile, such as
`locker local list` and `locker service stop web -p shop`. Nothing needs
installing on the machine besides OpenSSH and Locker. Each command goes through
one line of shell that finds and starts `locker`, and a password sign-in runs
one more line, once, that adds the phone's key to `~/.ssh/authorized_keys`. No
service sits between the phone and the machine.

On the machine the app runs the first `locker` it finds in three places:
`~/.locker/engine/current/locker`, where Locker Desktop's remote install puts
it, `~/.local/bin/locker`, where the `.run` installer puts it, and
`/usr/bin/locker`, where the `.deb` and `.rpm` packages put it. Locker Desktop
looks in the same places, in the same order. A machine with none of them is
reported as having no Locker for the account.

The device key and the saved machines live in the app's private storage. On
Android the app opts out of cloud backup and device transfer. On iOS the folder
is excluded from iCloud and computer backups. Moving the key into the Android
Keystore and the iOS Keychain is still to do.

## The demo machine

On the add screen, **Try the demo** enters a sample machine and goes on as for a
real one: compare its key, save it, open it. The stores' reviewers use it, and
so can anyone who has no machine that runs Locker yet.

The core answers for it. A machine saved at `demo.invalid` never reaches the
network: `core/src/ssh.rs` hands its command lines to `core/src/demo.rs`, which
replies as the real `locker` command does, from sample data held in memory.
Everything above that line is the code a real machine goes through, from the
checks before a write to the screens.

The sample has three projects and nine services. One service is unhealthy, to
restart, and one is stopped, to start. Starting, stopping and restarting change
the sample data and its logs. It all starts over when the app does, and when
the demo is added again.

The only thing stored for it is its entry among the saved machines. Every
screen that shows it carries a DEMO label. It lets every device in, so the
"Trust this phone" step and the screens for a machine that cannot be reached do
not appear in it.

### Pictures for the App Store

`scripts/ci/screenshots.sh FOLDER` takes the App Store screenshots from the demo
machine: the same five screens on three simulators. It needs a Mac with Xcode,
and the core built first with `pwsh mobile/build-core.ps1 -Ios`. The
`Locker Remote` workflow runs it when the workflow is started by hand with
**Take the App Store screenshots and skip the builds** ticked (Actions, Locker
Remote, Run workflow), and keeps the pictures in that run's
`locker-remote-app-store-screenshots` artifact. From a terminal:

```sh
gh workflow run mobile.yml -f screenshots=true
```

Each set goes to one place on the app's page in App Store Connect:

| Files | Simulator | Size | Where it goes |
| --- | --- | --- | --- |
| `iphone63-*.png` | the newest iPhone Pro installed, or else the newest iPhone | 1206x2622 or 1179x2556 | the iPhone pictures App Store Connect requires |
| `iphone69-*.png` | the newest iPhone Pro Max installed | 1320x2868 or 1290x2796 | the optional pictures for a large iPhone |
| `ipad13-*.png` | a 13-inch iPad Pro or iPad Air | 2064x2752 or 2048x2732 | the iPad pictures |

App Store Connect refuses a picture of another set's size: in December 2026 it
answered a 1320x2868 picture among the required ones with "File dimensions are
invalid". The script checks every picture against the sizes its place takes.

Every iPad picture has a small grey arc in its bottom right corner. iPadOS 26
draws it there over every app, as the handle that resizes the app's window. It
is not a fault of the app or of the script.

The script starts the iOS app with two arguments that only a build for the
simulator reads:

```sh
xcrun simctl launch booted wiki.locker.remote -demo machine -as "Build box"
```

`-demo SCREEN` opens the app at `machines`, `add`, `verify`, `machine`,
`service` or `logs`, by the steps a person takes with the sample machine. At
`add` the form is empty, and at `add` and `verify` nothing is saved yet.
`-as NAME` gives the sample machine that name and leaves the DEMO labels out,
so that a picture shows the app as it looks in use. A build for an iPhone or an
iPad has neither argument, and no way to hide the labels.

## Clusters

Locker Desktop reads a cluster through `locker fleet console`. That client now
lives in a library, [`crates/fleet`](../crates/fleet), which the `locker`
command and this core both build from. There is one copy of the identity
checks, the pinned TLS 1.3 connection and the search for the leader.

`core/src/cluster.rs` wraps it for the apps:

```rust
// The whole contents of operator.locker-id, the pin saved when the cluster
// was added (None while adding it) and the app's private folder.
let mut cluster = Cluster::open(&identity, saved_pin, folder)?;
cluster.about();                        // project, pin, fingerprint, node addresses. Sends nothing
cluster.view(Report::Overview).await?;  // nodes, services, tasks and rollout, as Desktop shows them
cluster.view(Report::Storage).await?;   // the same with volume health
cluster.view(Report::Traffic).await?;   // the same with routing and autoscaling
```

It only reads. The core builds only the three read requests. The requests
that deploy, scale, roll back or change membership are defined in the `locker`
command and not in the library, so this code has none to send. The library's
connection would carry any request, so reading only is a limit of this code and
not of the connection.

The rollback token, each task's key and the routing fingerprint are removed
before a view leaves the core, as Desktop removes them before its window sees
it.

Left to do before the apps show clusters:

- **Bindings.** `ffi/` needs the three calls above beside the machine calls.
- **Where the operator file is kept.** `operator.locker-id` is an unencrypted
  private key. The core takes its bytes and never writes them, so the apps
  decide: import it with the system file picker and keep it encrypted under a
  key from the Android Keystore or in the iOS Keychain, out of backups. The one
  file the core writes in its folder is `operator-<pin>.locker-peers`, the
  public list of nodes, so the app keeps up when nodes are replaced.
- **A decision for the cluster's owner.** Every copy of the operator file is
  the same identity with full rights. The same file on a computer deploys and
  removes nodes. The cluster cannot tell a phone from a computer, hold a phone
  to reading, or cut off one lost copy. Reading only is enforced by what this
  app can send, not by the cluster. A separate read-only identity for each
  device would need a change on the nodes.
- **Reaching the nodes.** The phone connects straight to each node, at the
  address in the cluster file or in the newer list of nodes the cluster has
  sent. Nodes on a private network can be read only from a network that reaches
  those addresses.
- **Screens** in both apps.

## Build

You need Rust, PowerShell 7.4 or later, and:

- **Android:** JDK 17, the Android SDK with an NDK, and
  `cargo install cargo-ndk`.
- **iOS:** a Mac with Xcode 16 or later and `brew install xcodegen`.

Add the Rust targets once:

```sh
rustup target add aarch64-linux-android x86_64-linux-android
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
```

`build-core.ps1` compiles the core and writes the Kotlin or Swift bindings into
the app. Run it again whenever `core/`, `ffi/`, `../crates/fleet` or
`../crates/core` changes. Its outputs are ignored by git.

A build made here calls itself 0.1.0. A store build carries the number of the
Locker release it came from.

The Android app needs Android 9 (API 28) or later: the generated Kotlin
bindings call a method older versions lack. The debug package is about 30 MB,
most of it app code stored uncompressed and unshrunk. Turning on R8 for release
builds is still to do.

```sh
# Android
pwsh ./build-core.ps1 -Android
cd android && ./gradlew :app:assembleDebug

# iOS
pwsh ./build-core.ps1 -Ios
cd ios && xcodegen generate && open LockerRemote.xcodeproj
```

Pose images are checked in with each app, under
`android/app/src/main/res/drawable-nodpi` and `ios/LockerRemote/Assets.xcassets`.

## Test

```sh
cargo test
```

The tests start an SSH server inside the test process that answers like a
machine with Locker installed, then drive the whole path: first contact, a
rejected key, trusting the device with a password, listing, stopping and
starting a service, logs, a changed host key, and a machine without Locker.

`tests/demo.rs` takes the demo machine through the same calls with nothing
listening, and checks that its sample data is never written to the app's
folder.

`tests/real.rs` runs the same path against a real machine and is skipped by
default. Each run makes a new device key, so the machine does not know it: set
`LOCKER_REMOTE_PASSWORD` and the test adds the key to the account's
`authorized_keys`. Remove the `locker-remote` line afterwards. Apart from that
the test only reads, unless `LOCKER_REMOTE_RESTART` names one `project/service`
to restart:

```sh
LOCKER_REMOTE_HOST=203.0.113.7 LOCKER_REMOTE_USER=deploy LOCKER_REMOTE_PASSWORD=... \
    cargo test -p locker-remote-core --test real -- --ignored --nocapture
```

To try an app by hand without a server, run the same stand-in machine:

```sh
cargo run -p locker-remote-core --example fake-machine
cargo run -p locker-remote-core --example fake-machine -- bare   # Locker not installed
```

It listens on port 2222 and prints its host key and password. The Android
emulator reaches it at `10.0.2.2`, the iOS simulator at `127.0.0.1`.

## Where this stands

Checked on every pull request that touches `mobile/` or the shared crates, by
the `Locker Remote` workflow:

- The core tests, on Linux. They include the cluster view against three
  in-process nodes with real identities, pins and TLS and scripted answers.
- The core against a real Locker install. `scripts/ci/test-remote.sh` installs
  a published Locker release on the runner and runs `tests/real.rs` against it
  over the runner's own OpenSSH server: it adds the device key with the account
  password, lists the services, restarts one and reads its log. It runs twice,
  on two runners: once with Locker from the `.run` file, in the account's home
  folder, and once with Locker from the `.deb` package, in `/usr/bin`. No run
  uses the `.rpm` package.
- The Android app builds, with the core and the cluster client for
  `aarch64-linux-android` and `x86_64-linux-android`.
- The iOS app builds for the simulator and archives for a device on a macOS
  runner, with the cluster client.

Checked by hand:

- The core tests pass on Windows.
- The `locker` command's own tests read three real in-process nodes with a
  deployed project through the same cluster client, on Windows and Linux.
- The core was run against a real OpenSSH 10.6 server in a container, with a
  stand-in `locker` command: the host key matched `ssh-keygen -lf`, the device
  key was refused, added once with the password, then accepted, and listing,
  logs and a restart worked.
- The Android app was built and run on an Android 15 emulator against the
  stand-in machine: add, compare the host key, trust with a password, list,
  stop, start, logs, an unreachable machine, a changed host key, and a machine
  without Locker. After the minimum moved to Android 9 and the cluster client
  was linked in, add, compare, trust, list, restart, stop and start were run
  again.
- The Android native libraries are aligned for 16 KB pages.
- The demo machine was walked through in the Android app on an Android 15
  emulator: Try the demo, save, the list, a log, restart, start, stop and
  forget. Android counted no network traffic for the app, and the app's folder
  held only the saved machine and the device key.

Not checked yet:

- The cluster view has not read a real cluster over a real network, and no app
  calls it yet.
- No test drives the screens of either app. On iOS the demo machine has been
  seen in the pictures `scripts/ci/screenshots.sh` takes on iPhone and iPad
  simulators: the list of machines, the check of the host key, a machine's
  services, one service's details and its log.
- This file records no run of either app against a real Locker machine. The
  runs above used the stand-in machine and the demo.

The `Publish to stores` workflow builds the signed uploads for Google Play and
TestFlight after each Locker release, numbered from the Locker version. Each
store stays off until its repository variable, `STORE_GOOGLE_PLAY` or
`STORE_TESTFLIGHT`, is `true`. Each release also carries the Android app as
`locker-remote-android.apk`. [Locker on your phone](https://locker.wiki/docs/remote/)
says how to get the app.

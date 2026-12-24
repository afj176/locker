# Phase 4.7 · Writable roots and the build cache

## Try an isolated write

Run these commands in PowerShell from the repository root after [deployment](../README.md#build-and-install).

```powershell
$l = '.\target\release\locker.exe'
& $l run alpine:3.22 sh -ec 'echo hello > /note; cat /note; rm /etc/alpine-release'
& $l run --pull never alpine:3.22 sh -ec 'test ! -e /note; cat /etc/alpine-release'
& $l verify alpine:3.22
& $l run --read-only alpine:3.22 sh -ec 'touch /tmp/allowed; touch /blocked'
```

Expect `hello`, the original Alpine version and a successful image verification. The last command deliberately fails on `/blocked`. `/tmp` is a separate writable 16 MiB mount.

## Where writes live

Locker uses [Linux OverlayFS](https://docs.kernel.org/filesystems/overlayfs.html). The verified snapshot is the lower directory. The kernel copies up files on first write and records deletions in the private upper directory. The runtime checks guest mount targets again after merging the layers. [Mount implementation](../crates/runtime/src/linux/root.rs)

| Location | Process restart | Unchanged `up` | Recreate or `down` |
|---|---|---|---|
| Service root | Retained | Retained | Discarded |
| `/tmp` | Empty again | Retained | Discarded |
| Named volume | Retained | Retained | Retained |
| Writable Windows bind | Writes go directly to the original files | Retained | Retained |

- `run IMAGE` gets its own memory-backed writable layer capped at 256 MiB. The kernel releases it when the namespace disappears. The built-in test filesystem remains read-only.
- Each writable project member gets separate disk-backed upper and work directories in the project state area inside Locker's WSL distro. The [supervisor](../crates/runtime/src/project/services.rs) reuses them on automatic restarts. A failed update restores the old service's layer. Successful replacement releases the old layer. No layer is shared between services.
- Use [Compose `read_only: true`](https://docs.docker.com/reference/compose-file/services/#read_only) or `read_only = true` in Locker TOML for a read-only root. This is independent of mount permissions. Read-only binds, generated service host records and bundled application files remain protected.
- Processes still run as UID/GID 1000 with capabilities dropped. A writable root does not enable privileged installs. Service layers have no disk quota. Use named volumes for data that must survive replacement or WSL shutdown. A forced supervisor exit can leave abandoned layer directories on disk. The build cache cleaner never traverses project state.
- Supervisors started before Phase 4.7 keep their original mount behavior. Run `down -p NAME` and then `up` once to upgrade each such project. Normal subsequent updates are selective.

```yaml
services:
  web:
    image: python:3.13-alpine
    read_only: true
    command: ["python", "-m", "http.server", "8000", "--directory", "/data"]
    volumes: ["site:/data"]
    ports: ["127.0.0.1:8090:8000"]
volumes:
  site: {}
```

## Incremental builds

The [builder](../crates/runtime/src/project/builder.rs) keeps the whole-stage fast path. For a changed stage it looks up the longest matching instruction prefix. Each key includes the preceding key, the instruction and its inputs. A changed `ARG` enters at its declaration. `RUN` includes its effective network permission. Each fresh `RUN` gets an execution ID stored with the checkpoint. Later steps and whole-stage lookups depend on that ID, so a forced reinstall invalidates old app variants that used the previous install. `COPY --from` includes the supplying stage's digest at the copy. Literal and wildcard sources include matching context entries. Variable-expanded sources conservatively include the whole context.

Locker saves a [checkpoint](../crates/images/src/checkpoint.rs) after `WORKDIR`, `COPY` and successful `RUN` instructions. Metadata instructions such as `ENV` and `CMD` are replayed to reconstruct the configuration. On a partial hit, Locker checks the filesystem hash and mounts the verified prefix as the lower directory of a [private OverlayFS workspace](../crates/runtime/src/project/builder/workspace.rs). New stages can start with the base snapshot as their lower directory. The builder writes into a temporary upper directory. A platform without these mount capabilities falls back to a private copy. Scratch stages start empty.

At a checkpoint, regular files with the same mode, length, modification time and contents can share inodes with the preceding immutable tree. Locker copies changed files. Once all writable instructions have finished, it detaches the overlay and links the sealed checkpoint into a new snapshot. Directory entries and symlinks remain independent. Hard-link failures fall back to copying individual files. Locker still hashes the resulting tree and writes a flattened layer. [Phase 4.10 measurements](performance.md) distinguish those operations.

```dockerfile
FROM python:3.13-alpine
WORKDIR /srv
COPY requirements.txt .
RUN python -m pip install --no-cache-dir --target /opt/packages -r requirements.txt
ENV PYTHONPATH=/opt/packages
COPY app.py .
RUN --network=none python -c "import app"
CMD ["python", "app.py"]
```

With this order, editing `app.py` reuses the install. Editing `requirements.txt` reruns it. Look for `reuse` and `execute` on a partial rebuild, or `cached` for an entire stage. `--no-cache` forces execution and refreshes the entries. Package index responses are outside the key. Pin dependencies and keep secrets out of context files, commands and build arguments. A successful prefix can be reused after a later step fails. The output tag moves only on success.

These checkpoints are local acceleration data. Exported image manifests still describe one flattened OCI layer per published stage. Creating a checkpoint involves filesystem traversal, so a cold build can cost more than a build without caching.

## Automatic cleanup

[Cleanup](../crates/images/src/gc.rs) runs in the builder after builds that execute steps and after failures. Whole-stage cache hits can reuse a successful sweep for up to 60 seconds with the same positive budget. A changed budget or a zero budget forces another sweep. There is no background daemon. The default budget is **2,048 MiB** of eligible build data. Locker removes entries unused for **seven days**, then removes the least recently used entries until within budget. If a competing writer or inventory reader has the store busy, automatic cleanup defers to a subsequent build.

```powershell
& $l cache
& $l cache prune --dry-run
& $l cache prune --keep-mb 512 --dry-run
```

`cache prune --keep-mb 512` actually trims eligible data to 512 MiB. `cache prune` removes all eligible entries. For a different automatic budget, set `$env:LOCKER_CACHE_MB = '1024'` in the Windows shell before `build` or `up`. Zero removes all eligible data after the build. Remove the environment variable to return to the default. This is a host CLI setting, independent of a service's Compose environment.

The budget covers instruction checkpoints and untagged local build results produced by Phase 4.7. Reported sizes are estimates based on logical checkpoint bytes and flattened image size. Hard links and shared blobs can reduce actual space savings. The budget is neither a disk quota nor a limit on total WSL disk size.

Tagged images, running and rollback images, registry snapshots, pre-4.7 images without ownership markers, named volumes and binds are excluded. A shared file lock keeps an active digest alive even when a new build takes its tag. Collection checks which blobs the remaining images reference before unlinking any candidates. Running a tagged image works after pruning. Rebuilding a stage whose `RUN` checkpoint was pruned can require downloading its dependencies again.

## Verification

The [Windows tests](../tests/layers.rs) use cached Alpine and Python Alpine images. The Python test installs three hash-pinned wheels from PyPI. The [isolated cache script](../scripts/test-cache.sh) creates a temporary home, pulls Alpine, replaces the tag of a running image under a zero budget, and prunes the old image after exit. It leaves the normal cache alone.

```powershell
cargo test --locked --test layers -- --ignored --nocapture
.\scripts\test-images.ps1
(Get-Content -Raw scripts/test-cache.sh).Replace([string][char]13,'') | wsl.exe -d Locker -u locker --cd / --exec /bin/sh -s
```

One local run of `single_stage_edit_reuses_real_pip_install` with the Python base already cached measured 3.58 s for a forced build including downloads, 911 ms after an app-only edit and 130 ms for an unchanged build. The measurements include CLI and WSL startup. Download times vary.

# Phase 2 · Public images

Locker contacts Docker Hub directly over HTTPS. The Windows client forwards a command to the Linux image manager in the Locker distro. A successful run replaces the image manager process with the independent Locker runtime. No Docker socket, Docker credentials, host drive or other container runtime is used.

## Reproduce a pull

```powershell
$locker = '.\target\release\locker.exe'
& $locker pull alpine:3.22
& $locker verify alpine:3.22
& $locker run --pull never alpine:3.22 cat /etc/alpine-release
```

On the development machine the pull resolved to Alpine 3.22.8. Tags can move. Use either of these recorded digests to select the same content from this cache.

```powershell
& $locker run --pull never alpine@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f cat /etc/alpine-release
& $locker run --pull never alpine@sha256:9db2934886712d877c932e07249c75a59e6ca27adfbccc05261987a17bef2d63 cat /etc/alpine-release
```

The first pin identifies the source index. The second identifies its Linux x86-64 manifest. Use an independently trusted digest when the exact image matters. An unpinned tag relies on Docker Hub and HTTPS for its initial identity.

## Pull and publication

1. [Parse the reference](../crates/images/src/reference.rs). Short names expand to `docker.io/library/NAME:latest`. Docker Hub namespaces, explicit tags and SHA-256 pins are supported. Other registries are rejected.
2. [Request a repository-scoped anonymous token](../crates/images/src/registry.rs) from Docker Hub using its [registry authentication protocol](https://docs.docker.com/reference/api/registry/auth/). Only HTTPS redirects are allowed. Authorization headers are stripped on redirect. No tokens are stored on disk.
3. [Resolve the manifest](../crates/images/src/store.rs). Hash the exact bytes returned by the registry, compare the advertised digest and any supplied pin, and select linux/amd64 from a multi-platform index. Verify the selected manifest size and digest against the descriptor. The config must also identify Linux x86-64.
4. Check the config and compressed blobs against their sizes and SHA-256 descriptors. Up to four blobs transfer concurrently. A cached blob must pass the same check before reuse during a pull. A per-store write lock serializes pulls. A standalone offline run needs no registry credentials.
5. [Apply layers](../crates/images/src/layer.rs) in manifest order. Stream each expanded tar to temporary storage, enforcing a byte budget and verifying its [DiffID](https://github.com/opencontainers/image-spec/blob/main/config.md) before applying any entry. Process [whiteouts](https://github.com/opencontainers/image-spec/blob/main/layer.md) first, so they only remove lower-layer files. Opaque directories hide prior contents.
6. Extract into a private staging directory. Absolute entry names and parent traversal are rejected. The extractor never writes through a symlink parent. Symlinks may store absolute targets for resolution inside the guest. Hardlinks require an existing regular file inside the tree. Device nodes, FIFOs and other special entries are rejected. The extractor discards ownership, extended attributes and setuid/setgid bits. It normalizes owner access for the rootless runtime.
7. Prepare safe mount points and record a SHA-256 checksum of the tree, including paths, file types, modes, contents and symlink targets. Publish the snapshot by rename and update the reference last. Verified blobs can survive a failed pull and be reused on retry. A failed update leaves the previous reference in place.

## Cache layout

The unprivileged Locker account owns `~/.local/share/locker/v1` inside the distro.

| Location | Contents |
|---|---|
| `refs/<hash>` | Canonical reference, source digest and platform manifest digest |
| `blobs/<sha256>` | Original index, manifest, config and compressed or raw layer bytes, shared across images |
| `snapshots/<manifest-sha256>/rootfs` | One merged filesystem for each platform manifest |
| `snapshots/<manifest-sha256>/tree` | Checksum taken at publication |

`verify` runs offline. It rechecks reference metadata, manifest selection, config and blob hashes, and the extracted tree against its local checksum. It does not download repairs or rebuild the tree. A warm run validates metadata and mount targets, then reuses the tree without scanning file contents. Treat local cache storage as trusted. An actor who can edit both the tree and checksum can replace both. There is no signature or provenance verification.

## Measurements on the development machine

The four tested images occupied 130.1 MiB in the distro, including 24 unique blobs and four merged filesystems. Redis reused the same compressed base layer as Alpine. The release image manager was 2,922,496 bytes and the runtime was 721,928 bytes.

Run `scripts/measure-runtime.ps1 -Image alpine:3.22 -Runs 200 -WindowsRuns 20` after pulling the image. This times a fresh isolated `true` process using the cached image, with pulls disabled. Two runs on this workstation measured Linux means of 12.40 ms and 5.35 ms. Corresponding Windows CLI medians including WSL were 185.32 ms and 174.48 ms. The observed variation makes these preliminary measurements. They exclude cold boot, downloads and full cache scans.

## Execution and limits

- Use only trusted images. The [runtime](runtime.md) uses a [private writable root](layers.md), a separate 16 MiB `/tmp`, UID/GID 1000 and private networking. Pass `run --read-only` to restrict the root. Enable [outbound IPv4 and DNS](outbound.md) with `run --network default`. It warns for other configured users. Use [projects](projects.md) for named volumes, local TCP forwarding and per-service quotas. Images requiring root remain unsupported.
- The runtime honors image environment, working directory, entrypoint and default command. Arguments after the image replace the default command and follow the entrypoint. No implicit shell is added.
- Pulls use public Docker Hub. [Local builds](compatibility.md) produce single-layer OCI images in the same cache. Private credentials, foreign layers, multi-host scheduling, emulation, zstd and other architectures are unsupported. Supported formats are OCI image manifests and Docker schema 2 with gzip or plain tar layers. Docker Hub may rate-limit anonymous requests.
- Limits per image include 128 layers, 1 GiB per blob, 4 GiB total compressed and 4 GiB total expanded. Metadata is bounded to 8 MiB per document. Each layer allows 250,000 entries. The validated tar is temporary, so allow extra disk space for the largest expanded layer. Snapshots are shared by manifest and stay cached until manually managed.
- The independent Windows and Linux tests include archive traversal, links, whiteouts, incorrect DiffIDs, changed snapshots, pinned offline execution, command overrides, entrypoints and multi-layer Python. The Linux unit tests use private scratch directories and never intentionally damage the installed image cache.

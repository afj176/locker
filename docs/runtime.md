# Linux runtime

## A single launch

```text
locker.exe run alpine echo hello
  └─ wsl.exe -d Locker --user locker --cd / --exec /usr/local/bin/locker-images run missing locker alpine echo hello
     └─ exec locker-runtime-v1 --image sha256:… locker echo hello
       └─ Linux foreground waiter
           └─ private PID 1    mounts the guest root, drops privileges, reaps children
               └─ PID 2       /bin/echo hello
```

The CLI uses argument vectors throughout. The Windows build crosses into WSL once per run. The [image manager](images.md) resolves the reference and replaces itself with the runtime. The runtime loads the selected manifest and configuration using its digest. Both binaries use the musl target. No external container engine participates in process creation.

1. [The runtime](../crates/runtime/src/linux.rs) refuses a root caller, closes extra descriptors and creates a [user namespace](https://man7.org/linux/man-pages/man7/user_namespaces.7.html). It maps only the caller's UID and GID to 1000 and disables `setgroups`.
2. It uses [unshare](https://man7.org/linux/man-pages/man2/unshare.2.html) for the mount, UTS, IPC, network, PID and cgroup namespaces. For [online runs](outbound.md), a setup thread creates the private network and TAP, then exits. The waiter starts the userspace network helper before entering the guest network. The first fork after PID namespace creation establishes [PID 1](https://man7.org/linux/man-pages/man7/pid_namespaces.7.html). A foreground waiter stays outside the new PID namespace so it can return the exit status.
3. [Mount setup](../crates/runtime/src/linux/root.rs) checks mount targets, makes propagation private, sets up the built-in fixture, build workspace or [private image overlay](layers.md), exposes only null, zero, random and urandom devices, and mounts a fresh tmpfs and PID-scoped procfs. [pivot_root](https://man7.org/linux/man-pages/man2/pivot_root.2.html) switches roots. The runtime detaches the old tree and remounts the new root with device and setuid interpretation disabled. The built-in fixture and explicitly read-only workloads get a read-only root.
4. PID 1 sets `no_new_privs`, drops its capability bounding set, clears effective, permitted and inheritable capabilities, and disables supervisor dumps. It clears the inherited environment and supplies local defaults plus the image environment and working directory.
5. The waiter and supervisor forward HUP, INT, QUIT and TERM to their respective child. PID 1 collects orphan exits. Once the main command exits, PID 1 exits and the kernel terminates remaining namespace processes. Mounts are ephemeral. There is no mutable host rootfs copy per launch.

If a mandatory namespace or mount operation fails, the runtime exits without launching the command. Exit 125 signals a runtime setup failure, 126 an execution failure and 127 a missing program. Other exits propagate the command's status, including 128 plus the signal number for a signalled exit. A command can itself return any of these codes.

## Phase 1 baseline on this workstation

Measured with a release build on Windows x64, WSL2 kernel 6.6.114.1, Alpine 3.25.1 and an Intel Core Ultra 9 275HX.

| Measurement | Result |
|---|---:|
| Linux runtime file | 527,976 bytes |
| Windows CLI file | 1,336,832 bytes |
| Guest skeleton on disk | 1.5 MiB |
| Linux mean over 200 warmed launches | 1.75 ms |
| Windows CLI median over 20 warmed launches | 128.71 ms |
| Windows CLI p95 over 20 warmed launches | 143.94 ms |

[The script](../scripts/measure-runtime.ps1) times the Linux loop using the distro's uptime counter, then measures individual Windows CLI calls using a stopwatch. Each sample runs `true` in a fresh namespace set. Linux timing includes the shell loop. Windows timing includes process creation and the WSL bridge. Cold VM startup, registry access, image extraction and application initialization were outside this test. Repeat runs before making performance comparisons.

The [project supervisor](projects.md) uses one WSL invocation for an entire project, then launches each service inside Linux. Only project services reuse a network namespace. Each still gets private mount, user, UTS, IPC, PID and cgroup namespaces.

## Boundary of the prototype

Use trusted images and commands. Extraction tests cover unsafe archive paths and links. Project resource limits use cgroup v2. Before accepting hostile workloads, require safe resource defaults everywhere, add a reviewed syscall policy and audit descriptor inheritance, mount handling, signals and cleanup. There is no OCI conformance claim.

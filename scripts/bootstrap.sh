#!/bin/sh
# Executed only during the first boot of our checksum-pinned Alpine minirootfs.
set -eu
export PATH=/sbin:/usr/sbin:/bin:/usr/bin
if [ "${1-}" = --assets ]; then
    src=$2
    base=$3
    arch=$4
else
src=
arch=x86_64
addgroup -g 1000 locker
adduser -D -u 1000 -G locker -s /bin/sh locker

cat >/etc/wsl.conf <<'EOF'
[automount]
enabled=false
mountFsTab=false
[interop]
enabled=false
appendWindowsPath=false
[user]
default=locker
[boot]
systemd=false
EOF

# There are no host drives or network tools required in the guest root.
# The runtime remounts this root read-only and adds fresh proc and tmpfs mounts.
base=/opt/locker/rootfs
mkdir -p /usr/local/bin
fi
mkdir -p "$base/bin" "$base/lib" "$base/etc" "$base/dev" "$base/proc" "$base/tmp"
cp "$src/bin/busybox" "$base/bin/"
cp -L "$src/lib/ld-musl-$arch.so.1" "$base/lib/"
ln -s "ld-musl-$arch.so.1" "$base/lib/libc.musl-$arch.so.1"
for app in sh echo cat ls id ps hostname uname pwd env sleep true false grep sed awk \
    head tail sort wc date cut tr touch mkdir rm readlink stat mount ip kill printf \
    test '[' dd df sha256sum; do
    ln -s busybox "$base/bin/$app"
done
for dev in null zero random urandom; do touch "$base/dev/$dev"; done
printf '%s\n' 'locker:x:1000:1000:Locker:/tmp:/bin/sh' > "$base/etc/passwd"
printf '%s\n' 'locker:x:1000:' > "$base/etc/group"
printf '%s\n' 'Locker phase 1' > "$base/etc/issue"
du -sh "$base"

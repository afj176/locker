#!/bin/sh
# This script runs inside a private staging directory in the build distro.
# stdout is a binary tar stream. Everything else belongs on stderr.
set -eu
arch=$1
mkdir alpine linux linux/net
tar -xzf alpine.tgz -C alpine
# apk reads the keys in this architecture's checksum-pinned root filesystem.
# No foreign binaries or package scripts run during ARM cross-packaging.
apk --root "$PWD/alpine" --arch "$arch" --no-cache --no-scripts add slirp4netns >&2
cp alpine/usr/bin/slirp4netns linux/net/
for lib in libglib-2.0.so.0 libslirp.so.0 libseccomp.so.2 libintl.so.8 libpcre2-8.so.0; do
    cp -L "alpine/usr/lib/$lib" linux/net/
done
cp -L "alpine/lib/ld-musl-$arch.so.1" linux/net/ld-musl.so.1
ln -s ld-musl.so.1 "linux/net/libc.musl-$arch.so.1"
mv locker locker-runtime locker-images locker-project linux/
mv linux/locker-runtime linux/locker-runtime-v1
chmod 755 linux/locker* linux/net/slirp4netns linux/net/ld-musl.so.1
mkdir linux/welcome
cp locker.toml linux/welcome/
sh bootstrap.sh --assets "$PWD/alpine" "$PWD/linux/rootfs" "$arch" >&2
if [ "$arch" = x86_64 ]; then
    linux/net/ld-musl.so.1 --library-path linux/net linux/net/slirp4netns --help 2>&1 | grep -q tapfd
    chroot alpine /bin/sh -eu <bootstrap.sh >&2
    cp linux/locker-* alpine/usr/local/bin/
    # A release fingerprint distinguishes this guest from user-created distros.
    sha256sum linux/locker-* | sha256sum | cut -d' ' -f1 > alpine/etc/locker-release
    cp alpine/etc/locker-release release-id
    tar -czf windows.tgz -C alpine .
fi
tar -czf linux.tgz -C linux .
mkdir mac
mv mac-cli mac/locker
chmod 755 mac/locker
cp linux.tgz locker.yaml mac/
cp -R linux/welcome mac/
tar -czf macos.tgz -C mac .
if [ "$arch" = x86_64 ]; then
    tar -cf - windows.tgz release-id linux.tgz macos.tgz
else
    tar -cf - linux.tgz macos.tgz
fi

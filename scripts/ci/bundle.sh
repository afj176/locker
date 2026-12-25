#!/bin/bash
# Use the checksum-pinned native Alpine rootfs from the Prepare job, including
# its apk client. bundle.sh only reads data from the arm64 root filesystem.
set -euo pipefail
image=$(tar -xOf target/package/x86_64/input.tar alpine.tgz | docker import -)
for cpu in x86_64 aarch64; do
    stage="target/package/$cpu"
    docker run --rm -i "$image" /bin/sh -ec \
        'mkdir /work && cd /work && tar -xf - && sh bundle.sh "$1"' bundle "$cpu" \
        < "$stage/input.tar" > "$stage/out.tar"
    tar -tf "$stage/out.tar"
done

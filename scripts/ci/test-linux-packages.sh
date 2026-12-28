#!/bin/bash
# Installs Locker Desktop from its package in a clean container of one
# distribution, runs it there and removes it again. Debian and Ubuntu take the
# .deb, Fedora the .rpm. Arch builds locker-desktop-bin with the PKGBUILD the
# AUR would carry, from the .deb as a release publishes it.
# The packages are in target/desktop-dist. Needs Docker and Python.
set -euo pipefail
image=${1:?usage: test-linux-packages.sh IMAGE}
repo=$(cd "$(dirname "$0")/../.." && pwd)
cd "$repo"
version=${VERSION:-$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["workspace"]["package"]["version"])')}
work=$(mktemp -d /tmp/locker-packages.XXXXXXXXXX)
trap 'rm -rf -- "$work"' EXIT

cp target/desktop-dist/locker-desktop-linux-*.deb target/desktop-dist/locker-desktop-linux-*.rpm "$work/"
# The AUR files, with the checksums a release would list for these packages.
(cd "$work" && sha256sum locker-desktop-linux-*.deb > SHA256SUMS-desktop)
python3 scripts/aur.py "$version" --sums "$work/SHA256SUMS-desktop"
cp target/aur/PKGBUILD target/aur/.SRCINFO scripts/ci/linux-package-inside.sh "$work/"
chmod -R a+rX "$work"
docker run --rm --env "VERSION=$version" --volume "$work:/packages:ro" "$image" bash /packages/linux-package-inside.sh

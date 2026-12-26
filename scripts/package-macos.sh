#!/bin/bash
# Wrap the trusted, finalized updater bytes in a per-user Installer product.
set -euo pipefail
umask 077
[[ $# == 3 ]] || { echo "Usage: $0 DIRECTORY CPU VERSION" >&2; exit 2; }
: "${DEVELOPER_ID_INSTALLER:?Set the Developer ID Installer signing identity}"
: "${NOTARY_PROFILE:?Set the name of a notarytool keychain profile}"
dir=$(cd "$1" && pwd -P)
cpu=$2
version=$3
case "$cpu" in aarch64) arm=true ;; x86_64) arm=false ;; *) exit 2 ;; esac
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || exit 2
base="$dir/locker-desktop-macos-$cpu"
[[ ! -e "$base.pkg" ]] || { echo "Package already exists" >&2; exit 1; }
source_dir=$(cd "$(dirname "$0")/../packaging/macos" && pwd -P)
work=$(mktemp -d "${TMPDIR:-/tmp}/locker.pkg.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/scripts"
install -m 755 "$source_dir/postinstall" "$work/scripts/postinstall"
cp "$base.run" "$work/scripts/setup.run"
header=$(LC_ALL=C awk '/^__LOCKER_PAYLOAD__$/ {exit} {print}' "$work/scripts/setup.run")
grep -Fxq "version='$version'" <<< "$header"
grep -Fxq 'desktop=1' <<< "$header"
grep -Fq " = 'macos-$cpu' ] || fail " <<< "$header"
sed -e "s/@VERSION@/$version/g" -e "s/@ARM@/$arm/g" "$source_dir/distribution.xml" > "$work/distribution.xml"
pkgbuild --nopayload --identifier wiki.locker.desktop.setup --version "$version" \
    --scripts "$work/scripts" "$work/Locker.pkg"
pkg="$work/locker-desktop-macos-$cpu.pkg"
productbuild --distribution "$work/distribution.xml" --package-path "$work" \
    --resources "$source_dir/resources" --sign "$DEVELOPER_ID_INSTALLER" --timestamp "$pkg"
pkgutil --expand-full "$pkg" "$work/check"
cmp "$work/check/Locker.pkg/Scripts/setup.run" "$base.run"
cmp "$work/check/Locker.pkg/Scripts/postinstall" "$source_dir/postinstall"
xcrun notarytool submit "$pkg" --keychain-profile "$NOTARY_PROFILE" --wait --output-format plist > "$work/result.plist"
status=$(plutil -extract status raw "$work/result.plist")
echo "Apple notarization $(plutil -extract id raw "$work/result.plist") — $status"
[[ "$status" == Accepted ]]
xcrun stapler staple "$pkg"
xcrun stapler validate "$pkg"
pkgutil --check-signature "$pkg"
spctl --assess --type install --verbose=2 "$pkg"
mv "$pkg" "$base.pkg"

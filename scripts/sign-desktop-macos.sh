#!/bin/sh
# On a trusted Mac, use a Developer ID Application identity and a stored
# notarytool keychain profile. Build both the per-user package and updater.
set -eu
umask 077
[ "$#" -eq 2 ] || { echo "Usage: sh $0 DESKTOP_DIST NEW_OUTPUT_DIR" >&2; exit 2; }
[ "$(uname -s)" = Darwin ] || { echo "Requires macOS and Xcode tools" >&2; exit 1; }
: "${DEVELOPER_ID_APPLICATION:?Set the Developer ID Application signing identity}"
: "${DEVELOPER_ID_INSTALLER:?Set the Developer ID Installer signing identity}"
: "${VERSION:?Set the release version}"
: "${NOTARY_PROFILE:?Set the name of a notarytool keychain profile}"
src=$(cd "$1" && pwd -P)
scripts=$(cd "$(dirname "$0")" && pwd -P)
mkdir "$2"
out=$(cd "$2" && pwd -P)
for cpu in x86_64 aarch64; do
    setup="$src/locker-desktop-macos-$cpu.run"
    dest="$out/$cpu"
    mkdir "$dest"
    line=$(LC_ALL=C awk '/^__LOCKER_PAYLOAD__$/ { print NR + 1; exit }' "$setup")
    [ -n "$line" ]
    expected=$(LC_ALL=C awk -F"'" '/^id=/ {print $2; exit}' "$setup")
    tail -n "+$line" "$setup" > "$dest/payload.tgz"
    actual=$(shasum -a 256 "$dest/payload.tgz" | awk '{ print $1 }')
    [ "$expected" = "$actual" ] || { echo "Payload checksum mismatch" >&2; exit 1; }
    # Only the two native Mac executables need Developer ID signing.
    tar -xzf "$dest/payload.tgz" -C "$dest" './Locker Desktop.app/*' ./locker
    rm "$dest/payload.tgz"
    app="$dest/Locker Desktop.app"
    arch=$cpu
    if [ "$cpu" = aarch64 ]; then arch=arm64; fi
    # -verify_arch consumes every subsequent argument as an architecture.
    # Require exactly one slice of the requested CPU before using the identity.
    for binary in "$app/Contents/MacOS/locker-desktop" "$dest/locker"; do
        slices=$(lipo -archs "$binary")
        if [ "$slices" != "$arch" ]; then
            echo "Expected $arch, found $slices in $binary" >&2
            exit 1
        fi
    done
    # The private umask strips execute bits required by Apple's distribution check.
    chmod 755 "$app/Contents/MacOS/locker-desktop" "$dest/locker"
    codesign --force --timestamp --options runtime --identifier wiki.locker.cli --sign "$DEVELOPER_ID_APPLICATION" "$dest/locker"
    codesign --verify --strict --verbose=2 "$dest/locker"
    codesign --force --timestamp --options runtime --sign "$DEVELOPER_ID_APPLICATION" "$app"
    codesign --verify --deep --strict --verbose=2 "$app"
    # codesign also passes a program whose code it wrote its own header over.
    python3 "$scripts/mac_header.py" --signed "$dest/locker" "$app/Contents/MacOS/locker-desktop"
    # Submit the CLI with the app. Only the app can carry a stapled ticket.
    archive="$out/Locker-$cpu.zip"
    ditto -c -k --norsrc --keepParent "$dest" "$archive"
    xcrun notarytool submit "$archive" --keychain-profile "$NOTARY_PROFILE" --wait
    xcrun stapler staple "$app"
    xcrun stapler validate "$app"
    codesign --verify --deep --strict --verbose=2 "$app"
    codesign --verify --strict --check-notarization --verbose=2 "$dest/locker"
    if command -v syspolicy_check >/dev/null; then syspolicy_check distribution "$app"; fi
    spctl --assess --type execute --verbose=2 "$app"
    rm "$archive"
done
python3 "$scripts/desktop-unix.py" "$VERSION" --repack-mac "$src" "$out"
for cpu in x86_64 aarch64; do
    bash "$scripts/package-macos.sh" "$out" "$cpu" "$VERSION"
done

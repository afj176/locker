#!/bin/sh
# On a trusted Mac, use a Developer ID Application identity and a stored
# notarytool keychain profile. The Windows packager consumes the resulting apps.
set -eu
umask 077
[ "$#" -eq 2 ] || { echo "Usage: sh $0 DESKTOP_DIST NEW_OUTPUT_DIR" >&2; exit 2; }
[ "$(uname -s)" = Darwin ] || { echo "Requires macOS and Xcode tools" >&2; exit 1; }
: "${DEVELOPER_ID_APPLICATION:?Set the Developer ID Application signing identity}"
: "${NOTARY_PROFILE:?Set the name of a notarytool keychain profile}"
src=$(cd "$1" && pwd -P)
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
    # Extract only the app from a trusted package built for this version.
    tar -xzf "$dest/payload.tgz" -C "$dest" './Locker Desktop.app/*'
    rm "$dest/payload.tgz"
    app="$dest/Locker Desktop.app"
    arch=$cpu
    if [ "$cpu" = aarch64 ]; then arch=arm64; fi
    lipo -verify_arch "$arch" "$app/Contents/MacOS/locker-desktop"
    codesign --force --timestamp --options runtime --sign "$DEVELOPER_ID_APPLICATION" "$app"
    codesign --verify --deep --strict --verbose=2 "$app"
    ditto -c -k --keepParent "$app" "$dest/Locker.zip"
    xcrun notarytool submit "$dest/Locker.zip" --keychain-profile "$NOTARY_PROFILE" --wait
    xcrun stapler staple "$app"
    xcrun stapler validate "$app"
    codesign --verify --deep --strict --verbose=2 "$app"
    spctl --assess --type execute --verbose=2 "$app"
    rm "$dest/Locker.zip"
done
echo "Return both architecture directories to the release builder for -SignedMacApps."

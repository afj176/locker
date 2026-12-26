#!/bin/bash
# Run after the signing keychain has been deleted. No private keys required.
set -euo pipefail
: "${APPLE_TEAM_ID:?Missing verification team}"
echo "### Apple verification for $GITHUB_SHA" >> "$GITHUB_STEP_SUMMARY"
for cpu in x86_64 aarch64; do
    arch=$cpu
    if [[ "$cpu" == aarch64 ]]; then arch=arm64; fi
    pkg="signed/locker-desktop-macos-$cpu.pkg"
    details=$(pkgutil --check-signature "$pkg")
    grep -Eq "1[.] Developer ID Installer: .+ \($APPLE_TEAM_ID\)$" <<< "$details"
    grep -Fq 'Signed with a trusted timestamp' <<< "$details"
    xcrun stapler validate "$pkg"
    spctl --assess --type install --verbose=2 "$pkg"
    for file in "$pkg" "${pkg%.pkg}.run"; do
        digest=$(shasum -a 256 "$file" | awk '{print $1}')
        echo "- $(basename "$file") SHA-256 $digest" >> "$GITHUB_STEP_SUMMARY"
        echo "${cpu}_${file##*.}=$digest" >> "$GITHUB_OUTPUT"
    done
    app="signed/$cpu/Locker Desktop.app"
    cli="signed/$cpu/locker"
    for file in "$app/Contents/MacOS/locker-desktop" "$cli"; do
        [[ "$(lipo -archs "$file")" == "$arch" ]]
        details=$(codesign --display --verbose=4 "$file" 2>&1)
        grep -Fxq "TeamIdentifier=$APPLE_TEAM_ID" <<< "$details"
        grep -q '^Authority=Developer ID Application:' <<< "$details"
        grep -q '^Timestamp=.' <<< "$details"
        grep -Fq '(runtime)' <<< "$details"
        digest=$(shasum -a 256 "$file" | awk '{print $1}')
        echo "- $arch $(basename "$file") SHA-256 $digest" >> "$GITHUB_STEP_SUMMARY"
    done
    codesign --verify --strict --deep "$app"
    codesign --verify --strict --check-notarization "$cli"
    xcrun stapler validate "$app"
    spctl --assess --type execute "$app"
    echo "Verified $arch Developer ID, hardened runtime, timestamps, app and package tickets, CLI notarization and Gatekeeper." | tee -a "$GITHUB_STEP_SUMMARY"
done

#!/bin/bash
# Run after the signing keychain has been deleted. No private keys required.
set -euo pipefail
: "${APPLE_TEAM_ID:?Missing verification team}"
echo "### Apple verification for $GITHUB_SHA" >> "$GITHUB_STEP_SUMMARY"
for cpu in x86_64 aarch64; do
    arch=$cpu
    if [[ "$cpu" == aarch64 ]]; then arch=arm64; fi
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
    echo "Verified $arch Developer ID, hardened runtime, timestamps, app ticket, CLI notarization and Gatekeeper." | tee -a "$GITHUB_STEP_SUMMARY"
done

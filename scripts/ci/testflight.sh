#!/bin/bash
# Archive Locker Remote for iOS, sign it with the certificates Apple manages for
# the team, and upload it to App Store Connect, where it appears under
# TestFlight. Needs a Mac with Xcode, the core built by mobile/build-core.ps1
# -Ios, and an App Store Connect API key that may manage apps.
set -euo pipefail
fail() { echo "$1" >&2; exit 1; }
[[ "${VERSION:-}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail 'Set VERSION to a three-part version'
[[ "${TEAM:-}" =~ ^[A-Z0-9]{10}$ ]] || fail 'Set TEAM to the ten-character Apple team ID'
[[ "${ASC_KEY_ID:-}" =~ ^[A-Z0-9]+$ ]] || fail 'Set ASC_KEY_ID'
[[ "${ASC_ISSUER_ID:-}" =~ ^[0-9a-fA-F-]+$ ]] || fail 'Set ASC_ISSUER_ID'
[[ -n "${ASC_PRIVATE_KEY:-}" ]] || fail 'Set ASC_PRIVATE_KEY to the text of the .p8 key file'
[[ "${ATTEMPT:-1}" =~ ^[1-9][0-9]?$ ]] || fail 'ATTEMPT must be between 1 and 99'

# The same number scripts/ci/build-number.ps1 gives the Android build.
IFS=. read -r major minor patch <<< "$VERSION"
build=$(( (10#$major * 1000000 + 10#$minor * 1000 + 10#$patch) * 100 + ${ATTEMPT:-1} ))

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
key="$work/AuthKey_$ASC_KEY_ID.p8"
( umask 077; printf '%s\n' "$ASC_PRIVATE_KEY" > "$key" )
sign=(-allowProvisioningUpdates -authenticationKeyPath "$key"
      -authenticationKeyID "$ASC_KEY_ID" -authenticationKeyIssuerID "$ASC_ISSUER_ID")

cd "$(dirname "$0")/../../mobile/ios"
command -v xcodegen > /dev/null || brew install xcodegen
xcodegen generate
xcodebuild -project LockerRemote.xcodeproj -scheme LockerRemote -configuration Release \
    -destination 'generic/platform=iOS' -archivePath "$work/LockerRemote.xcarchive" "${sign[@]}" \
    DEVELOPMENT_TEAM="$TEAM" CODE_SIGN_STYLE=Automatic \
    MARKETING_VERSION="$VERSION" CURRENT_PROJECT_VERSION="$build" archive

cat > "$work/export.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>method</key><string>app-store-connect</string>
    <key>destination</key><string>upload</string>
    <key>teamID</key><string>$TEAM</string>
    <key>signingStyle</key><string>automatic</string>
    <key>manageAppVersionAndBuildNumber</key><false/>
</dict>
</plist>
PLIST
xcodebuild -exportArchive -archivePath "$work/LockerRemote.xcarchive" \
    -exportOptionsPlist "$work/export.plist" -exportPath "$work/export" "${sign[@]}"

text="Uploaded Locker Remote $VERSION (build $build) to App Store Connect."
echo "$text"
if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then printf '### TestFlight\n%s\n' "$text" >> "$GITHUB_STEP_SUMMARY"; fi

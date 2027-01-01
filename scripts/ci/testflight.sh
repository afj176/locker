#!/bin/bash
# Archive Locker Remote for iOS and upload it to App Store Connect, where it
# appears under TestFlight. Needs a Mac with Xcode, the core built by
# mobile/build-core.ps1 -Ios, and an App Store Connect API key that may manage
# apps.
#
# The archive is built unsigned, and exporting it signs it for distribution with
# the certificate and profile Apple manages for the team. Signing the archive
# itself makes Xcode ask Apple for a development profile, and Apple refuses one
# to a team with no registered device.
#
# With `archive` as its argument the script stops once the archive is built.
# That needs no Apple account, so mobile.yml runs it on every pull request.
#
# From April 2027 Apple takes only uploads built with the iOS 27 SDK or later,
# which comes with Xcode 27. The script refuses an archive built with an older one.
set -euo pipefail
fail() { echo "$1" >&2; exit 1; }
only=${1-}
[[ -z "$only" || "$only" == archive ]] || fail 'Usage: testflight.sh [archive]'
[[ "${VERSION:-}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail 'Set VERSION to a three-part version'
[[ "${ATTEMPT:-1}" =~ ^[1-9][0-9]?$ ]] || fail 'ATTEMPT must be between 1 and 99'
if [[ -z "$only" ]]; then
    [[ "${TEAM:-}" =~ ^[A-Z0-9]{10}$ ]] || fail 'Set TEAM to the ten-character Apple team ID'
    [[ "${ASC_KEY_ID:-}" =~ ^[A-Z0-9]+$ ]] || fail 'Set ASC_KEY_ID'
    [[ "${ASC_ISSUER_ID:-}" =~ ^[0-9a-fA-F-]+$ ]] || fail 'Set ASC_ISSUER_ID'
    [[ -n "${ASC_PRIVATE_KEY:-}" ]] || fail 'Set ASC_PRIVATE_KEY to the text of the .p8 key file'
fi

# The same number scripts/ci/build-number.ps1 gives the Android build.
IFS=. read -r major minor patch <<< "$VERSION"
build=$(( (10#$major * 1000000 + 10#$minor * 1000 + 10#$patch) * 100 + ${ATTEMPT:-1} ))

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
archive="$work/LockerRemote.xcarchive"

cd "$(dirname "$0")/../../mobile/ios"
command -v xcodegen > /dev/null || brew install xcodegen
xcodegen generate
xcodebuild -project LockerRemote.xcodeproj -scheme LockerRemote -configuration Release \
    -destination 'generic/platform=iOS' -archivePath "$archive" CODE_SIGNING_ALLOWED=NO \
    MARKETING_VERSION="$VERSION" CURRENT_PROJECT_VERSION="$build" archive
app="$archive/Products/Applications/Locker Remote.app"
[[ -f "$app/Info.plist" ]] || fail 'The archive holds no app'
[[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Info.plist") == "$VERSION" ]] ||
    fail 'The archived app has the wrong version'
[[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$app/Info.plist") == "$build" ]] ||
    fail 'The archived app has the wrong build number'
# What Xcode wrote into the app, which is what Apple reads.
sdk=$(/usr/libexec/PlistBuddy -c 'Print :DTPlatformVersion' "$app/Info.plist" 2> /dev/null || true)
[[ "$sdk" =~ ^([0-9]+)(\.[0-9]+)*$ ]] || fail 'The archived app does not say which iOS SDK built it'
(( BASH_REMATCH[1] >= 27 )) ||
    fail "The app was built with the iOS $sdk SDK. Apple needs 27 or later: build with Xcode 27, on GitHub the xcode-27 runner"
echo "Built with the iOS $sdk SDK, $(xcodebuild -version | tr '\n' ' ')"
if [[ -n "$only" ]]; then
    echo "Archived Locker Remote $VERSION (build $build). Nothing was signed or uploaded."
    exit 0
fi

key="$work/AuthKey_$ASC_KEY_ID.p8"
( umask 077; printf '%s\n' "$ASC_PRIVATE_KEY" > "$key" )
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
xcodebuild -exportArchive -archivePath "$archive" \
    -exportOptionsPlist "$work/export.plist" -exportPath "$work/export" \
    -allowProvisioningUpdates -authenticationKeyPath "$key" \
    -authenticationKeyID "$ASC_KEY_ID" -authenticationKeyIssuerID "$ASC_ISSUER_ID"

text="Uploaded Locker Remote $VERSION (build $build) to App Store Connect."
echo "$text"
if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then printf '### TestFlight\n%s\n' "$text" >> "$GITHUB_STEP_SUMMARY"; fi

#!/bin/bash
# Run only on a disposable GitHub-hosted Mac in the protected Apple job.
set -euo pipefail
umask 077
keychain="$RUNNER_TEMP/locker.keychain-db"
cert="$RUNNER_TEMP/developer-id.p12"
: "${APPLE_INSTALLER_P12_BASE64:?Missing Developer ID Installer export}"
: "${APPLE_INSTALLER_P12_PASSWORD:?Missing Installer export password}"
: "${DEVELOPER_ID_INSTALLER:?Missing Installer identity}"
password=$(openssl rand -hex 32)
trap 'rm -f "$cert"; security delete-keychain "$keychain" || true' EXIT
printf '%s' "$APPLE_P12_BASE64" | base64 -D > "$cert"
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 7200 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$cert" -k "$keychain" -P "$APPLE_P12_PASSWORD" -T /usr/bin/codesign
printf '%s' "$APPLE_INSTALLER_P12_BASE64" | base64 -D > "$cert"
security import "$cert" -k "$keychain" -P "$APPLE_INSTALLER_P12_PASSWORD" -T /usr/bin/productbuild
unset APPLE_INSTALLER_P12_BASE64 APPLE_INSTALLER_P12_PASSWORD
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
security list-keychains -d user -s "$keychain"
security default-keychain -d user -s "$keychain"
rm -f "$cert"
export NOTARY_PROFILE=locker-ci
xcrun notarytool store-credentials "$NOTARY_PROFILE" --apple-id "$APPLE_ID" \
    --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_PASSWORD"
unset APPLE_P12_BASE64 APPLE_P12_PASSWORD APPLE_APP_PASSWORD APPLE_ID
sh scripts/sign-desktop-macos.sh unsigned signed

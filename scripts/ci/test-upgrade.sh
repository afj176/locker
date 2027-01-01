#!/bin/bash
# Nonprivileged hosted smoke test with an isolated home and no release credentials.
set -euo pipefail
umask 077
test "$(id -u)" != 0
root=$(mktemp -d /tmp/locker-upgrade.XXXXXXXXXX)
profile_loaded=0
cleanup() {
  local status=$?
  if (( profile_loaded )); then
    sudo -n apparmor_parser -R -K "$root/runtime.profile" || status=1
  fi
  rm -rf -- "$root"
  exit "$status"
}
trap cleanup EXIT
export HOME="$root/home" XDG_DATA_HOME="$root/home/.local/share"

# Ubuntu 24.04 restricts user namespace mappings by default. Scope permission
# to the runtime in this job's private installation, including its upgrades.
# Never change the host sysctl or run an installer or test as root.
policy=/proc/sys/kernel/apparmor_restrict_unprivileged_userns
if [[ ${RUNNER_ENVIRONMENT:-} == github-hosted && -r $policy && $(<"$policy") == 1 ]]; then
  cat > "$root/runtime.profile" <<EOF
abi <abi/4.0>,
profile locker-upgrade-${root##*.} "$HOME/.local/share/locker/releases/*/locker-runtime-v1" flags=(unconfined) {
  userns,
}
EOF
  sudo -n apparmor_parser -a -K "$root/runtime.profile"
  profile_loaded=1
  echo "Loaded the temporary Locker runtime user namespace profile"
fi
unset LOCKER_NO_UPDATE LOCKER_EXPECTED_VERSION LOCKER_VERIFIED_INSTALL
mkdir -p "$HOME" "$root/feed/latest/download"
bundle=locker-desktop-linux-x86_64.run
base=https://github.com/afj176/locker/releases/download
legacy=locker-desktop-release.json
latest="$root/feed/latest/download"
cli="$HOME/.local/bin/locker"
fetch() {
  curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 --max-time 120 -o "$2" "$1"
}
# Known-good bootstrap hash independently checked against the published release.
fetch "$base/v0.2.14/$bundle" "$root/start.run"
echo "f6d4b7db6430dd685644d619b0dd75eeab4020025ed7cd0de91939060cdfdbfd  $root/start.run" | sha256sum -c -
sh "$root/start.run" --install-only
test "$("$cli" --version)" = 'locker 0.2.14'
bridge=$(python3 -c 'import json;print(json.load(open("packaging/desktop-trust.json"))["bridge"])')
[[ $bridge =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && $VERSION =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
mkdir -p "$root/feed/download/v$bridge" "$root/feed/download/v$VERSION"
# 0.2.14 and earlier reach the cloud key through the bridge release. They read
# its manifest from the latest release, where each release carries it forward,
# and only the workstation key can sign it. That manifest has an end date. Past
# it 0.2.14 refuses the manifest, and such an installation needs an installer
# run by hand. The test then runs the bridge installer that way, so what follows
# stays the same. BRIDGE_ENDED=1 rehearses that day before it comes.
fetch "https://github.com/afj176/locker/releases/latest/download/$legacy" "$latest/$legacy"
fetch "$base/v$bridge/$bundle" "$root/feed/download/v$bridge/$bundle"
cp target/verified/locker-desktop-v2.json "$latest/"
cp "target/verified/$bundle" "$root/feed/download/v$VERSION/"
ended=0
by_hand=0
if [[ -n ${BRIDGE_ENDED:-} ]]; then
  by_hand=1
elif "$cli" update --from "$root/feed" > "$root/result" 2>&1; then
  cat "$root/result"
elif grep -F 'signed release metadata expired' "$root/result"; then
  ended=1
  by_hand=1
else
  cat "$root/result"
  exit 1
fi
if (( by_hand )); then
  test "$("$cli" --version)" = 'locker 0.2.14'
  # The digest the bridge manifest signs for this file, checked as the one above.
  echo "58ba7470904d645b267dac17646699b17feac7961a3afae3d56c2b0978c75186  $root/feed/download/v$bridge/$bundle" | sha256sum -c -
  sh "$root/feed/download/v$bridge/$bundle" --install-only
  test "$("$cli" --version)" = "locker $bridge"
  echo "0.2.14 reached $bridge by its installer, not by an update"
  # An installation made by hand reads github.com. This update moves it to the feed.
  "$cli" update --from "$root/feed"
else
  test "$("$cli" --version)" = "locker $bridge"
fi
"$cli" update --auto on
"$cli" __locker_update
test "$("$cli" --version)" = "locker $VERSION"
"$cli" update --status --json | python3 -c 'import sys,json; s=json.load(sys.stdin); assert s["automatic"] and s["desktop"]'
# A manifest older than the installation must not bring it back. The bridge
# manifest is the older one at hand. Past its end date it is refused for that.
cp "$latest/$legacy" "$latest/locker-desktop-v2.json"
if "$cli" update > "$root/result" 2>&1; then exit 1; fi
if (( ended )); then
  grep -F 'signed release metadata expired' "$root/result"
else
  grep -F 'refusing rollback' "$root/result"
fi
test "$("$cli" --version)" = "locker $VERSION"
echo "Upgrade from 0.2.14 through $bridge to $VERSION passed"

# The install commands on locker.wiki run this same installer for the command
# without the app. The installed command then follows the same signed releases.
"$cli" uninstall
[[ ! -e $cli && ! -L $cli ]]
LOCKER_CLI_ONLY=1 sh "target/verified/$bundle" --install-only
test "$("$cli" --version)" = "locker $VERSION"
for left in "$HOME/.local/bin/locker-desktop" "$HOME/.local/share/applications/locker-desktop.desktop"; do
  [[ ! -e $left && ! -L $left ]]
done
"$cli" update --status --json | python3 -c 'import sys,json; s=json.load(sys.stdin); assert s["automatic"] and not s["desktop"]'
cp target/verified/locker-desktop-v2.json "$latest/"
"$cli" update --check --from "$root/feed" | grep -Fx "Locker $VERSION is current"
echo "Install of $VERSION without the app passed"

# The same installer adds the app. Someone then removes the app by hand and
# runs the install command. It must finish, and leave an installation without
# the app.
sh "target/verified/$bundle" --install-only
"$cli" update --status --json | python3 -c 'import sys,json; assert json.load(sys.stdin)["desktop"]'
rm "$HOME/.local/bin/locker-desktop"
LOCKER_CLI_ONLY=1 sh "target/verified/$bundle" --install-only
test "$("$cli" --version)" = "locker $VERSION"
[[ ! -e $HOME/.local/bin/locker-desktop && ! -L $HOME/.local/bin/locker-desktop ]]
"$cli" update --status --json | python3 -c 'import sys,json; assert not json.load(sys.stdin)["desktop"]'
echo "Install of $VERSION over an app that was removed passed"

#!/bin/bash
# Locker on a stock Ubuntu 24.04 machine, which refuses user namespaces to
# programs without an AppArmor profile. Built from this checkout and laid out
# like an install: the isolation check must fail and name the fix, the fix must
# be the one command the handbook gives, and a project must then build and run.
# Hosted runners only: the fix writes a profile to /etc/apparmor.d.
set -euo pipefail
umask 077
[[ ${RUNNER_ENVIRONMENT:-} == github-hosted ]] || { echo 'Only for GitHub-hosted runners: this changes the machine it runs on' >&2; exit 1; }
test "$(id -u)" != 0
switch=/proc/sys/kernel/apparmor_restrict_unprivileged_userns
[[ -r $switch && $(<"$switch") == 1 ]] || { echo "$switch is not 1 here: this runner no longer shows what Ubuntu users meet" >&2; exit 1; }
repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d /tmp/locker-userns.XXXXXXXXXX)
profile="/etc/apparmor.d/locker-$(id -u)"
cli=
cleanup() {
  local status=$?
  if [[ -n $cli ]]; then "$cli" down -p shop > /dev/null 2>&1 || :; fi
  if [[ -f $profile ]]; then sudo apparmor_parser -R "$profile" || :; sudo rm -f "$profile"; fi
  rm -rf -- "$work"
  exit "$status"
}
trap cleanup EXIT

cd "$repo"
cargo build --locked -p locker -p locker-runtime -p locker-images
cargo test --locked -p locker-runtime --lib userns

# Where the installer puts a release, under the name it gives the runtime.
id=$(sha256sum target/debug/locker | cut -d ' ' -f 1)
release="$HOME/.local/share/locker/releases/$id"
mkdir -p "$release" "$HOME/.local/bin"
install -m 755 target/debug/locker target/debug/locker-project target/debug/locker-images "$release/"
install -m 755 target/debug/locker-runtime "$release/locker-runtime-v1"
echo "$id" > "$release/.locker-release"
check() { "$release/locker" run --builtin true; }

echo '=== Without a profile: the installer check fails and names the fix ==='
before=$(sudo dmesg | wc -l)
if check 2> "$work/refused"; then echo 'The isolation check passed without a profile' >&2; exit 1; fi
cat "$work/refused"
grep -qxF "  $release/locker apparmor | sudo sh" "$work/refused"
echo '--- what the kernel refused ---'
sudo dmesg | tail -n "+$((before + 1))" | grep -i 'apparmor="DENIED"' |
  sed -E 's/^\[[^]]*\] //; s/audit\([^)]*\): //; s/ pid=[0-9]+//' | sort | uniq -c | head -n 10 || echo nothing

echo '=== The fix, as the handbook gives it ==='
"$release/locker" apparmor
"$release/locker" apparmor | sudo sh
test -f "$profile"

echo '=== With the profile: install, build and run a project ==='
check
ln -s "$release/locker" "$HOME/.local/bin/locker"
cli="$HOME/.local/bin/locker"
mkdir -p "$work/shop"
cp packaging/smoke/locker.toml "$work/shop/locker.toml"
"$cli" up -f "$work/shop/locker.toml"
page=
for _ in $(seq 30); do
  page=$(curl -fsS --max-time 2 http://127.0.0.1:18091/ || :)
  [[ $page != 'Locker unpacked' ]] || break
  sleep 1
done
[[ $page == 'Locker unpacked' ]]
"$cli" ps -p shop
"$cli" down -p shop

echo '=== The undo line from the script puts the refusal back ==='
sudo apparmor_parser -R "$profile" && sudo rm "$profile"
if check 2> /dev/null; then echo 'The isolation check still passed after the undo' >&2; exit 1; fi
echo 'Ubuntu refuses Locker without the profile and runs it with the profile'

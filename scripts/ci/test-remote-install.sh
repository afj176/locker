#!/bin/bash
# What Locker Desktop's Runtime does to a machine over SSH, on a stock Ubuntu
# 24.04 machine, which refuses user namespaces to programs without an AppArmor
# profile. The script is the one Desktop sends, desktop/src/runtime.sh, and the
# release is a published node archive. The first install has to stop at its
# isolation check and answer with one command that works when pasted into a
# terminal, with nothing of the failed install left to lean on. After it the
# install, the next update and a cluster node's own folder all have to pass.
# Hosted runners only: the command writes a profile to /etc/apparmor.d.
set -euo pipefail
umask 077
fail() { echo "FAILED: $*" >&2; exit 1; }
[[ ${RUNNER_ENVIRONMENT:-} == github-hosted ]] || fail 'only for GitHub-hosted runners: this changes the machine it runs on'
test "$(id -u)" != 0
switch=/proc/sys/kernel/apparmor_restrict_unprivileged_userns
[[ -r $switch && $(<"$switch") == 1 ]] || fail "$switch is not 1 here: this runner no longer shows what Ubuntu users meet"
repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d /tmp/locker-remote-install.XXXXXXXXXX)
name="locker-remote-$(id -u)"
profile="/etc/apparmor.d/$name"
engine="$HOME/.locker/engine"
cli="$HOME/.local/bin/locker"
cleanup() {
  local status=$?
  if (( status )); then
    echo '--- what the kernel refused ---'
    sudo dmesg | grep -i 'apparmor="DENIED"' | tail -n 12 || :
  fi
  if [[ -x $cli ]]; then "$cli" down -p shop > /dev/null 2>&1 || :; fi
  if [[ -f $profile ]]; then sudo apparmor_parser -R "$profile" || :; sudo rm -f "$profile"; fi
  rm -rf -- "$work"
  exit "$status"
}
trap cleanup EXIT
loaded() { sudo grep -qx "$name (unconfined)" /sys/kernel/security/apparmor/profiles; }
if [[ -e $HOME/.locker || -e $cli || -e /usr/bin/locker || -e $profile ]] || loaded; then fail 'this machine already has a Locker'; fi

# A published release, pinned by the digest GitHub lists for the file. Desktop
# sends the same digest with the archive, after checking the release signature.
version=0.2.23
archive="$work/locker-node-$version-linux-x86_64.tgz"
digest=efa2768fb849ac473c6bd2a5812126583a9b227db80c5153bb0f04be4def75f6
curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 --max-time 120 -o "$archive" \
  "https://github.com/afj176/locker/releases/download/v$version/${archive##*/}"
echo "$digest  $archive" | sha256sum -c -

# As Desktop sends it: the script is the program of `sh -c` and its operands
# follow. Only the SSH connection is missing.
script=$(tr -d '\r' < "$repo/desktop/src/runtime.sh")
remote() { sh -c "$script" locker "$@"; }
inspected() {
  local said
  said=$(remote inspect "$1" "$2")
  echo "$said"
  [[ $said =~ ^x86_64\ $3\ (off|unavailable)\ $4$ ]] || fail "inspect $1 $2 said: $said"
}
check() { "$1" run --builtin true; }

echo '=== A machine without Locker ==='
inspected host host 'none none' 'no host own'

echo '=== The first install stops at the isolation check and answers with one command ==='
remote stage host host none "$version" "$digest" < "$archive" > "$work/answer"
cat "$work/answer"
[[ $(head -n 1 "$work/answer") == apparmor ]] || fail 'the install did not answer with the AppArmor step'
# The release was unpacked into a slot that is gone now. The answer may not point into it.
[[ -d $engine/releases && -z $(ls -A "$engine/releases") ]] || fail 'the failed install left a slot behind'
if grep -E 'slot\.|locker apparmor' "$work/answer"; then fail 'the answer names the removed slot'; fi
# The command is the one indented line, with a blank line on each side.
[[ $(grep -c '^  ' "$work/answer") == 1 ]] || fail 'expected one command'
grep -B 1 -A 1 '^  ' "$work/answer" | grep -c '^$' | grep -qx 2 || fail 'the command is not set apart'
command=$(grep '^  ' "$work/answer")
command=${command#  }

echo '=== The command, pasted into a terminal ==='
# A person's terminal on Ubuntu runs bash.
bash -c "$command"
sudo cat "$profile"
diff <(sudo cat "$profile") - <<EOF || fail 'the command wrote another profile'
abi <abi/4.0>,
profile $name "$HOME/.locker/{engine,fleets/*/*/engine}/releases/*/locker{,-project,-images,-runtime-v1}" flags=(unconfined) {
  userns,
}
EOF
loaded || fail 'the profile is not loaded'
# Pasting it again, into another shell, changes nothing.
sudo cat "$profile" > "$work/first"
sh -c "$command"
sudo cmp "$profile" "$work/first"
loaded || fail 'the profile is not loaded after the second paste'

echo '=== The same install again passes, and is switched on ==='
slot=$(remote stage host host none "$version" "$digest" < "$archive")
[[ $slot =~ ^slot\.[A-Za-z0-9]{8}$ ]] || fail "staging answered: $slot"
[[ $(remote activate host host none "$slot" "$version") == activated ]] || fail 'the release was not switched on'
inspected host host "$version none" 'yes host own'
[[ $("$cli" --version) == "locker $version" && $(readlink -f "$cli") == "$engine/releases/$slot/locker" ]] || fail 'the command is not the staged release'

echo '=== A project builds and runs from the installed release ==='
check "$engine/current/locker"
mkdir "$work/shop"
cp "$repo/packaging/smoke/locker.toml" "$work/shop/locker.toml"
"$cli" up -f "$work/shop/locker.toml"
page=
for _ in $(seq 30); do
  page=$(curl -fsS --max-time 2 http://127.0.0.1:18091/ || :)
  [[ $page != 'Locker unpacked' ]] || break
  sleep 1
done
[[ $page == 'Locker unpacked' ]] || fail 'the project does not answer'
"$cli" ps -p shop
"$cli" down -p shop

echo '=== The next update lands in a new slot, under the same profile ==='
next=$(remote stage host host "$version" "$version" "$digest" < "$archive")
[[ $next =~ ^slot\.[A-Za-z0-9]{8}$ && $next != "$slot" ]] || fail "staging answered: $next"
[[ $(remote activate host host "$version" "$next" "$version") == activated ]] || fail 'the update was not switched on'
[[ $(readlink -f "$cli") == "$engine/releases/$next/locker" ]] || fail 'the command is not the new slot'
check "$cli"
inspected host host "$version $version" 'yes host own'

echo '=== A cluster node keeps its releases in its own folder, under the same profile ==='
# The folder Desktop makes for one voter of one operator. Staging needs no running voter.
pin=$(printf 'A%.0s' {1..43})
node="$HOME/.locker/fleets/$pin/atlas-1"
mkdir -p "$node"
: > "$node/desktop-managed"
: > "$node/node.locker-id"
staged=$(remote stage "$pin" atlas-1 "$version" "$version" "$digest" < "$archive")
[[ $staged =~ ^slot\.[A-Za-z0-9]{8}$ ]] || fail "staging answered: $staged"
check "$node/engine/releases/$staged/locker"

echo '=== Without the profile both folders are refused again, and the answer is the same command ==='
sudo apparmor_parser -R "$profile" && sudo rm "$profile"
if check "$cli" 2> /dev/null; then fail 'the machine folder passed without the profile'; fi
if check "$node/engine/releases/$staged/locker" 2> /dev/null; then fail 'the node folder passed without the profile'; fi
remote stage "$pin" atlas-1 "$version" "$version" "$digest" < "$archive" > "$work/again"
diff "$work/answer" "$work/again" || fail 'a cluster node got another answer'
[[ $(ls "$node/engine/releases") == "$staged" ]] || fail 'the refused update left a slot behind'

echo '=== A home folder the command cannot carry gets the handbook instead ==='
mkdir "$work/odd home"
HOME="$work/odd home" remote stage host host none "$version" "$digest" < "$archive" > "$work/odd"
cat "$work/odd"
[[ $(head -n 1 "$work/odd") == apparmor ]] || fail 'the install did not answer with the AppArmor step'
grep -qF 'Add the profile by hand: https://locker.wiki/docs/desktop/#runtime' "$work/odd" || fail 'no handbook address'
if grep -E 'printf|sudo' "$work/odd"; then fail 'a command was offered for a folder it cannot carry'; fi
echo 'Desktop installs and updates Locker on Ubuntu after the one command its failed install shows'

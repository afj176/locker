#!/bin/bash
# The Debian package on a stock Ubuntu 24.04 machine, which refuses user
# namespaces to programs without an AppArmor profile. The package has to bring
# the profile, a project has to build and run from program files that only
# root can write, an update must not reach for the network, and removing the
# package has to take the profile with it and leave the account's data alone.
# The package is in target/desktop-dist.
# Hosted runners only: this installs a system package on the machine it runs on.
set -euo pipefail
umask 077
fail() { echo "FAILED: $*" >&2; exit 1; }
[[ ${RUNNER_ENVIRONMENT:-} == github-hosted ]] || fail 'only for GitHub-hosted runners: this changes the machine it runs on'
test "$(id -u)" != 0
switch=/proc/sys/kernel/apparmor_restrict_unprivileged_userns
[[ -r $switch && $(<"$switch") == 1 ]] || fail "$switch is not 1 here: this runner no longer shows what Ubuntu users meet"
repo=$(cd "$(dirname "$0")/../.." && pwd)
cd "$repo"
version=${VERSION:-$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["workspace"]["package"]["version"])')}
package="$repo/target/desktop-dist/locker-desktop-linux-$(uname -m).deb"
profile=/etc/apparmor.d/locker
data="$HOME/.local/share/locker"
work=$(mktemp -d /tmp/package-test.XXXXXXXXXX)
cleanup() {
  local status=$?
  if command -v locker > /dev/null; then locker down -p shop > /dev/null 2>&1 || :; fi
  rm -rf -- "$work"
  exit "$status"
}
trap cleanup EXIT
loaded() { sudo grep -qx 'locker (unconfined)' /sys/kernel/security/apparmor/profiles; }
# Every path with Locker's name in it, where a package keeps its files.
# A path that goes away while find reads the machine is not a failure.
named() {
  { sudo find /etc /usr /var -xdev \( -path /var/lib/docker -o -path /var/lib/containerd \) -prune \
    -o -iname '*locker*' -print || :; } | sort
}
if command -v locker || [[ -e $profile || -e $data ]] || loaded; then fail 'this machine already has a Locker'; fi
named > "$work/before"

echo '=== Install with apt, without the recommended packages ==='
sudo apt-get update -q
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "$package" strace
[[ $(locker --version) == "locker $version" ]] || fail "locker --version says $(locker --version)"
[[ $(stat -c %U /usr/lib/locker/locker-runtime-v1) == root && ! -w /usr/lib/locker/locker-runtime-v1 ]] || fail 'the programs are not read-only'

echo '=== The package brought the AppArmor profile ==='
sudo cmp "$profile" /usr/lib/locker/apparmor.profile
loaded || fail 'the profile is not loaded'
# What `locker apparmor` gives the other distributions is this same profile.
locker apparmor
locker apparmor | sudo sh
sudo cmp "$profile" /usr/lib/locker/apparmor.profile

echo '=== A project builds and runs from the read-only programs ==='
locker run --builtin true
mkdir "$work/shop"
cp packaging/smoke/locker.toml "$work/shop/locker.toml"
locker up -f "$work/shop/locker.toml"
page=
for _ in $(seq 30); do
  page=$(curl -fsS --max-time 2 http://127.0.0.1:18091/ || :)
  [[ $page != 'Locker unpacked' ]] || break
  sleep 1
done
[[ $page == 'Locker unpacked' ]] || fail 'the project does not answer'
locker ps -p shop
locker down -p shop
# The account holds projects and images, and nothing of an updater.
[[ -d $data/projects ]] || fail "no project data in $data"
if [[ -e $data/distribution.json || -e $data/releases || -e $HOME/.local/bin/locker ]]; then fail 'the package made a second copy in the account'; fi

echo '=== An update is left to apt, and opens no connection ==='
if strace -f -qq -e trace=execve,socket,connect -o "$work/calls" locker update 2> "$work/refused"; then fail 'locker update was accepted'; fi
cat "$work/refused"
grep -qF 'The package manager installs and updates it. Nothing was downloaded or changed.' "$work/refused" || fail 'another refusal'
# The trace has the start of the program, so it would have its connections too.
grep -q 'execve(' "$work/calls" || fail 'strace recorded nothing'
if grep 'AF_INET' "$work/calls"; then fail 'locker update reached for the network'; fi
if locker uninstall 2> "$work/refused"; then fail 'locker uninstall was accepted'; fi
cat "$work/refused"
grep -qF 'sudo apt remove locker-desktop. Nothing was removed.' "$work/refused" || fail 'another refusal'
[[ -z $(dpkg --verify locker-desktop) ]] || fail 'installed files changed'

echo '=== Remove with apt ==='
sudo dpkg -L locker-desktop > "$work/owned"
sudo apt-get remove -y locker-desktop
if dpkg-query -W locker-desktop 2> /dev/null; then fail 'dpkg still knows the package'; fi
# The shell remembers where it found a command it ran, so make it look again.
hash -r
if command -v locker || command -v locker-desktop; then fail 'a command is still on PATH'; fi
if [[ -e $profile ]] || loaded; then fail 'the AppArmor profile stayed'; fi
while IFS= read -r path; do
  if [[ -L $path || ( -e $path && ! -d $path ) ]]; then fail "left behind: $path"; fi
done < "$work/owned"
while IFS= read -r path; do
  dpkg -S -- "$path" > /dev/null 2>&1 || fail "left behind: $path"
done < <(named | comm -13 "$work/before" -)
# Projects, images and volumes belong to the account, not to the package.
[[ -d $data/projects ]] || fail 'removing the package took the account data'
rm -rf -- "$data"
echo "Ubuntu ran Locker $version from the package and removed it without a trace"

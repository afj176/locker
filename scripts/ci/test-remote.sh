#!/bin/bash
# The phone core against a real Locker install over real OpenSSH. Hosted runners
# only: this installs Locker, starts a project and lets the runner's account
# sign in to the machine's own SSH server with a password, so the core can add
# its device key the way the apps do. The machine is thrown away.
#
#   test-remote.sh            Locker from the .run file, in the account's home
#   test-remote.sh package    Locker from the .deb package, for every account
#
# With the package the script also checks what Locker Desktop's Runtime says of
# such a machine: the copy is the package manager's, and no release goes over it.
set -euo pipefail
umask 077
fail() { echo "FAILED: $*" >&2; exit 1; }
[[ ${RUNNER_ENVIRONMENT:-} == github-hosted ]] || fail 'only for GitHub-hosted runners: this changes the machine it runs on'
test "$(id -u)" != 0
kind=${1:-run}
[[ $kind == run || $kind == package ]] || fail "unknown kind of install: $kind"
repo=$(cd "$(dirname "$0")/../.." && pwd)
user=$(id -un)
work=$(mktemp -d /tmp/locker-remote.XXXXXXXXXX)
cli="$HOME/.local/bin/locker"
if [[ $kind == package ]]; then cli=/usr/bin/locker; fi
profile_loaded=0
cleanup() {
  local status=$?
  if (( status )); then
    echo '--- what the kernel refused ---'
    sudo -n dmesg | grep -i 'apparmor="DENIED"' | tail -n 12 || :
  fi
  if [[ -x $cli ]]; then "$cli" down -p shop || :; fi
  if (( profile_loaded )); then sudo -n apparmor_parser -R -K "$work/runtime.profile" || status=1; fi
  rm -rf -- "$work"
  exit "$status"
}
trap cleanup EXIT

# Ubuntu 24.04 restricts user namespace mappings by default. Allow them for the
# programs of this install only, as scripts/ci/test-upgrade.sh does for the
# runtime. The builder and the project supervisor make user namespaces as well.
# The package brings its own profile.
policy=/proc/sys/kernel/apparmor_restrict_unprivileged_userns
if [[ $kind == run && -r $policy && $(<"$policy") == 1 ]]; then
  cat > "$work/runtime.profile" <<EOF
abi <abi/4.0>,
profile locker-remote-${work##*.} "$HOME/.local/share/locker/releases/*/locker{,-project,-images,-runtime-v1}" flags=(unconfined) {
  userns,
}
EOF
  sudo -n apparmor_parser -a -K "$work/runtime.profile"
  profile_loaded=1
  echo 'Loaded the temporary user namespace profile for this Locker install'
fi

# A published release, pinned by the digest GitHub lists for the file. The
# packages came after 0.2.17, so the package is a later release.
fetch() {
  curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 --max-time 120 -o "$work/$2" \
    "https://github.com/afj176/locker/releases/download/v$1/$2"
  echo "$3  $work/$2" | sha256sum -c -
}
home_copy() { [[ -e $HOME/.local/bin/locker || -e $HOME/.locker/engine/current || -e $HOME/.local/share/locker/releases ]]; }

# The folder name is the project name. The service says a line for the log.
mkdir -p "$work/shop"
sed 's|^command = .*|command = ["sh", "-c", "echo shop is open; exec httpd -f -p 8000 -h /site"]|' \
  "$repo/packaging/smoke/locker.toml" > "$work/shop/locker.toml"
grep -q 'shop is open' "$work/shop/locker.toml"
if [[ $kind == run ]]; then
  bundle=locker-desktop-linux-x86_64.run
  fetch 0.2.17 "$bundle" 9d1a49b19530a9b7b62fd4fccfc6fd4a7a9463c666e0be81416e1c4766420b1e
  sh "$work/$bundle" "$work/shop/locker.toml"
else
  if home_copy || [[ -e $cli ]]; then fail 'this machine already has a Locker'; fi
  package=locker-desktop-linux-x86_64.deb
  fetch 0.2.23 "$package" b71fd656e13a136335f691cdbe7c21b41706833d7de9f963b9027deaa6f91334
  sudo -n env DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "$work/$package"
  [[ $(readlink -f "$cli") == /usr/lib/locker/locker && $(cat /usr/lib/locker/packaged) == deb ]] || fail 'the package did not put the command in /usr/bin'
  "$cli" up -f "$work/shop/locker.toml"
fi
for _ in $(seq 30); do
  [[ $(curl -fsS --max-time 2 http://127.0.0.1:18091/ || :) != 'Locker unpacked' ]] || break
  sleep 1
done
"$cli" ps -p shop
echo '--- what the phone will be sent ---'
"$cli" local list

# What a person does once on their own machine: let the account sign in with a password.
password=$(openssl rand -hex 24)
echo "$user:$password" | sudo -n chpasswd
printf 'PasswordAuthentication yes\nKbdInteractiveAuthentication no\n' |
  sudo -n tee /etc/ssh/sshd_config.d/00-locker-remote-test.conf > /dev/null
sudo -n systemctl restart ssh

cd "$repo/mobile"
LOCKER_REMOTE_HOST=127.0.0.1 LOCKER_REMOTE_USER=$user LOCKER_REMOTE_PASSWORD=$password \
LOCKER_REMOTE_RESTART=shop/web LOCKER_REMOTE_LOG='shop is open' \
  cargo test --locked -p locker-remote-core --test real -- --ignored --nocapture
# The test trusts its key twice. The account must hold it once.
test "$(grep -c 'locker-remote' "$HOME/.ssh/authorized_keys")" = 1
echo 'The phone core read, restarted and logged a service on a real Locker install'
[[ $kind == package ]] || exit 0

# Only the package's copy can have answered: the account has no other.
if home_copy; then fail 'the account has a copy of its own'; fi

echo '=== What Locker Desktop does with a machine set up from the package ==='
# As Desktop sends its install script: the program of `sh -c`, operands after it.
script=$(tr -d '\r' < "$repo/desktop/src/runtime.sh")
remote() { sh -c "$script" locker "$@"; }
said=$(remote inspect host host)
echo "$said"
[[ $said =~ ^x86_64\ 0\.2\.23\ none\ (off|unavailable)\ no\ host\ package$ ]] || fail "inspect said: $said"
# Staging a release over it is refused before a byte of it is read.
if remote stage host host 0.2.23 0.2.24 "$(printf '0%.0s' {1..64})" < /dev/null > "$work/staged" 2> "$work/refused"; then
  fail "a release was staged over the package: $(cat "$work/staged")"
fi
cat "$work/refused"
grep -qxF 'Locker on this machine belongs to its package manager. Update it there.' "$work/refused" || fail 'another refusal'
if home_copy || [[ -e $HOME/.locker/engine/releases ]]; then fail 'the refused install left a copy in the account'; fi
[[ -z $(dpkg --verify locker-desktop) ]] || fail 'installed files changed'
echo 'Desktop leaves a packaged Locker to its package manager'

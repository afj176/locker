#!/bin/bash
# The phone core against a real Locker install over real OpenSSH. Hosted runners
# only: this installs Locker for the runner's account, starts a project and lets
# the account sign in to the machine's own SSH server with a password, so the
# core can add its device key the way the apps do. The machine is thrown away.
set -euo pipefail
umask 077
[[ ${RUNNER_ENVIRONMENT:-} == github-hosted ]] || { echo 'Only for GitHub-hosted runners: this changes the machine it runs on' >&2; exit 1; }
test "$(id -u)" != 0
repo=$(cd "$(dirname "$0")/../.." && pwd)
user=$(id -un)
work=$(mktemp -d /tmp/locker-remote.XXXXXXXXXX)
cli="$HOME/.local/bin/locker"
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
policy=/proc/sys/kernel/apparmor_restrict_unprivileged_userns
if [[ -r $policy && $(<"$policy") == 1 ]]; then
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

# A published release, pinned by the digest GitHub lists for the file.
bundle=locker-desktop-linux-x86_64.run
curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 --max-time 120 -o "$work/$bundle" \
  "https://github.com/afj176/locker/releases/download/v0.2.17/$bundle"
echo "9d1a49b19530a9b7b62fd4fccfc6fd4a7a9463c666e0be81416e1c4766420b1e  $work/$bundle" | sha256sum -c -

# The folder name is the project name. The service says a line for the log.
mkdir -p "$work/shop"
sed 's|^command = .*|command = ["sh", "-c", "echo shop is open; exec httpd -f -p 8000 -h /site"]|' \
  "$repo/packaging/smoke/locker.toml" > "$work/shop/locker.toml"
grep -q 'shop is open' "$work/shop/locker.toml"
sh "$work/$bundle" "$work/shop/locker.toml"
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

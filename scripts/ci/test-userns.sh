#!/bin/bash
# What Ubuntu 24.04 refuses a normal Locker install, and which AppArmor profile
# lets it run. Hosted runners only: this installs Locker for the runner's
# account and loads AppArmor profiles on the machine, which is thrown away.
set -euo pipefail
umask 077
[[ ${RUNNER_ENVIRONMENT:-} == github-hosted ]] || { echo 'Only for GitHub-hosted runners: this changes the machine it runs on' >&2; exit 1; }
test "$(id -u)" != 0
repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d /tmp/locker-userns.XXXXXXXXXX)
cli="$HOME/.local/bin/locker"
cleanup() {
  local status=$?
  if [[ -x $cli ]]; then "$cli" down -p built || :; "$cli" down -p plain || :; fi
  if [[ -f $work/probe.profile ]]; then sudo -n apparmor_parser -R -K "$work/probe.profile" || :; fi
  rm -rf -- "$work"
  exit "$status"
}
trap cleanup EXIT

echo "kernel $(uname -r)"
for f in /proc/sys/kernel/apparmor_restrict_unprivileged_userns /proc/sys/kernel/apparmor_restrict_unprivileged_unconfined \
         /proc/sys/kernel/unprivileged_userns_clone /proc/sys/user/max_user_namespaces; do
  printf '%s = %s\n' "$f" "$(cat "$f" 2>/dev/null || echo missing)"
done
echo '--- profiles Ubuntu ships for user namespaces ---'
ls /etc/apparmor.d | grep -i -E 'userns|unpriv|bwrap' || echo none
sudo -n grep -i -E 'userns|unpriv|bwrap' /sys/kernel/security/apparmor/profiles || echo 'none loaded'

bundle=locker-desktop-linux-x86_64.run
curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 --max-time 120 -o "$work/$bundle" \
  "https://github.com/afj176/locker/releases/download/v0.2.17/$bundle"
echo "9d1a49b19530a9b7b62fd4fccfc6fd4a7a9463c666e0be81416e1c4766420b1e  $work/$bundle" | sha256sum -c -
sh "$work/$bundle" --install-only

mkdir -p "$work/built" "$work/plain"
cp "$repo/packaging/smoke/locker.toml" "$work/built/locker.toml"
cat > "$work/plain/locker.toml" <<'EOF'
[web]
image = "busybox:1.37"
command = ["httpd", "-f", "-p", "8000"]
ports = ["18092:8000"]
EOF

attempt() {
  local before
  before=$(sudo -n dmesg | wc -l)
  echo "=== $1: a project that builds ==="
  if "$cli" up --no-cache -f "$work/built/locker.toml"; then echo "RESULT $1 / builds: started"; else echo "RESULT $1 / builds: failed"; fi
  "$cli" down -p built || :
  echo "=== $1: a project that only pulls ==="
  if "$cli" up -f "$work/plain/locker.toml"; then echo "RESULT $1 / pulls: started"; else echo "RESULT $1 / pulls: failed"; fi
  "$cli" down -p plain || :
  echo "--- what the kernel refused ---"
  sudo -n dmesg | tail -n "+$((before + 1))" | grep -i apparmor |
    sed -E 's/^\[[^]]*\] //; s/audit\([^)]*\): //; s/ pid=[0-9]+//; s/ requested="[^"]*"//' | sort | uniq -c | head -n 30 || echo nothing
}
allow() {
  cat > "$work/probe.profile" <<EOF
abi <abi/4.0>,
profile locker-probe "$HOME/.local/share/locker/releases/*/locker$1" flags=(unconfined) {
  userns,
}
EOF
  sudo -n apparmor_parser -r -K "$work/probe.profile"
}

attempt 'no profile'
allow '-runtime-v1'
attempt 'runtime only'
allow '{-project,-runtime-v1}'
attempt 'supervisor and runtime'
allow '{,-project,-images,-runtime-v1}'
attempt 'all four programs'

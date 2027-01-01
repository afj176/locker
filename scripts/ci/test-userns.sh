#!/bin/bash
# Locker on a stock Ubuntu 24.04 machine, which refuses user namespaces to
# programs without an AppArmor profile. The programs are built from this
# checkout and laid out like an install: the isolation check must fail and name
# the fix, the fix must be the one command the handbook gives, and a project
# must then build and run. Needs musl-tools and the musl Rust target.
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
jobs=
cleanup() {
  local status=$?
  if [[ -n $cli ]]; then for project in shop plain jobs; do "$cli" down -p "$project" > /dev/null 2>&1 || :; done; fi
  if [[ -f $profile ]]; then sudo apparmor_parser -R "$profile" || :; sudo rm -f "$profile"; fi
  rm -rf -- "$work" ${jobs:+"$jobs"}
  exit "$status"
}
trap cleanup EXIT

cd "$repo"
# Static programs, as releases are: the runtime also runs inside the container.
target=x86_64-unknown-linux-musl
cargo build --locked --target "$target" -p locker -p locker-runtime -p locker-images
cargo test --locked --target "$target" -p locker-runtime --lib userns
cargo test --locked --target "$target" -p locker-runtime --bin locker-project limits::
built="target/$target/debug"

# A published release, pinned by the digest GitHub lists for the file. It
# supplies what the build above does not make: the built-in test filesystem.
bundle=locker-desktop-linux-x86_64.run
curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 --max-time 120 -o "$work/$bundle" \
  "https://github.com/afj176/locker/releases/download/v0.2.17/$bundle"
echo "9d1a49b19530a9b7b62fd4fccfc6fd4a7a9463c666e0be81416e1c4766420b1e  $work/$bundle" | sha256sum -c -

# Where the installer puts a release, with this checkout's programs in it.
id=$(sha256sum "$built/locker" | cut -d ' ' -f 1)
release="$HOME/.local/share/locker/releases/$id"
mkdir -p "$release" "$HOME/.local/bin"
line=$(LC_ALL=C awk '/^__LOCKER_PAYLOAD__$/ {print NR+1; exit}' "$work/$bundle")
tail -n "+$line" "$work/$bundle" | tar -xz -C "$release"
install -m 755 "$built/locker" "$built/locker-project" "$built/locker-images" "$release/"
install -m 755 "$built/locker-runtime" "$release/locker-runtime-v1"
echo "$id" > "$release/.locker-release"
ls "$release"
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

echo '=== A Compose project: an override file, another registry, a job that must finish first ==='
# In the home folder: a container has its own /tmp, so the runtime cannot
# mount a folder of a project kept there.
jobs=$(mktemp -d "$HOME/locker-jobs.XXXXXXXXXX")
mkdir "$jobs/shared"
cat > "$jobs/compose.yaml" <<'EOF'
services:
  migrate:
    image: public.ecr.aws/docker/library/busybox:1.37
    volumes: ["./shared:/out"]
    command: ["sh", "-c", "sleep 1 && echo v1 > /out/schema"]
  web:
    image: busybox:1.37
    volumes: ["./shared:/out"]
    depends_on:
      migrate: {condition: service_completed_successfully}
    command: ["sh", "-c", "echo $$LAYER $$(cat /out/schema) > /out/seen && sleep 600"]
EOF
cat > "$jobs/compose.override.yaml" <<'EOF'
services:
  web:
    environment: {LAYER: override}
EOF
(cd "$jobs" && "$cli" up -p jobs)
# The web service read what the job wrote, so it started after the job ended.
[[ $(< "$jobs/shared/seen") == 'override v1' ]]
"$cli" ps -p jobs | tee "$work/ps"
grep -Eq '^migrate +[^ ]+ +completed' "$work/ps"
grep -Eq '^web +[^ ]+ +running' "$work/ps"
# Each up runs the job again, as Docker Compose does. The web service stays.
rm "$jobs/shared/schema"
(cd "$jobs" && "$cli" up -p jobs) | tee "$work/again"
grep -q 'recreate  migrate' "$work/again"
grep -q 'unchanged web' "$work/again"
[[ $(< "$jobs/shared/schema") == v1 ]]
"$cli" down -p jobs

echo '=== The undo line from the script puts the refusal back ==='
sudo apparmor_parser -R "$profile" && sudo rm "$profile"
if check 2> /dev/null; then echo 'The isolation check still passed after the undo' >&2; exit 1; fi
# A project with nothing to build is refused in its supervisor, not the runtime.
mkdir -p "$work/plain"
cat > "$work/plain/locker.toml" <<'EOF'
[web]
image = "busybox:1.37"
command = ["httpd", "-f", "-p", "8000"]
EOF
if "$cli" up -f "$work/plain/locker.toml" 2> "$work/refused"; then echo 'A project started without a profile' >&2; exit 1; fi
cat "$work/refused"
grep -qxF "  $release/locker apparmor | sudo sh" "$work/refused"
echo 'Ubuntu refuses Locker without the profile and runs it with the profile'

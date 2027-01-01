#!/bin/sh
# Two versions from the same signing key, copied to an isolated account.
# 0.2.2 was the last version to update from this channel. A later second version
# is the one last version signed for it: once installed it follows the Desktop
# releases, so in place of the rollback check the test asks github.com for those.
set -eu
old=${1-0.2.0}
new=${2-0.2.2}
case $(uname -m) in x86_64) cpu=x86_64;; arm64|aarch64) cpu=aarch64;; *) exit 2;; esac
dir=$(CDPATH='' cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d "$HOME/locker-upgrade.XXXXXXXX")
export HOME="$tmp"
cli="$HOME/.local/bin/locker"
boot="$dir/target/channel/download/v$old/locker-bootstrap-linux-$cpu"
channel="$tmp/feed"
mkdir -p "$channel/latest/download" "$tmp/preserve"
sed 's/18092/18093/' "$dir/packaging/preserve/locker.toml" > "$tmp/preserve/locker.toml"
cp "$boot" "$tmp/boot"
chmod 700 "$tmp/boot"
for v in "$old" "$new"; do
    mkdir -p "$channel/download/v$v"
    cp "$dir/target/channel/download/v$v/locker-linux-$cpu.run" "$channel/download/v$v/"
done
switch() { cp "$dir/target/channel/download/v$1/locker-release.json" "$channel/latest/download/"; }
get() {
    if command -v curl >/dev/null; then curl -fsS http://127.0.0.1:18093/
    else wget -qO- http://127.0.0.1:18093/; fi
}
switch "$old"
"$tmp/boot" install --from "$channel" "$tmp/preserve/locker.toml"
marker=$(get)
pid=$("$cli" ps -p preserve | awk '/^web / {print $2}')
test -n "$pid"
switch "$new"
"$cli" update --check
"$cli" update --auto on
"$cli" ps -p preserve
n=0
while [ "$("$cli" --version)" != "locker $new" ]; do
    test "$(get)" = "$marker"
    n=$((n+1))
    [ "$n" -lt 60 ] || exit 1
    sleep 1
done
test "$("$cli" ps -p preserve | awk '/^web / {print $2}')" = "$pid"
case $new in
0.2.[012])
    last='rollback protection'
    switch "$old"
    if "$cli" update; then exit 1; fi
    switch "$new" ;;
*)
    last='the move to the Desktop releases'
    seen=$("$cli" update --check --from https://github.com/afj176/locker/releases)
    echo "$seen" | grep -E '^Locker [0-9]+\.[0-9]+\.[0-9]+ (is current|available )'
    test "$("$cli" --version)" = "locker $new" ;;
esac
"$cli" uninstall
test ! -L "$cli"
test "$(get)" = "$marker"
"$tmp/boot" install --from "$channel" --install-only
"$cli" down -p preserve
"$cli" up -f "$tmp/preserve/locker.toml" --pull never
test "$(get)" = "$marker"
"$cli" down -p preserve
"$cli" uninstall
test ! -e "$HOME/.local/share/locker/releases"
echo "Signed upgrade, stable PID, $last, live uninstall and volume round trip passed"
case "$tmp" in /*/locker-upgrade.????????) rm -rf -- "$tmp" ;; esac

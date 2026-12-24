#!/bin/sh
# Run on a disposable test account, with an unoccupied loopback port 18091.
# Linux uses an empty home. On Mac the test uses the account's private VM.
set -eu
[ "$#" = 1 ] || { echo "Pass the .run file for this machine" >&2; exit 1; }
installer=$1
dir=$(CDPATH='' cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d "$HOME/locker-test.XXXXXXXX")
if [ "$(uname)" = Linux ]; then export HOME="$tmp"; fi
cli="$HOME/.local/bin/locker"
project="unpack$$"
mkdir -p "$tmp/my projects/$project"
file="$tmp/my projects/$project/locker.toml"
cp "$dir/packaging/smoke/locker.toml" "$file"
cleanup() {
    if [ -x "$cli" ]; then "$cli" down -p "$project" || return 1; fi
    case "$tmp" in /*/locker-test.????????) rm -rf -- "$tmp" ;; esac
}
trap cleanup EXIT
cp "$installer" "$tmp/corrupt.run"
echo bad >> "$tmp/corrupt.run"
if sh "$tmp/corrupt.run" --install-only >"$tmp/error" 2>&1; then exit 1; fi
grep 'checksum mismatch' "$tmp/error"
sh "$installer" "$file"
"$cli" ps -p "$project"
"$cli" run --builtin id
i=0
while [ "$i" -lt 30 ]; do
    if command -v curl >/dev/null; then
        result=$(curl -fsS --max-time 2 http://127.0.0.1:18091/ || :)
    else
        result=$(wget -T 2 -qO- http://127.0.0.1:18091/ || :)
    fi
    [ "$result" != "Locker unpacked" ] || break
    i=$((i + 1))
    sleep 1
done
[ "$result" = "Locker unpacked" ] || exit 1
echo "$result"
sh "$installer" "$file" > "$tmp/repeat"
grep 'unchanged.*web' "$tmp/repeat"
"$cli" down -p "$project"
"$cli" up --pull never -f "$file"
"$cli" ps -p "$project" | grep 'running'

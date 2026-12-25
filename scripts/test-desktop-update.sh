#!/bin/sh
# Run on Linux as an unprivileged account. Arguments are a trusted Desktop-capable
# CLI and two signed channel roots. Only the temporary account's files change.
set -eu
umask 077
[ "$#" -eq 3 ] || { echo "Usage: sh $0 /path/to/locker /channel/old /channel/new" >&2; exit 2; }
[ "$(uname -s)" = Linux ] && [ "$(id -u)" != 0 ]
bootstrap=$(readlink -f "$1")
old=$(readlink -f "$2")
new=$(readlink -f "$3")
root=$(mktemp -d /tmp/locker-update.XXXXXXXX)
trap 'case "$root" in /tmp/locker-update.????????) rm -rf -- "$root";; esac' EXIT
unset LOCKER_NO_UPDATE LOCKER_VERIFIED_INSTALL LOCKER_EXPECTED_VERSION
export HOME="$root/user" XDG_DATA_HOME="$root/user/.local/share"
mkdir -p "$HOME"
cd "$HOME"
cli="$HOME/.local/bin/locker"
gui="$HOME/.local/bin/locker-desktop"
menu="$XDG_DATA_HOME/applications/locker-desktop.desktop"
base="$XDG_DATA_HOME/locker"
receipt="$base/distribution.json"
feed="$root/feed"
meta=latest/download/locker-desktop-release.json
bundle=locker-desktop-linux-$(uname -m).run
mkdir -p "$feed/latest/download"
cp "$old/$meta" "$feed/$meta"
ln -s "$old/download" "$feed/download"
"$bootstrap" install --desktop --install-only --from "$feed"
"$cli" update --check
before=$("$cli" --version)
first=$(readlink "$gui")
test -x "$gui"
test -f "$menu"
"$cli" update --auto off
rm "$feed/download"
ln -s "$new/download" "$feed/download"
cp "$new/$meta" "$feed/$meta"
next=$("$cli" update --check | awk '/available/ {print $2}')
[ -n "$next" ] || { echo 'Expected a newer signed build' >&2; exit 1; }
"$cli" __locker_update
[ "$before" = "$("$cli" --version)" ]

expect_failure() {
    problem=$1
    shift
    if "$@" > "$root/result" 2>&1; then echo "Unexpected success: $*" >&2; exit 1; fi
    grep -F "$problem" "$root/result" || { cat "$root/result" >&2; exit 1; }
    [ "$(readlink "$gui")" = "$first" ]
    [ "$before" = "$("$cli" --version)" ]
}
printf '%s\n' '{"payload":"e30=","signature":"YQ=="}' > "$feed/$meta"
expect_failure 'signature is invalid' "$cli" update
cp "$new/$meta" "$feed/$meta"
rm "$feed/download"
dir="download/v$next"
mkdir -p "$feed/$dir"
cp "$new/$dir/$bundle" "$feed/$dir/$bundle"
printf x >> "$feed/$dir/$bundle"
expect_failure 'exceeds the signed limit' "$cli" update
# Same byte count, bad digest.
{ printf X; tail -c +2 "$new/$dir/$bundle"; } > "$feed/$dir/$bundle"
expect_failure 'disagrees with the signed release' "$cli" update
"$cli" update --auto on
"$cli" inspect -p desktop-check >/dev/null
wait_for() {
    i=0
    until grep -Fq "$1" "$receipt"; do
        i=$((i+1))
        if [ "$i" -ge 45 ]; then cat "$receipt"; exit 1; fi
        sleep 1
    done
}
wait_for 'update failed:'
[ "$(readlink "$gui")" = "$first" ]
cp "$new/$dir/$bundle" "$feed/$dir/$bundle"
"$cli" update --auto on
"$cli" inspect -p desktop-check >/dev/null
wait_for "updated to Locker $next"
[ "$("$cli" --version)" = "locker $next" ]
[ "$(readlink "$gui")" != "$first" ]
[ "$(dirname "$(readlink "$gui")")" = "$(dirname "$(readlink "$cli")")" ]
[ "$(dirname "$(readlink "$menu")")" = "$(dirname "$(readlink "$cli")")" ]
test -x "$gui"
test -f "$menu"
"$cli" update --status --json
"$cli" update --cleanup
[ ! -e "$first" ] || { echo 'Retired app still present' >&2; exit 1; }
"$cli" run --builtin echo desktop-upgrade-ok
first=$(readlink "$gui")
before=$("$cli" --version)
expect_failure 'refusing rollback' "$cli" update --from "$old"
mkdir -p "$base/volumes/test"
echo preserve > "$base/volumes/test/sentinel"
"$cli" uninstall
[ ! -L "$cli" ] && [ ! -L "$gui" ] && [ ! -L "$menu" ] && [ ! -e "$receipt" ] || exit 1
[ "$(cat "$base/volumes/test/sentinel")" = preserve ]
echo 'Desktop update, rollback protection and uninstall passed'

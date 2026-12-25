#!/bin/sh
# Run as the Linux Locker user with the matching binaries on PATH and
# alpine:3.22 cached. Uses only a new operator and loopback peers.
set -eu
umask 077
sample=$(cd "$(dirname "$0")/../examples/lookout" && pwd)/locker.toml
export LOCKER_NO_UPDATE=1
unset LOCKER_FLEET_IDENTITY LOCKER_FLEET_GATEWAY
root=$(mktemp -d /tmp/locker-global.XXXXXXXX)
cleanup() {
    trap - EXIT INT TERM
    for pid in ${atlas:-} ${birch:-} ${cedar:-} ${amber:-}; do
        kill "$pid" 2>/dev/null || :
    done
    wait || :
    cd /
    case "$root" in /tmp/locker-global.????????) rm -rf -- "$root";; esac
}
trap cleanup EXIT
trap 'exit 1' INT TERM
mkdir "$root/lookout"
cd "$root/lookout"
sed -e 's/192\.0\.2\.11:7441/127.0.0.1:28881/' \
    -e 's/192\.0\.2\.12:7442/127.0.0.1:28882/' \
    -e 's/192\.0\.2\.13:7443/127.0.0.1:28883/' "$sample" > locker.toml
cp locker.toml "$root/trio"
locker plan --json | grep -q '"lookout": 3'
locker fleet init --out "$root/keys"
export LOCKER_FLEET_IDENTITY="$root/keys/operator.locker-id"
mkfifo "$root/parent"
exec 8<>"$root/parent"
start() {
    LOCKER_LAB_CHILD=1 locker node serve --state "$root/$1" <&8 8>&- >>"$root/$1.log" 2>&1 &
    child=$!
}
for n in atlas birch cedar; do
    locker node join --ticket "$root/keys/$n.locker-ticket" --state "$root/$n"
done
start atlas; atlas=$child
start birch; birch=$child
start cedar; cedar=$child
# Check each host, not just the total. A second task on any survivor fails.
check() {
    i=0
    while [ "$i" -lt 80 ]; do
        if locker ps > "$root/status" 2>&1 && ! grep -qE ' (joining|draining|rolling) ' "$root/status"; then
            ready=$(awk '$1 ~ /^lookout-[0-9]+$/ {print $2, $3}' "$root/status" | sort)
            want=$(printf '%s\n' "$@" | sort | sed 's/$/ ready/')
            if [ "$ready" = "$want" ]; then
                echo "Verified $*"
                return
            fi
        fi
        i=$((i+1))
        sleep 1
    done
    cat "$root/status" >&2
    exit 1
}
sleep 3
locker up
check atlas birch cedar
sed -e '/^cedar = 3/a amber = 3' -e '/^cedar = "/a amber = "127.0.0.1:28884"' "$root/trio" > locker.toml
printf '\n[cluster.capacity.amber]\nlabels = ["edge"]\n' >> locker.toml
locker up
locker node join --ticket "$root"/keys/amber.*.locker-ticket --state "$root/amber"
start amber; amber=$child
check amber atlas birch cedar
kill "$birch"; wait "$birch" || :
birch=
check amber atlas cedar
start birch; birch=$child
check amber atlas birch cedar
cp locker.toml "$root/four"
sed '/^\[cluster.capacity.cedar\]/{n;s/edge/backend/;}' "$root/four" > locker.toml
locker preview --json > "$root/plan"
grep -q '"action": "remove"' "$root/plan"
locker up
check amber atlas birch
sed 's/blue/green/' "$root/four" > locker.toml
locker up
check amber atlas birch cedar
sed '/^test =/c test = ["CMD","false"]' "$root/four" > locker.toml
if locker up > "$root/result" 2>&1 || ! grep -q 'rollout rolled back' "$root/result"; then
    cat "$root/result" >&2
    exit 1
fi
check amber atlas birch cedar
sed 's/blue/green/' "$root/trio" > locker.toml
locker up
check atlas birch cedar
locker down
echo "Global service drill passed"

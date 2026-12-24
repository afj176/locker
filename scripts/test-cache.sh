#!/bin/sh
# Run as locker in the Locker distro. This test uses a disposable HOME and
# pulls one small public Alpine image. No command prunes the real store.
set -eu
test "$(id -u)" = 1000
test "$HOME" = /home/locker
sandbox=$(mktemp -d /home/locker/cache-check-XXXXXXXX)
export HOME="$sandbox"
pid=
cleanup() {
    if test -n "$pid"; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" || true
    fi
    case "$sandbox" in
        /home/locker/cache-check-????????) rm -rf -- "$sandbox" ;;
    esac
}
trap cleanup EXIT
tag=locker-local/eviction:dev
locker-images pull alpine:3.22
build() {
    printf '{"tag":"%s","dockerfile":"FROM alpine:3.22\\nRUN echo %s > /version\\n","args":{},"entries":{},"network":"none","no_cache":false}\n' "$tag" "$1" |
        locker-project build never "$2"
}
build old 2048
locker-images run rw never locker "$tag" sh -ec 'echo READY; sleep 3; test "$(cat /version)" = old; echo LIVE' >"$HOME/log" &
pid=$!
i=0
until grep -q READY "$HOME/log"; do
    i=$((i+1))
    test "$i" -lt 60
    sleep 0.05
done
build new 0
locker-project cache report | tee "$HOME/during"
grep -q '0 checkpoints   0 untagged images' "$HOME/during"
locker-images verify "$tag"
test "$(locker-images run ro never locker "$tag" cat /version)" = new
wait "$pid"
pid=
grep -q LIVE "$HOME/log"
locker-project cache preview 0 | tee "$HOME/preview"
grep -q 'Would remove 1 entries' "$HOME/preview"
locker-project cache prune 0 | tee "$HOME/pruned"
grep -q 'Removed 1 entries' "$HOME/pruned"
locker-images verify "$tag"
locker-images verify alpine:3.22
locker-project cache report
echo "Retag, live lease, automatic eviction and manual prune passed."

exit 0

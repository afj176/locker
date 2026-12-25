#!/bin/sh
# Executed only in the registered Windows guest after a successful install.
set -eu
cd /opt/locker/releases
[ "$(pwd -P)" = /opt/locker/releases ] || exit 1
[ -f "$1/.release" ] || exit 1
for d in *; do
    [ -d "$d" ] && [ ! -L "$d" ] && [ "$d" != "$1" ] || continue
    echo "$d" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || continue
    # Skip newer concurrent staging directories and any unowned files.
    awk -v old="$d" -v current="$1" 'BEGIN {
        split(old,o,"[.]"); split(current,c,"[.]")
        for(i=1;i<=3;i++) if(o[i]+0 != c[i]+0) exit (o[i]+0 < c[i]+0 ? 0 : 1)
        exit 1
    }' || continue
    (
        cd "$d"
        files="locker-images locker-project locker-runtime-v1"
        for f in .release $files; do
            [ -f "$f" ] && [ ! -L "$f" ] || exit 0
        done
        hash=$(for f in $files; do
            printf '%s  linux/%s\n' "$(sha256sum "$f" | cut -d' ' -f1)" "$f"
        done | sha256sum | cut -d' ' -f1)
        [ "$hash" = "$(cat .release)" ] || exit 0
        for proc in /proc/[0-9]*/exe; do
            case "$(readlink "$proc" || true)" in "$PWD"/*) exit 0 ;; esac
        done
        rm -f -- .release $files
        cd ..
        rmdir "$d" 2>/dev/null || true
    )
done

#!/bin/bash
# Exercise the actual Installer domain and postinstall with an inert payload.
set -euo pipefail
root=$(cd "$(dirname "$0")/../../packaging/macos" && pwd -P)
work=$(mktemp -d "$HOME/locker-pkg-test.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/scripts"
install -m 755 "$root/postinstall" "$work/scripts/postinstall"
cat > "$work/scripts/setup.run" <<'SCRIPT'
#!/bin/sh
set -eu
[ "$1" = --install-only ] && [ "$#" = 1 ] && [ "$(id -u)" != 0 ] || exit 1
SCRIPT
printf 'echo installed > "%s/result"\n' "$work" >> "$work/scripts/setup.run"
pkgbuild --nopayload --identifier wiki.locker.desktop.test --version 0.0.1 \
    --scripts "$work/scripts" "$work/Locker.pkg"
for arm in true false; do
    sed -e 's/@VERSION@/0.0.1/g' -e "s/@ARM@/$arm/g" -e 's/wiki.locker.desktop.setup/wiki.locker.desktop.test/g' \
        "$root/distribution.xml" > "$work/distribution.xml"
    pkg="$work/test-$arm.pkg"
    productbuild --distribution "$work/distribution.xml" --package-path "$work" --resources "$root/resources" "$pkg"
    if [[ "$arm" == true && $(uname -m) == arm64 || "$arm" == false && $(uname -m) == x86_64 ]]; then
        installer -pkg "$pkg" -target CurrentUserHomeDirectory
        grep -Fxq installed "$work/result"
        rm "$work/result"
    else
        if installer -pkg "$pkg" -target CurrentUserHomeDirectory > "$work/error" 2>&1; then exit 1; fi
        grep -F 'installer for this Mac from locker.wiki' "$work/error"
        [[ ! -f "$work/result" ]]
    fi
done

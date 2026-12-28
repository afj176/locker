#!/bin/bash
# Runs as root inside the clean container that test-linux-packages.sh starts,
# with the packages and the AUR files in /packages. It installs and removes
# system packages, so it is not for a machine someone uses.
set -euo pipefail
export LC_ALL=C DEBIAN_FRONTEND=noninteractive
fail() { echo "FAILED: $*" >&2; exit 1; }
[[ -f /.dockerenv && $(id -u) == 0 ]] || fail 'only for a throwaway container'
version=${VERSION:?}
cpu=$(uname -m)
. /etc/os-release
package=locker-desktop
case "$ID" in
  debian|ubuntu) kind=deb; notices=/usr/share/doc/locker-desktop/copyright ;;
  fedora) kind=rpm; notices=/usr/share/licenses/locker-desktop/LICENSE ;;
  arch) kind=pacman; package=locker-desktop-bin; notices=/usr/share/licenses/locker-desktop-bin/LICENSE ;;
  *) fail "no package for $ID" ;;
esac
echo "=== $PRETTY_NAME on $cpu: Locker Desktop $version as a $kind package ==="

# Tools for the checks only. Recommended packages stay out, here and below, so
# the libraries the app finds are the ones the package itself asks for.
case $kind in
  deb)
    # Ubuntu's container image drops /usr/share/doc. A desktop keeps it.
    rm -f /etc/dpkg/dpkg.cfg.d/excludes
    apt-get update -q
    apt-get install -y --no-install-recommends desktop-file-utils ;;
  rpm) dnf install -y --setopt=install_weak_deps=False desktop-file-utils diffutils findutils shadow-utils util-linux ;;
  pacman) pacman -Syu --noconfirm --needed binutils debugedit desktop-file-utils diffutils fakeroot ;;
esac
useradd --create-home tester
as() { runuser -u tester -- env HOME=/home/tester "$@"; }
# Every path with Locker's name in it, on the container's own disk.
named() { find / -xdev -iname '*locker*' | sort; }
state=$(mktemp -d)
named > "$state/before"

echo '=== Install ==='
case $kind in
  deb) apt-get install -y --no-install-recommends "/packages/locker-desktop-linux-$cpu.deb" ;;
  rpm) dnf install -y --setopt=install_weak_deps=False "/packages/locker-desktop-linux-$cpu.rpm" ;;
  pacman)
    build=/home/tester/build
    source="locker-desktop-$version-$cpu.deb"
    install -d -o tester -g tester "$build" "$build/changed"
    install -o tester -g tester -m 644 /packages/PKGBUILD /packages/.SRCINFO "$build/"
    # makepkg takes a source that is already there, and still checks it.
    install -o tester -g tester -m 644 "/packages/locker-desktop-linux-$cpu.deb" "$build/$source"
    cd "$build"
    as makepkg --printsrcinfo > "$state/srcinfo"
    diff -u .SRCINFO "$state/srcinfo" || fail 'scripts/aur.py and makepkg disagree about .SRCINFO'
    # A source with one more byte must not pass the checksum in the PKGBUILD.
    as cp PKGBUILD "$source" changed/
    echo >> "changed/$source"
    if (cd changed && as makepkg --verifysource) > "$state/changed" 2>&1; then fail 'makepkg took a changed source'; fi
    grep -q 'did not pass the validity check' "$state/changed" || { cat "$state/changed"; fail 'makepkg failed for another reason'; }
    rm -r changed
    # pacman installs what the package depends on, below.
    as makepkg --nodeps
    cd /
    pacman -U --noconfirm "$build/locker-desktop-bin-$version-1-$cpu".pkg.tar.*
    rm -r "$build" ;;
esac

echo '=== What the package put on the system ==='
# Fedora and Arch reach /usr/bin through /usr/sbin too, so follow the links.
for command in locker locker-desktop; do
  found=$(command -v "$command") || fail "$command is not on PATH"
  [[ $(readlink -f "$found") == /usr/lib/locker/$command ]] || fail "$command on PATH is $found"
  [[ $(readlink "/usr/bin/$command") == ../lib/locker/$command ]] || fail "/usr/bin/$command does not link to /usr/lib/locker"
done
[[ $(cat /usr/lib/locker/packaged) == "$kind" ]] || fail 'the marker does not name this kind of package'
for program in locker locker-desktop locker-project locker-images locker-runtime-v1; do
  [[ -f /usr/lib/locker/$program && -x /usr/lib/locker/$program ]] || fail "no program $program"
done
entry=/usr/share/applications/locker-desktop.desktop
icon=/usr/share/icons/hicolor/128x128/apps/locker-desktop.png
desktop-file-validate "$entry"
grep -qx 'Exec=locker-desktop' "$entry" || fail 'the menu entry starts another program'
grep -qx 'Icon=locker-desktop' "$entry" || fail 'the menu entry names another icon'
[[ $(od -An -tx1 -N8 "$icon" | tr -d ' \n') == 89504e470d0a1a0a ]] || fail 'the icon is not a PNG'
grep -q 'Permission is hereby granted' "$notices" || fail 'no licence'
[[ -s $(dirname "$notices")/third-party-licenses.txt ]] || fail 'no third-party notices'
# Read-only program files: root owns each one and nobody else may write.
loose=$(find /usr/lib/locker "$entry" "$icon" "$(dirname "$notices")" ! -type l \( ! -user root -o -perm /022 \))
[[ -z $loose ]] || fail "writable or not root's: $loose"
case $kind in
  deb) dpkg -L "$package" ;;
  rpm) rpm -ql "$package" ;;
  pacman) pacman -Qlq "$package" | sed 's|/$||' ;;
esac > "$state/owned"
grep -qx /usr/lib/locker/locker "$state/owned" || fail 'the package manager does not list the program'

echo '=== The desktop app finds its libraries among the declared dependencies ==='
ldd -r /usr/lib/locker/locker-desktop > "$state/libraries" 2>&1 || { cat "$state/libraries"; fail 'ldd could not read the app'; }
if grep -E 'not found|undefined symbol' "$state/libraries"; then fail 'the app misses a library or a symbol'; fi
grep -E 'libwebkit2gtk-4\.1\.so\.0 => /|libgtk-3\.so\.0 => /' "$state/libraries"

echo '=== Locker runs and leaves its updates to the package manager ==='
find /home/tester | sort > "$state/home"
said=$(as locker --version)
[[ $said == "locker $version" ]] || fail "locker --version says $said"
as locker update --status
[[ $(as locker update --status) == *"system package ($kind)"*'automatic off'* ]] || fail 'the status does not say a package manager updates Locker'
said=$(as locker update --status --json)
[[ $said == *"\"package\":\"$kind\""* && $said == *'"automatic":false'* && $said == *"\"version\":\"$version\""* ]] || fail "status: $said"
refused() {
  local sentence=$1
  shift
  if said=$(as "$@" 2>&1); then fail "accepted: $*"; fi
  [[ $said == *"system package ($kind)"*"$sentence"* ]] || fail "$* said: $said"
  echo "refused: $*"
}
kept='The package manager installs and updates it. Nothing was downloaded or changed.'
refused "$kept" locker update
refused "$kept" locker update --check
refused "$kept" locker update --from /packages
refused "$kept" locker update --auto on
refused "$kept" locker update --cleanup
refused "$kept" locker install --install-only
refused "$kept" locker install --desktop
refused "$kept" locker __locker_register
refused 'Nothing was removed.' locker uninstall
echo "$said"
# What a per-user copy runs once a day to update itself ends here at once.
as locker __locker_update
find /home/tester | sort | diff "$state/home" - || fail 'an update or uninstall command wrote to the account'
case $kind in
  deb) said=$(dpkg --verify "$package") ;;
  rpm) said=$(rpm -V "$package") ;;
  pacman) said=$(pacman -Qkk "$package" 2>&1 | grep -v ', 0 altered files$' || :) ;;
esac
[[ -z $said ]] || fail "installed files changed: $said"

echo '=== Remove ==='
case $kind in
  deb) apt-get remove -y "$package" ;;
  rpm) dnf remove -y "$package" ;;
  pacman) pacman -R --noconfirm "$package" ;;
esac
case $kind in
  deb) if dpkg-query -W "$package" 2> /dev/null; then fail 'dpkg still knows the package'; fi ;;
  rpm) if rpm -q "$package"; then fail 'rpm still knows the package'; fi ;;
  pacman) if pacman -Q "$package" 2> /dev/null; then fail 'pacman still knows the package'; fi ;;
esac
# The shell remembers where it found a command it ran, so make it look again.
hash -r
if command -v locker || command -v locker-desktop; then fail 'a command is still on PATH'; fi
# Folders such as /usr/bin stay. Each file and link of the package has to be gone.
while IFS= read -r path; do
  if [[ -L $path || ( -e $path && ! -d $path ) ]]; then fail "left behind: $path"; fi
done < "$state/owned"
# Anything else with Locker's name in it now belongs to another package.
owned() {
  case $kind in
    deb) dpkg -S -- "$1" ;;
    rpm) rpm -qf -- "$1" ;;
    pacman) pacman -Qo -- "$1" ;;
  esac > /dev/null 2>&1
}
while IFS= read -r path; do
  owned "$path" || fail "left behind: $path"
done < <(named | comm -13 "$state/before" -)
echo "$PRETTY_NAME on $cpu: installed, ran $version, left updates to the package manager, removed without a trace"

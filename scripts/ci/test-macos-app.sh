#!/bin/bash
# The app a Mac reopens has to be the one the last update installed.
#
# macOS remembers the folder an app runs from: the Dock does, and so does the
# list of apps to reopen after a restart. Releases up to 0.2.20 made the app in
# the Applications folder a link into the release. macOS then held the folder
# of that one release, and went on opening its app after every update.
#
# This installs 0.2.20, opens it, updates it with the installers under test and
# opens the folder macOS holds. A GitHub Mac cannot run Locker's Linux guest, so
# a stand-in answers for Lima. Both installers, the command and the app are the
# real ones.
#
# On an Intel Mac it also shows that the app opens at all. Signing the Intel
# app used to write over the start of its program, and through 0.2.21 it
# stopped as it opened. So there the update starts with no app open.
#
# It installs Locker for the current user, so it only runs in GitHub Actions.
set -euo pipefail
umask 077
if [[ $(uname -s) != Darwin || ${GITHUB_ACTIONS:-} != true || $(id -u) == 0 ]]; then
  echo 'This installs Locker for real. It only runs on a GitHub Mac.' >&2
  exit 1
fi
dist=${1:?Usage: test-macos-app.sh FOLDER-OF-MAC-INSTALLERS}
tools=$(cd "$(dirname "$0")/.." && pwd -P)
[[ ${VERSION:-} =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
cpu=$(uname -m)
# Known-good hashes of the last release that linked the app, checked against
# the published release.
case $cpu in
  arm64) cpu=aarch64; sum=68bf6bdf9d5fa60c68c8fac60b1a58238db3eee0370f0804075039735697dcad ;;
  x86_64) sum=f01f07997cd4d281a00b72d9946168d0ac1b09a5add0b673fb3436cee6b57240 ;;
  *) exit 1 ;;
esac
new="$dist/locker-desktop-macos-$cpu.run"
[[ -f $new ]]
base="$HOME/.local/share/locker"
cli="$HOME/.local/bin/locker"
app="$HOME/Applications/Locker Desktop.app"
for used in "$base" "$cli" "$app"; do
  if [[ -e $used || -L $used ]]; then
    echo "Not a clean machine: $used exists" >&2
    exit 1
  fi
done
work=$(mktemp -d)
calls="$work/vm-calls"
old="$work/locker-desktop-macos-$cpu.run"
unset LOCKER_NO_UPDATE LOCKER_EXPECTED_VERSION LOCKER_VERIFIED_INSTALL
trap 'pkill -f "/Contents/MacOS/locker-desktop$" || true' EXIT

# The folder of the app that is running, or nothing.
running() {
  ps -axo comm= | grep '/Contents/MacOS/locker-desktop$' | head -1 | sed 's:/Contents/MacOS/[^/]*$::'
}
# Open an app the way Finder does, keeping what it prints.
launch() {
  open --stdout "$work/app.log" --stderr "$work/app.log" "$1"
}
# The folder macOS holds for the app that is running, or nothing.
held() {
  lsappinfo info -only bundlepath 'Locker Desktop' 2>/dev/null | sed -n 's/^"LSBundlePath"="\(.*\)"$/\1/p'
}
fail() {
  echo "FAILED: $1" >&2
  {
    echo "running: $(running)"
    echo "held: $(held)"
    ls -la "$HOME/Applications" "$base/releases" "$base"/releases/*/
    cat "$calls"
    lsappinfo list | grep -i -A6 locker
    [[ ! -f $work/app.log ]] || cat "$work/app.log"
    # Why the app stopped, where macOS wrote a report: the cause, then the
    # calls that led to it.
    for report in "$HOME"/Library/Logs/DiagnosticReports/locker-desktop*; do
      [[ -f $report ]] || continue
      grep -E '"(exception|termination|asi|osVersion|cpuType|modelCode)" ?:' "$report" | cut -c1-600
      grep -E '"triggered" ?: ?true' "$report" | grep -o '"symbol":"[^"]*"' | head -30
    done
  } >&2 2>&1 || true
  exit 1
}
confirm() {
  if eval "$2"; then echo "ok  $1"; else fail "$1"; fi
}
# Wait up to a minute for a condition.
await() {
  local n=0
  until eval "$1"; do
    n=$((n+1))
    if [[ $n -gt 120 ]]; then return 1; fi
    sleep 0.5
  done
}
quit() {
  pkill -f '/Contents/MacOS/locker-desktop$' || true
  await '[[ -z $(running) ]]' || fail 'Locker Desktop did not quit'
}

# Unpack an installer's release the way the installer does, with a stand-in
# where it would fetch Lima, and run the installer. It finds its release in
# place and goes on from there. Sets $prepared to the release.
#
# An open Locker Desktop removes a release that no program has open. This
# script holds a file in the release open until the installer has finished.
install() {
  local line id draft="$base/releases/.prepared"
  line=$(LC_ALL=C awk '/^__LOCKER_PAYLOAD__$/ {print NR+1; exit}' "$1")
  tail -n "+$line" "$1" > "$work/payload.tgz"
  id=$(shasum -a 256 < "$work/payload.tgz" | awk '{print $1}')
  prepared="$base/releases/$id"
  mkdir -p "$draft/lima/bin"
  tar -xzf "$work/payload.tgz" -C "$draft"
  chmod 755 "$draft/locker" "$draft/Locker Desktop.app/Contents/MacOS/locker-desktop"
  echo "$id" > "$draft/.locker-release"
  cat > "$draft/lima/bin/limactl" <<VM
#!/bin/sh
# Stands in for Lima. A GitHub Mac runs no Linux guest.
echo "\$*" >> "$calls"
[ "\${1-}" != list ] || echo Stopped
VM
  chmod 755 "$draft/lima/bin/limactl"
  # A build that Apple has not signed yet still needs a signature to run here.
  codesign --verify "$draft/locker" 2>/dev/null || codesign --force --sign - "$draft/locker"
  codesign --verify --deep "$draft/Locker Desktop.app" 2>/dev/null ||
    codesign --force --deep --sign - "$draft/Locker Desktop.app"
  exec 9< "$draft/.locker-release"
  mv "$draft" "$prepared"
  sh "$1" --install-only 9<&-
  exec 9<&-
}

echo '== Install 0.2.20, the last release that made the app a link'
curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 --max-time 300 -o "$old" \
  "https://github.com/afj176/locker/releases/download/v0.2.20/locker-desktop-macos-$cpu.run"
echo "$sum  $old" | shasum -a 256 -c -
install "$old"
was=$prepared
confirm 'the 0.2.20 command is installed' '[[ $("$cli" --version) == "locker 0.2.20" ]]'
confirm 'the app is a link into that release' '[[ -L $app && $(readlink "$app") == "$was/Locker Desktop.app" ]]'
if [[ $cpu == x86_64 ]]; then
  opened=
  folder="$was/Locker Desktop.app"
  echo '    the 0.2.20 app for Intel stops as it opens, so the update starts without it'
else
  opened=1
  launch "$app"
  await '[[ -n $(running) && -n $(held) ]]' || fail 'Locker Desktop 0.2.20 did not open'
  folder=$(held)
  confirm 'macOS holds the folder of the release, not the link' '[[ $folder == "$was/Locker Desktop.app" ]]'
fi

echo "== Update to $VERSION${opened:+ while the app is open}"
install "$new"
confirm "the $VERSION command is installed" '[[ $("$cli" --version) == "locker $VERSION" ]]'
confirm 'the app is a real folder in Applications' '[[ -d $app && ! -L $app ]]'
confirm "it is Locker Desktop $VERSION" \
  '[[ $(/usr/libexec/PlistBuddy -c "Print :CFBundleShortVersionString" "$app/Contents/Info.plist") == "$VERSION" ]]'
confirm 'its signature holds after the copy' 'codesign --verify --deep --strict "$app"'
confirm 'signing left the code of the app and the command whole' \
  'python3 "$tools/mac_header.py" --signed "$app/Contents/MacOS/locker-desktop" "$cli" > /dev/null'
confirm 'setup left nothing else beside it' '! compgen -G "$HOME/Applications/.locker-desktop.*" > /dev/null'
confirm 'the folder macOS holds is now a link to the app' '[[ -L $folder && $(readlink "$folder") == "$app" ]]'
[[ -z $opened ]] || confirm 'the open app kept running' '[[ $(running) == "$folder" ]]'

echo '== Quit, then open the folder macOS held'
quit
"$cli" update --cleanup
confirm 'the old release keeps only its marker and the link' \
  '[[ $(ls -A "$was" | LC_ALL=C sort | tr "\n" " ") == ".locker-release Locker Desktop.app " ]]'
: > "$calls"
launch "$folder"
await '[[ $(running) == "$app" ]]' || fail 'the folder macOS held did not open the app in Applications'
echo 'ok  it opens the app in Applications'
await '[[ $(held) == "$app" ]]' || fail 'macOS does not hold the folder in Applications'
echo 'ok  macOS now holds the folder in Applications'
await '[[ -s $calls ]]' || fail "Locker Desktop $VERSION did not reach its command"
echo "ok  Locker Desktop $VERSION found its command"

echo '== Update again, over a real app that is open'
sh "$new" --install-only
confirm 'the app is still one real folder' \
  '[[ -d $app && ! -L $app ]] && ! compgen -G "$HOME/Applications/.locker-desktop.*" > /dev/null'
confirm 'the open app kept running' '[[ $(running) == "$app" ]]'
quit
launch "$app"
await '[[ $(running) == "$app" && $(held) == "$app" ]]' || fail 'the app did not reopen from Applications'
echo 'ok  it reopens from Applications'

echo '== Uninstall'
quit
"$cli" uninstall
confirm 'the app, the command and every release are gone' \
  '[[ ! -e $app && ! -L $app && ! -e $cli && ! -L $cli && ! -e $base/releases ]]'

echo '== Install the command without the app, as the command on locker.wiki does'
LOCKER_CLI_ONLY=1 install "$new"
confirm "the $VERSION command is installed" '[[ $("$cli" --version) == "locker $VERSION" ]]'
confirm 'the app is not' '[[ ! -e $app && ! -L $app ]]'
confirm 'the command records an installation without the app' \
  '"$cli" update --status --json | python3 -c "import json, sys; sys.exit(json.load(sys.stdin)[\"desktop\"])"'

echo '== Add the app with the same installer'
sh "$new" --install-only
confirm 'the app is a real folder in Applications' '[[ -d $app && ! -L $app ]]'
confirm 'the command records the app' \
  '"$cli" update --status --json | python3 -c "import json, sys; sys.exit(not json.load(sys.stdin)[\"desktop\"])"'

echo '== Move the app to the Trash, then run the install command'
# The Trash takes the app out of Applications. Nothing else changes.
mv "$app" "$work/trashed.app"
LOCKER_CLI_ONLY=1 sh "$new" --install-only
confirm "the $VERSION command is still installed" '[[ $("$cli" --version) == "locker $VERSION" ]]'
confirm 'the app is not put back' '[[ ! -e $app && ! -L $app ]]'
confirm 'the command records an installation without the app' \
  '"$cli" update --status --json | python3 -c "import json, sys; sys.exit(json.load(sys.stdin)[\"desktop\"])"'
"$cli" uninstall
confirm 'the command and every release are gone' '[[ ! -e $cli && ! -L $cli && ! -e $base/releases ]]'
echo 'Mac app update: all checks passed.'

#!/bin/sh
# A Desktop installer installs the command without the app when asked.
#
# The install commands on locker.wiki run the Desktop installer of a release
# with LOCKER_CLI_ONLY=1. So does an update of an installation without the app.
# This builds installers from packaging/install.sh around stand-in programs and
# runs them in homes of their own. It checks what the installer links and what
# it tells the command to record. It needs no release, no network and no key.
set -eu
umask 077
if [ "$(uname -s)" != Linux ] || [ "$(id -u)" = 0 ]; then
    echo 'Run this on Linux as a regular user.' >&2
    exit 1
fi
repo=$(cd "$(dirname "$0")/../.." && pwd -P)
root=$(mktemp -d "${TMPDIR:-/tmp}/locker-cli-install.XXXXXXXXXX")
trap 'rm -rf -- "$root"' EXIT
unset LOCKER_CLI_ONLY LOCKER_DESKTOP_INSTALL LOCKER_VERIFIED_INSTALL LOCKER_EXPECTED_VERSION
unset DISPLAY WAYLAND_DISPLAY
arch=$(uname -m)
if [ "$arch" = arm64 ]; then arch=aarch64; fi

# Build an installer the way a release does: the template with its fields
# filled in, then the archive. $1 is the file, $2 the version, $3 is 1 for a
# Desktop installer.
build() {
    rm -rf "$root/build"
    mkdir -p "$root/build/files"
    cat > "$root/build/files/locker" <<PROGRAM
#!/bin/sh
# Stands in for the command. It notes what setup asks it to record.
case "\${1-}" in
    --version) echo 'locker $2' ;;
    run) ;;
    __locker_register) echo "$2 app=\${LOCKER_DESKTOP_INSTALL-0}" > "\$HOME/recorded" ;;
    *) exit 64 ;;
esac
PROGRAM
    chmod 755 "$root/build/files/locker"
    # Setup asks ldd whether the app can start, so the stand-in is a real program.
    cp -L /bin/sh "$root/build/files/locker-desktop"
    : > "$root/build/files/peek.png"
    tar -czf "$root/build/payload.tgz" -C "$root/build/files" .
    hash=$(sha256sum < "$root/build/payload.tgz" | awk '{print $1}')
    tr -d '\r' < "$repo/packaging/install.sh" |
        sed -e "s/@HASH@/$hash/" -e "s/@VERSION@/$2/" -e 's/@OS@/linux/g' -e "s/@ARCH@/$arch/g" |
        awk -v desktop="$3" '!done && $0 == "desktop=0" { print "desktop=" desktop; done = 1; next } { print }' > "$1"
    cat "$root/build/payload.tgz" >> "$1"
}
home() {
    HOME="$root/home-$1"
    export HOME
    mkdir "$HOME"
    cli="$HOME/.local/bin/locker"
    app="$HOME/.local/bin/locker-desktop"
    menu="$HOME/.local/share/applications/locker-desktop.desktop"
}
confirm() {
    if eval "$2"; then
        echo "ok  $1"
    else
        echo "FAILED: $1" >&2
        exit 1
    fi
}
release() { dirname "$(readlink "$cli")"; }
without_app() { [ ! -e "$app" ] && [ ! -L "$app" ] && [ ! -e "$menu" ] && [ ! -L "$menu" ]; }
with_app() {
    [ "$(readlink "$app")" = "$(release)/locker-desktop" ] && [ -x "$app" ] &&
        [ "$(readlink "$menu")" = "$(release)/locker-desktop.desktop" ] && [ -f "$menu" ]
}

build "$root/standalone.run" 0.2.2 0
build "$root/desktop.run" 9.0.1 1
build "$root/next.run" 9.0.2 1

echo '== A machine without Locker'
home clean
LOCKER_CLI_ONLY=1 sh "$root/desktop.run" --install-only
confirm 'the command is installed' '[ "$("$cli" --version)" = "locker 9.0.1" ]'
confirm 'the app and its menu entry are not' without_app
confirm 'the command records an installation without the app' '[ "$(cat "$HOME/recorded")" = "9.0.1 app=0" ]'

echo '== The same installer, run for the app later'
sh "$root/desktop.run" --install-only
confirm 'the app and its menu entry are linked from the same release' with_app
confirm 'the command records the app' '[ "$(cat "$HOME/recorded")" = "9.0.1 app=1" ]'

echo '== An update without the app, of an installation that has it'
LOCKER_CLI_ONLY=1 sh "$root/next.run" --install-only
confirm 'the command is the new one' '[ "$("$cli" --version)" = "locker 9.0.2" ]'
confirm 'the app moved to the new release with it' with_app
confirm 'the command still records the app' '[ "$(cat "$HOME/recorded")" = "9.0.2 app=1" ]'

echo '== The app removed by hand, then the install command'
rm "$app"
LOCKER_CLI_ONLY=1 sh "$root/next.run" --install-only
confirm 'the install command finishes' '[ "$("$cli" --version)" = "locker 9.0.2" ]'
confirm 'the app is not put back' '[ ! -e "$app" ] && [ ! -L "$app" ]'
confirm 'the command is told that no app was installed' '[ "$(cat "$HOME/recorded")" = "9.0.2 app=0" ]'

echo '== A release folder that an uninstall kept for a running project'
home kept
LOCKER_CLI_ONLY=1 sh "$root/desktop.run" --install-only
kept=$(release)
# What locker uninstall leaves while a project runs: the folder without the command.
rm "$cli" "$kept/locker"
sh "$root/desktop.run" --install-only
confirm 'the installer for the app succeeds at once' '[ "$(release)" = "$kept" ] && [ "$("$cli" --version)" = "locker 9.0.1" ]'
confirm 'the app and its menu entry are linked from that folder' with_app
confirm 'the command records the app' '[ "$(cat "$HOME/recorded")" = "9.0.1 app=1" ]'

echo '== An installation from a standalone installer, as 0.2.2 was'
home earlier
sh "$root/standalone.run" --install-only
echo 0.2.2 > "$HOME/.local/share/locker/release-floor"
before=$(release)
LOCKER_CLI_ONLY=1 sh "$root/desktop.run" --install-only
confirm 'the command moved to the new release' '[ "$("$cli" --version)" = "locker 9.0.1" ] && [ "$(release)" != "$before" ]'
confirm 'no app came with it' without_app
confirm 'the command records an installation without the app' '[ "$(cat "$HOME/recorded")" = "9.0.1 app=0" ]'

echo '== Another program named locker-desktop'
home theirs
mkdir -p "$HOME/.local/bin"
echo theirs > "$app"
LOCKER_CLI_ONLY=1 sh "$root/desktop.run" --install-only
confirm 'the command is installed' '[ "$("$cli" --version)" = "locker 9.0.1" ]'
confirm 'their program is as it was' '[ ! -L "$app" ] && [ "$(cat "$app")" = theirs ] && [ ! -e "$menu" ]'
confirm 'the app still refuses to replace it' '! sh "$root/desktop.run" --install-only 2>/dev/null'

echo '== No arguments, as from a file manager'
home opened
LOCKER_CLI_ONLY=1 sh "$root/desktop.run"
confirm 'the app is installed, whatever was asked' with_app
confirm 'the command records the app' '[ "$(cat "$HOME/recorded")" = "9.0.1 app=1" ]'

echo 'Command-only install: all checks passed.'

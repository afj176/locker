#!/bin/sh
# One-file installer. The release builder appends a checked tarball.
set -eu
umask 077
fail() { echo "locker: $*" >&2; exit 1; }
desktop=0
launch=0
if [ "$desktop" = 1 ] && [ "$#" = 0 ]; then
    launch=1
    set -- --install-only
fi
[ "$#" -le 1 ] || fail "expected a locker.toml path, --demo or --install-only"
case "${1-}" in
    --help|-h) echo "Usage: sh $0 [./locker.toml | --demo | --install-only]"; exit 0 ;;
    --demo|--install-only) mode=$1 ;;
    *) mode=project; file=${1-./locker.toml}
       [ -f "$file" ] || fail "No $file. Pass a project file or use --demo." ;;
esac
[ "$(id -u)" != 0 ] || fail "Run as a regular user. No sudo is required."
case "$(uname -s):$(uname -m)" in
    Linux:x86_64) host=linux-x86_64 ;;
    Linux:aarch64|Linux:arm64) host=linux-aarch64 ;;
    Darwin:x86_64) host=macos-x86_64 ;;
    Darwin:arm64) host=macos-aarch64 ;;
    *) fail "Unsupported operating system or CPU" ;;
esac
prefix=locker
if [ "$desktop" = 1 ]; then prefix=locker-desktop; fi
[ "$host" = '@OS@-@ARCH@' ] || fail "Use $prefix-$host.run on this machine."
base="$HOME/.local/share/locker"
version='@VERSION@'
[ "${LOCKER_EXPECTED_VERSION-$version}" = "$version" ] || fail "Installer version mismatch"
if [ -f "$base/release-floor" ]; then
    awk -v v="$version" 'BEGIN {split(v,n,"[.]")} {if (split($0,o,"[.]")!=3) exit 1; for(i=1;i<=3;i++){if(n[i]+0<o[i]+0) exit 1; if(n[i]+0>o[i]+0) exit 0}}' "$base/release-floor" || fail "Refusing to downgrade"
fi
# Dress the progress up only for a person at a terminal. Pipes, logs and the
# macOS package keep the plain lines.
pretty=0; tick='*'; tint=''; soft=''; plain=''
if [ -t 1 ] && [ "${TERM:-dumb}" != dumb ]; then
    pretty=1
    case "${LC_ALL:-${LC_CTYPE:-${LANG-}}}" in *[Uu][Tt][Ff]-8*|*[Uu][Tt][Ff]8*) tick=$(printf '\342\234\223') ;; esac
    if [ -z "${NO_COLOR-}" ]; then
        case "${COLORTERM-}" in
            truecolor|24bit) tint=$(printf '\033[38;2;98;228;178m') ;;
            *) tint=$(printf '\033[38;5;79m') ;;
        esac
        soft=$(printf '\033[2m'); plain=$(printf '\033[0m')
    fi
    name=Locker
    if [ "$desktop" = 1 ]; then name='Locker Desktop'; fi
    printf '\n  %s%s%s %s\n  %sTiny crew. Real containers.%s\n\n' "$tint" "$name" "$plain" "$version" "$soft" "$plain"
fi
step() { [ "$pretty" = 0 ] || printf '  %s%s%s %s\n' "$tint" "$tick" "$plain" "$1"; }
say() { if [ "$pretty" = 1 ]; then step "$1"; else echo "$1"; fi; }
hint() { if [ "$pretty" = 1 ]; then printf '\n  %s\n' "$1"; else echo "$1"; fi; }
bin="$HOME/.local/bin"
cli="$bin/locker"
if [ "$desktop" = 1 ]; then
    case "$host" in
        linux-*)
            menu="$HOME/.local/share/applications/locker-desktop.desktop"
            app="$bin/locker-desktop"
            case "$HOME" in *'%'*|*'"'*|*'\'*|*'$'*|*'`'*) fail "Unsupported launcher path" ;; esac
            ;;
        macos-*) app="$HOME/Applications/Locker Desktop.app"; menu="$app" ;;
    esac
    for link in "$app" "$menu"; do
        if [ -L "$link" ]; then
            case "$(readlink "$link")" in
                "$base"/releases/*/"$(basename "$link")") ;;
                *) fail "Another application owns $link" ;;
            esac
        elif [ -e "$link" ]; then
            fail "Refusing to overwrite $link"
        fi
    done
fi
if [ -L "$cli" ]; then
    case "$(readlink "$cli")" in
        "$base"/releases/*/locker) ;;
        *) fail "Another installation owns $cli" ;;
    esac
elif [ -e "$cli" ]; then
    fail "Refusing to overwrite $cli"
fi
mkdir -p "$base/releases" "$bin"
tmp=$(mktemp -d "$base/releases/.install.XXXXXXXX")
cleanup() {
    case "$tmp" in "$base"/releases/.install.????????) rm -rf -- "$tmp" ;; esac
}
trap cleanup EXIT
trap 'exit 1' INT TERM HUP
digest() {
    if command -v sha256sum >/dev/null; then sha256sum < "$1"
    else shasum -a 256 < "$1"
    fi | awk '{print $1}'
}
id='@HASH@'
release="$base/releases/$id"
line=$(LC_ALL=C awk '/^__LOCKER_PAYLOAD__$/ {print NR+1; exit}' "$0")
[ -n "$line" ] || fail "Missing installer payload"
tail -n "+$line" "$0" > "$tmp/payload.tgz"
[ "$(digest "$tmp/payload.tgz")" = "$id" ] || fail "Installer checksum mismatch"
step "Verified the download"
if [ ! -x "$release/locker" ]; then
    mkdir "$tmp/release"
    tar -xzf "$tmp/payload.tgz" -C "$tmp/release"
    if [ "$desktop" = 1 ] && [ '@OS@' = linux ]; then
        missing=$(ldd "$tmp/release/locker-desktop" 2>&1) || fail "Locker Desktop requires a 64-bit glibc Linux desktop"
        case "$missing" in *'not found'*)
            fail "Install GTK 3 and WebKitGTK 4.1 first (Debian: sudo apt install libgtk-3-0 libwebkit2gtk-4.1-0). $missing" ;;
        esac
        cat > "$tmp/release/locker-desktop.desktop" <<ENTRY
[Desktop Entry]
Type=Application
Name=Locker Desktop
Comment=Manage local Locker projects
Exec="$bin/locker-desktop"
Icon=$release/peek.png
Terminal=false
Categories=Development;System;
ENTRY
    fi
    if [ '@OS@' = macos ]; then
        # Keep the release directory private. Apple checks all three execute bits.
        chmod 755 "$tmp/release/locker"
        if [ "$desktop" = 1 ]; then
            chmod 755 "$tmp/release/Locker Desktop.app/Contents/MacOS/locker-desktop"
        fi
        cpu=$(uname -m)
        url="https://github.com/lima-vm/lima/releases/download/v2.3.2/lima-2.3.2-Darwin-$cpu.tar.gz"
        say "Fetching Lima for the private Linux guest..."
        curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 "$url" -o "$tmp/lima.tgz"
        [ "$(digest "$tmp/lima.tgz")" = '@LIMA@' ] || fail "Lima checksum mismatch"
        mkdir "$tmp/release/lima"
        tar -xzf "$tmp/lima.tgz" -C "$tmp/release/lima"
    fi
    if [ -d "$release" ]; then
        [ "$(cat "$release/.locker-release")" = "$id" ] || fail "Unrecognized release directory"
        mv "$tmp/release/locker" "$release/locker"
    else
        echo "$id" > "$tmp/release/.locker-release"
        mv "$tmp/release" "$release"
    fi
fi
step "Unpacked this release"
if [ '@OS@' = macos ]; then
    export LIMA_HOME="$HOME/.locker/lima"
    vm="$release/lima/bin/limactl"
    if [ ! -f "$LIMA_HOME/locker/lima.yaml" ]; then
        "$vm" start --tty=false --name=locker "$release/locker.yaml" </dev/null
    fi
    # Transfer the Linux bundle over SSH. No host filesystem shares.
    "$vm" shell --start --workdir / locker /bin/sh -ec '
        set -eu
        umask 077
        sudo -n loginctl enable-linger "$(id -un)"
        base="$HOME/.local/share/locker"
        mkdir -p "$base/releases"
        dir=$(mktemp -d "$base/releases/.install.XXXXXXXX")
        trap "rm -rf -- \"\$dir\"" EXIT
        tar -xzf - -C "$dir"
        echo "$1" > "$dir/.locker-release"
        if [ ! -d "$base/releases/$1" ]; then mv "$dir" "$base/releases/$1"; fi
        ln -s "$base/releases/$1" "$base/.current-$$"
        mv -Tf "$base/.current-$$" "$base/current"
    ' locker "$id" < "$release/linux.tgz"
    step "Private Linux guest is up"
fi
"$release/locker" run --builtin true ||
    fail "Isolation check failed. Check unprivileged user namespaces and the kernel mount policy."
step "Isolation check passed"
if [ "$desktop" = 1 ]; then
    mkdir -p "$(dirname "$app")" "$(dirname "$menu")"
    if [ '@OS@' = linux ]; then
        [ -x "$release/locker-desktop" ] && [ -f "$release/locker-desktop.desktop" ] || fail "Incomplete desktop bundle"
        ln -s "$release/locker-desktop" "$tmp/desktop"
        ln -s "$release/locker-desktop.desktop" "$tmp/menu"
        mv -Tf "$tmp/desktop" "$app"
        mv -Tf "$tmp/menu" "$menu"
    else
        [ -x "$release/Locker Desktop.app/Contents/MacOS/locker-desktop" ] || fail "Incomplete app bundle"
        ln -s "$release/Locker Desktop.app" "$tmp/desktop"
        mv -fh "$tmp/desktop" "$app"
    fi
    export LOCKER_DESKTOP_INSTALL=1
fi
ln -s "$release/locker" "$tmp/locker"
case "$host" in
    linux-*) mv -Tf "$tmp/locker" "$cli" ;;
    macos-*) mv -fh "$tmp/locker" "$cli" ;;
esac
if [ '@OS@' = macos ]; then
    # Reclaim only explicitly marked guest payloads after successful activation.
    # Existing projects keep all their runtime files until a later upgrade.
    "$vm" shell --workdir / locker /bin/sh -ec '
        base="$HOME/.local/share/locker"
        cd "$base/releases"
        [ "$(pwd -P)" = "$base/releases" ] || exit 0
        [ "$(readlink "$base/current")" = "$base/releases/$1" ] || exit 0
        for lock in "$base"/projects/*/lock; do
            [ ! -f "$lock" ] || flock -n "$lock" true || exit 0
        done
        for d in *; do
            [ "$d" != "$1" ] && [ -d "$d" ] && [ ! -L "$d" ] || continue
            echo "$d" | grep -Eq "^[0-9a-f]{64}$" || continue
            [ ! -L "$d/.locker-release" ] && [ "$(cat "$d/.locker-release" 2>/dev/null)" = "$d" ] || continue
            for proc in /proc/[0-9]*/exe; do
                case "$(readlink "$proc" || true)" in "$base/releases/$d"/*) continue 2 ;; esac
            done
            rm -rf -- "$base/releases/$d"
        done
    ' locker "$id" </dev/null || echo "Keeping old guest versions for a later update." >&2
fi
if [ "${LOCKER_VERIFIED_INSTALL-}" != 1 ]; then "$cli" __locker_register; fi
say "Installed $cli"
if [ "$launch" = 1 ]; then
    if [ '@OS@' = macos ]; then open "$app"
    elif [ -n "${DISPLAY-}${WAYLAND_DISPLAY-}" ]; then "$app" </dev/null >/dev/null 2>&1 &
    else hint "Start Locker Desktop from the application menu when you sign in."
    fi
fi
case ":$PATH:" in *":$bin:"*) ;; *) hint 'For short commands, run export PATH="$HOME/.local/bin:$PATH"' ;; esac
case "$mode" in
    --install-only) ;;
    --demo)
        "$cli" up -f "$release/welcome/locker.toml"
        echo "Open http://127.0.0.1:8090/  |  Stop with $cli down -p welcome" ;;
    project) "$cli" up -f "$file" ;;
esac
exit 0
__LOCKER_PAYLOAD__

#!/bin/sh
# One-file installer. The release builder appends a checked tarball.
set -eu
umask 077
fail() { echo "locker: $*" >&2; exit 1; }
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
[ "$host" = '@OS@-@ARCH@' ] || fail "Use locker-$host.run on this machine."
base="$HOME/.local/share/locker"
version='@VERSION@'
[ "${LOCKER_EXPECTED_VERSION-$version}" = "$version" ] || fail "Installer version mismatch"
if [ -f "$base/release-floor" ]; then
    awk -v v="$version" 'BEGIN {split(v,n,"[.]")} {if (split($0,o,"[.]")!=3) exit 1; for(i=1;i<=3;i++){if(n[i]+0<o[i]+0) exit 1; if(n[i]+0>o[i]+0) exit 0}}' "$base/release-floor" || fail "Refusing to downgrade"
fi
bin="$HOME/.local/bin"
cli="$bin/locker"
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
if [ ! -x "$release/locker" ]; then
    mkdir "$tmp/release"
    tar -xzf "$tmp/payload.tgz" -C "$tmp/release"
    if [ '@OS@' = macos ]; then
        cpu=$(uname -m)
        url="https://github.com/lima-vm/lima/releases/download/v2.3.2/lima-2.3.2-Darwin-$cpu.tar.gz"
        echo "Fetching Lima for the private Linux guest..."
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
        if [ ! -d "$base/releases/$1" ]; then mv "$dir" "$base/releases/$1"; fi
        ln -s "$base/releases/$1" "$base/.current-$$"
        mv -Tf "$base/.current-$$" "$base/current"
    ' locker "$id" < "$release/linux.tgz"
fi
"$release/locker" run --builtin true ||
    fail "Isolation check failed. Check unprivileged user namespaces and the kernel mount policy."
ln -s "$release/locker" "$tmp/locker"
case "$host" in
    linux-*) mv -Tf "$tmp/locker" "$cli" ;;
    macos-*) mv -fh "$tmp/locker" "$cli" ;;
esac
if [ "${LOCKER_VERIFIED_INSTALL-}" != 1 ]; then "$cli" __locker_register; fi
echo "Installed $cli"
case ":$PATH:" in *":$bin:"*) ;; *) echo 'For short commands, run export PATH="$HOME/.local/bin:$PATH"' ;; esac
case "$mode" in
    --install-only) ;;
    --demo)
        "$cli" up -f "$release/welcome/locker.toml"
        echo "Open http://127.0.0.1:8090/  |  Stop with $cli down -p welcome" ;;
    project) "$cli" up -f "$file" ;;
esac
exit 0
__LOCKER_PAYLOAD__

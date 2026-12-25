#!/bin/sh
# Install the standalone Locker CLI for the current user. Never run a project.
# The complete function is parsed before the final call when piped into sh.
install_locker_cli() (
    set -eu
    umask 077
    case "$(uname -s)/$(uname -m)" in
        Linux/x86_64)
            target=linux-x86_64
            expected=411650d62b9c3cc7357e1207c3f1a061677d5e20792d394ac7b1353bc11a7b74 ;;
        Linux/aarch64|Linux/arm64)
            target=linux-aarch64
            expected=d0ed9a38fee032fcd2914a3e98f38014c570c93ed99128f7d8d70fa1125e61e6 ;;
        Darwin/arm64|Darwin/aarch64)
            target=macos-aarch64
            expected=3dba8b02ba58499970290d6a660bb3919c946c8b04605a05f6f130d6cc06ee34 ;;
        Darwin/x86_64)
            target=macos-x86_64
            expected=0bb555ef149a2c05618ce1add46f61c0130f1b7a9ab383a226010e3e730e4ccf ;;
        *) echo 'Locker CLI supports Linux and macOS on x64 and ARM64.' >&2; exit 1 ;;
    esac
    [ "$(id -u)" != 0 ] || { echo 'Run as your regular account without sudo.' >&2; exit 1; }
    p=$(mktemp "${TMPDIR:-/tmp}/locker.XXXXXXXX")
    trap 'rm -f -- "$p"' EXIT
    trap 'exit 1' HUP INT TERM
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 2 \
        "https://github.com/afj176/locker/releases/download/v0.2.2/locker-bootstrap-$target" -o "$p"
    if command -v sha256sum >/dev/null; then actual=$(sha256sum < "$p")
    else actual=$(shasum -a 256 < "$p")
    fi
    [ "${actual%% *}" = "$expected" ] || { echo 'Locker bootstrap checksum mismatch' >&2; exit 1; }
    chmod 700 "$p"
    "$p" install --install-only </dev/null
)
install_locker_cli

#!/bin/sh
# Install the Locker command and its runtime for the current user, without the
# Desktop app. They come from the signed Locker Desktop package of the release
# named below, and `locker update` keeps them current. Never run a project.
# The release pipeline writes the version and the digests when it publishes.
# The complete function is parsed before the final call when piped into sh.
install_locker_cli() (
    set -eu
    umask 077
    version=0.2.24
    case "$(uname -s)/$(uname -m)" in
        Linux/x86_64)
            target=linux-x86_64
            expected=55ba125cb3fe49b0111ffbd7811f5b91a85a684d6dc6fb1b1f2c17b753e809f2 ;;
        Linux/aarch64|Linux/arm64)
            target=linux-aarch64
            expected=b1c9a2060b85a55bcbc6af24b5075718a35be908f3212589aa77743009c2c5b8 ;;
        Darwin/arm64|Darwin/aarch64)
            target=macos-aarch64
            expected=a688a43b6170d787fc2e352fb2b7381463a3c0f1b62a1123f8ba81f0577e3caf ;;
        Darwin/x86_64)
            target=macos-x86_64
            expected=ca0274c6f990a70ba2c658a3eea635c9131dc1052673a45953916fdf5e8bcc0a ;;
        *) echo 'Locker supports Linux and macOS on x64 and ARM64.' >&2; exit 1 ;;
    esac
    [ "$(id -u)" != 0 ] || { echo 'Run as your regular account without sudo.' >&2; exit 1; }
    p=$(mktemp "${TMPDIR:-/tmp}/locker.XXXXXXXX")
    trap 'rm -f -- "$p"' EXIT
    trap 'exit 1' HUP INT TERM
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 2 \
        "https://github.com/afj176/locker/releases/download/v$version/locker-desktop-$target.run" -o "$p"
    if command -v sha256sum >/dev/null; then actual=$(sha256sum < "$p")
    else actual=$(shasum -a 256 < "$p")
    fi
    [ "${actual%% *}" = "$expected" ] || { echo 'Locker package checksum mismatch' >&2; exit 1; }
    # The package holds the app too. Ask it for the command alone.
    LOCKER_CLI_ONLY=1 sh "$p" --install-only </dev/null
)
install_locker_cli

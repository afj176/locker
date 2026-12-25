# Embedded SSH program. Arguments are checked in Rust. No remote download,
# interactive prompts, root privileges or user-provided shell fragments.
set -eu
umask 077
unset LOCKER_FLEET_IDENTITY
export LOCKER_NO_UPDATE=1
fail() { echo "$*" >&2; exit 1; }
[ "$(uname -s)" = Linux ] && [ "$(id -u)" != 0 ] || fail "Choose a regular Linux user"
case "$HOME" in /*) ;; *) fail "Expected an absolute Linux home";; esac
op=$1 pin=$2 key=$3
base=$HOME/.locker/engine
bin=$HOME/.local/bin/locker
[ ! -x "$base/current/locker" ] || bin=$base/current/locker
root=$base
unit=locker-projects.service
if [ "$pin" != host ]; then
    [ "${#pin}" = 43 ] || fail "Invalid operator"
    dir=$HOME/.locker/fleets/$pin/$key
    root=$dir/engine
    unit=locker-$pin-$key.service
    [ ! -x "$root/current/locker" ] || bin=$root/current/locker
    [ ! -e "$dir/retired" ] || fail "Voter has retired"
    if [ "$op" = provision ]; then
        [ -x "$bin" ] || fail "Install Locker on this machine first"
        "$bin" node provision
        mkdir -p "$root"
        if [ ! -L "$root/current" ]; then
            origin=$(readlink -f "$bin")
            ln -s "${origin%/*}" "$root/current" || test -L "$root/current"
        fi
        exit
    fi
    [ -f "$dir/desktop-managed" ] && [ -f "$dir/node.locker-id" ] || fail "No matching Desktop voter. Check the SSH destination."
fi
if [ "$op" = deploy ]; then
    if [ ! -f "$root/boot" ]; then exec "$bin" local receive "--expect=$4"; fi
    mkdir -p "$root/projects"
    exec 9>"$root/lock"
    flock -n 9 || fail "Runtime is busy"
    tmp=$(mktemp "$root/upload.XXXXXXXX")
    trap 'rm -f "$tmp"' EXIT
    cat > "$tmp"
    "$bin" local receive "--expect=$4" < "$tmp" 9>&-
    mv -f "$tmp" "$root/projects/$5.json"
    exit
fi
version() {
    if [ -x "$1" ]; then
        v=$("$1" --version) || fail "Cannot inspect installed Locker"
        echo "${v#locker }"
    else
        echo none
    fi
}
busy() { ! (flock -n 8) 8>>"$dir/node.lock"; }
bootable() {
    command -v systemctl >/dev/null && command -v loginctl >/dev/null &&
    [ "$(loginctl show-user "$(id -u)" -p Linger --value 2>/dev/null)" = yes ] &&
    systemctl --user show-environment >/dev/null 2>&1
}
if [ "$op" = inspect ]; then
    command -v flock >/dev/null && command -v sha256sum >/dev/null && command -v tar >/dev/null || fail "Install flock, sha256sum and tar"
    prev=none boot=off active=host managed=no
    if [ -f "$root/current/.locker-previous" ]; then prev=$(cat "$root/current/.locker-previous"); fi
    if [ -L "$root/current" ]; then managed=yes; fi
    if [ "$pin" != host ]; then
        active=stopped
        if busy; then
            active=legacy
            if [ -f "$dir/serving" ]; then
                read -r pid ver < "$dir/serving" || :
                if [ -e "/proc/$pid/exe" ] && [ "/proc/$pid/exe" -ef "$bin" ]; then active=drain; fi
            fi
        fi
    fi
    if ! bootable; then boot=unavailable; elif [ -f "$root/boot" ] && systemctl --user is-enabled --quiet "$unit"; then boot=on; fi
    value=$(version "$bin")
    echo "$(uname -m) $value $prev $boot $managed $active"
    exit
fi
mkdir -p "$root"
exec 9>"$root/lock"
flock -n 9 || fail "Another Locker operation is running"
old=$(version "$bin")
[ "$old" = "$4" ] || fail "The installation changed. Review again."
if [ "$op" = boot ] || [ "$op" = disable ]; then
    config=$HOME/.config/systemd/user
    mkdir -p "$config"
    service=$config/$unit
    if [ -e "$service" ]; then
        grep -qx '# Managed by Locker Desktop' "$service" || fail "Existing unit is not Locker managed"
    fi
    if [ "$op" = disable ]; then
        if [ -f "$service" ]; then systemctl --user disable "$unit" >&2; fi
        rm -f "$root/boot"
        # Re-enabling startup must never revive a stale deployment.
        if [ "$pin" = host ]; then
            for file in "$root"/projects/*.json; do
                [ ! -f "$file" ] || mv -f "$file" "$file.inactive"
            done
        fi
        exit
    fi
    bootable || fail "Enable systemd user lingering for the SSH account first"
    [ "$old" != none ] || fail "Install Locker first"
    if [ ! -L "$root/current" ]; then
        origin=$(readlink -f "$bin")
        ln -s "${origin%/*}" "$root/current"
    fi
    cat > "$root/start.new" <<'START'
set -eu
unset LOCKER_FLEET_IDENTITY
export LOCKER_NO_UPDATE=1
root=${0%/*}
if [ -e "$root/../desktop-managed" ]; then
    [ ! -e "$root/../retired" ] || exit 0
    exec "$root/current/locker" node serve --state "${root%/*}"
fi
failed=0
for file in "$root"/projects/*.json; do
    [ -f "$file" ] || continue
    "$root/current/locker-project" up missing < "$file" || failed=1
done
exit "$failed"
START
    mv -f "$root/start.new" "$root/start"
    {
        echo '# Managed by Locker Desktop'
        echo '[Unit]'
        echo 'Description=Locker managed runtime'
        if [ "$pin" != host ]; then echo "ConditionPathExists=!%h/.locker/fleets/$pin/$key/retired"; fi
        echo '[Service]'
        if [ "$pin" = host ]; then
            echo 'Type=oneshot'
            echo 'RemainAfterExit=yes'
            echo 'ExecStart=/bin/sh "%h/.locker/engine/start"'
        else
            echo 'Restart=on-failure'
            echo 'RestartSec=5'
            echo "ExecStart=/bin/sh \"%h/.locker/fleets/$pin/$key/engine/start\""
        fi
        echo '[Install]'
        echo 'WantedBy=default.target'
    } > "$service.new"
    mv -f "$service.new" "$service"
    systemctl --user daemon-reload
    systemctl --user enable "$unit" >&2
    : > "$root/boot"
    exit
fi
if [ "$op" = stage ]; then
    mkdir -p "$root/releases"
    work=$(mktemp -d "$root/releases/slot.XXXXXXXX")
    trap 'rm -rf "$work"' EXIT
    cat > "$work/package.tgz"
    echo "$6  $work/package.tgz" | sha256sum -c - >/dev/null || fail "Package transfer failed verification"
    tar -xzf "$work/package.tgz" -C "$work"
    rm -f "$work/package.tgz"
    [ "$(version "$work/locker")" = "$5" ] || fail "Wrong archive version or CPU"
    for name in locker locker-images locker-project locker-runtime-v1; do [ -x "$work/$name" ] || fail "Incomplete node package"; done
    "$work/locker" run --builtin true </dev/null >/dev/null 9>&- || fail "Rootless runtime test failed"
    echo "$old" > "$work/.locker-previous"
    trap - EXIT
    echo "${work##*/}"
    exit
fi
switch_link() {
    ln -s "$1" "$root/link.$$"
    mv -Tf "$root/link.$$" "$root/current"
}
start_node() {
    [ ! -e "$dir/retired" ] || return 1
    if [ -f "$root/boot" ]; then
        systemctl --user restart "$unit" >&2 || return 1
    else
        nohup setsid "$1" node serve --state "$dir" </dev/null >>"$dir/node.log" 2>&1 9>&- &
    fi
    i=0
    until busy; do
        i=$((i+1))
        [ "$i" -lt 50 ] || return 1
        sleep 0.1
    done
    sleep 0.5
    busy
}
stop_node() {
    busy || return 0
    if [ -f "$dir/serving" ]; then
        read -r pid ver < "$dir/serving" || :
        if [ -e "/proc/$pid/exe" ] && [ "/proc/$pid/exe" -ef "$bin" ]; then
            rm -f "$dir/drain-ready" "$dir/restart-request"
            : > "$dir/drain-request"
            i=0
            until [ -f "$dir/drain-ready" ]; do
                i=$((i+1))
                if [ "$i" -gt 150 ]; then
                    rm -f "$dir/drain-request"
                    fail "Active connections could not drain. Kept the serving voter."
                fi
                sleep 0.2
            done
            : > "$dir/restart-request"
        else
            fail "Running node does not match this installation"
        fi
    else
        # 7.6 nodes recognize only their existing graceful stop marker.
        (set -C; echo "upgrade-$$" > "$dir/retired") || fail "Already retired"
    fi
    i=0
    while busy; do
        i=$((i+1))
        [ "$i" -le 100 ] || break
        sleep 0.1
    done
    if [ -f "$dir/retired" ] && [ "$(cat "$dir/retired")" = "upgrade-$$" ]; then rm "$dir/retired"; fi
    [ ! -f "$dir/retired" ] || fail "Membership revoked"
    rm -f "$dir/serving" "$dir/drain-request" "$dir/drain-ready" "$dir/restart-request"
    ! busy || fail "Voter did not stop"
}
case "$op" in
    activate)
        case "$5" in slot.????????) ;; *) fail "Invalid release slot";; esac
        next=$root/releases/$5
        [ -f "$next/.locker-previous" ] && [ "$(cat "$next/.locker-previous")" = "$old" ] || fail "Stale release slot"
        [ "$(version "$next/locker")" = "$6" ] || fail "Release changed";;
    restore)
        next=$(readlink "$root/prior")
        [ "$(version "$next/locker")" = "$5" ] || fail "Previous release unavailable";;
    *) fail "Unsupported operation";;
esac
before=
if [ "$old" != none ]; then
    origin=$(readlink -f "$bin")
    before=${origin%/*}
fi
if [ "$op" = activate ] && [ -n "$before" ]; then
    ln -s "$before" "$root/prior.$$"
    mv -Tf "$root/prior.$$" "$root/prior"
fi
recover() {
    trap - EXIT HUP INT TERM
    if [ -n "$before" ]; then
        switch_link "$before"
        if [ "$pin" != host ]; then
            if [ -f "$dir/retired" ] && [ "$(cat "$dir/retired")" = "upgrade-$$" ]; then rm "$dir/retired"; fi
            rm -f "$dir/drain-request" "$dir/drain-ready" "$dir/restart-request"
            if ! busy; then start_node "$before/locker" || echo "Check original voter startup" >&2; fi
        fi
    else
        rm -f "$root/current"
    fi
    exit 1
}
trap recover EXIT HUP INT TERM
if [ "$pin" != host ]; then stop_node; fi
switch_link "$next"
if [ "$pin" = host ]; then
    mkdir -p "$HOME/.local/bin"
    entry=$HOME/.local/bin/locker
    if [ ! -e "$entry" ] && [ ! -L "$entry" ]; then ln -s "$root/current/locker" "$entry"; fi
    "$root/current/locker" local list >/dev/null
else
    start_node "$root/current/locker" || fail "New voter failed to start"
fi
trap - EXIT HUP INT TERM
echo activated

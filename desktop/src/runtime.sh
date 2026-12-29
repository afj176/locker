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
# A system package keeps one copy for every account, with its command here.
[ -x "$bin" ] || bin=/usr/bin/locker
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
# A package manager leaves this marker beside the programs it owns. It updates
# them. Desktop reports such a copy and never stages a release over it.
packaged() { [ -x "$bin" ] && real=$(readlink -f "$bin") && [ -f "${real%/*}/packaged" ]; }
busy() { ! (flock -n 8) 8>>"$dir/node.lock"; }
bootable() {
    command -v systemctl >/dev/null && command -v loginctl >/dev/null &&
    [ "$(loginctl show-user "$(id -u)" -p Linger --value 2>/dev/null)" = yes ] &&
    systemctl --user show-environment >/dev/null 2>&1
}
if [ "$op" = inspect ]; then
    command -v flock >/dev/null && command -v sha256sum >/dev/null && command -v tar >/dev/null || fail "Install flock, sha256sum and tar"
    prev=none boot=off active=host managed=no source=own
    if packaged; then source=package; fi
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
    echo "$(uname -m) $value $prev $boot $managed $active $source"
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
! packaged || fail "Locker on this machine belongs to its package manager. Update it there."
# Ubuntu 24.04 and later: AppArmor refuses user namespaces to programs without
# a profile, and says so in the kernel's own words for older releases.
refused() {
    [ "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns 2>/dev/null)" = 1 ] &&
    grep -Eqi 'apparmor|not permitted|permission denied' "$1"
}
# The answer to a refusal: one command for a terminal on this machine. It needs
# no file of the release, whose slot is removed on the way out. Its profile
# names every folder Desktop puts a release in for this account, on a machine
# and on a cluster node, so the next update is covered too.
profile() {
    echo apparmor
    told="AppArmor on this machine does not let Locker make user namespaces yet, and Locker runs containers in them."
    case "$HOME" in *[!A-Za-z0-9/._+@-]*)
        echo "$told This account's home folder has characters a ready-made command cannot carry. Add the profile by hand: https://locker.wiki/docs/desktop/#runtime"
        return;;
    esac
    file=/etc/apparmor.d/locker-remote-$(id -u)
    cat <<STEP
$told Sign in to it as $(id -un) and paste this command once:

  printf '%s\n' 'abi <abi/4.0>,' 'profile ${file##*/} "$HOME/.locker/{engine,fleets/*/*/engine}/releases/*/locker{,-project,-images,-runtime-v1}" flags=(unconfined) {' '  userns,' '}' | sudo tee $file > /dev/null && sudo apparmor_parser -r $file

Then try again. The command adds an AppArmor profile for the Locker programs Desktop installs in this account, and updates keep using it. To read or undo it: https://locker.wiki/docs/desktop/#runtime
STEP
}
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
    if ! "$work/locker" run --builtin true </dev/null >/dev/null 2>"$work/.locker-check" 9>&-; then
        # What the release says names its own slot, which is about to go.
        if refused "$work/.locker-check"; then profile; exit 0; fi
        cat "$work/.locker-check" >&2
        fail "Rootless runtime test failed"
    fi
    rm -f "$work/.locker-check"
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

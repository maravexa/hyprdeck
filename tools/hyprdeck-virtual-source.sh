#!/usr/bin/env bash
# Internal. The parent receives bounded encoded video, never a display socket.
set -euo pipefail
root=$1
helper=$2
shift 2
uid=$(id -u)
gid=$(id -g)
runtime="/run/user/$uid"
exec /usr/bin/bwrap --die-with-parent --new-session --unshare-all --clearenv     --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib     --symlink usr/lib64 /lib64 --symlink usr/sbin /sbin     --ro-bind-try /etc/fonts /etc/fonts --ro-bind-try /etc/ld.so.cache /etc/ld.so.cache     --ro-bind-try /etc/machine-id /etc/machine-id     --file 3 /etc/passwd --file 4 /etc/group     --ro-bind "$root" /opt/hd-deps --ro-bind "$helper" /opt/hd-encode.py     --proc /proc --dev /dev --tmpfs /tmp --tmpfs /run --dir /home/hd-view     --perms 0700 --dir "$runtime" --chdir /home/hd-view     --setenv HOME /home/hd-view --setenv XDG_RUNTIME_DIR "$runtime"     --setenv PATH /usr/bin:/bin --setenv LANG C.UTF-8     --setenv WAYLAND_DISPLAY hd-virtual-view --setenv XDG_SESSION_TYPE wayland     --setenv QT_QPA_PLATFORM wayland --setenv GDK_BACKEND wayland     /usr/bin/dbus-run-session -- /usr/bin/bash -c '
    set -euo pipefail
    umask 077
    pipewire >/tmp/pipewire.log 2>&1 &
    children=($!)
    cleanup() { kill -TERM "${children[@]}" 2>/dev/null || true; }
    trap cleanup EXIT
    trap "exit 143" TERM
    trap "exit 130" INT
    for ((i=0; i<25; i++)); do
        [[ ! -S "$XDG_RUNTIME_DIR/pipewire-0" ]] || break
        sleep .1
    done
    [[ -S "$XDG_RUNTIME_DIR/pipewire-0" ]]
    wireplumber >/tmp/wireplumber.log 2>&1 &
    children+=($!)
    deps=/opt/hd-deps/usr
    lib="$deps/lib/x86_64-linux-gnu"
    export WESTON_MODULE_MAP="pipewire-backend.so=$lib/libweston-16/pipewire-backend.so;kiosk-shell.so=$lib/weston/kiosk-shell.so"
    export WESTON_DATA_DIR="$deps/share/weston"
    LD_LIBRARY_PATH="$lib:$lib/weston" "$deps/bin/weston" --no-config         --backend=pipewire --renderer=pixman --shell=kiosk-shell.so         --width=640 --height=360 --socket="$WAYLAND_DISPLAY" >/tmp/weston.log 2>&1 &
    weston=$!
    children+=("$weston")
    for ((i=0; i<25; i++)); do
        [[ ! -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]] || break
        kill -0 "$weston" || break
        sleep .1
    done
    if [[ ! -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]]; then
        cat /tmp/weston.log >&2
        exit 70
    fi
    if (($# == 0)); then
        "$deps/bin/weston-simple-shm" >/tmp/application.log 2>&1 &
    else
        "$@" >/tmp/application.log 2>&1 &
    fi
    app=$!
    children+=("$app")
    export GST_PLUGIN_PATH="$lib/gstreamer-1.0"
    export GST_REGISTRY=/tmp/gstreamer-registry
    # All other children have private stdout; only this FD carries pictures.
    /usr/bin/python3 /opt/hd-encode.py &
    encoder=$!
    children+=("$encoder")
    wait -n "$encoder" "$weston" "$app"
    ' virtual-view "$@"     3< <(printf 'hd-view:x:%s:%s:HyprDeck virtual view:/home/hd-view:/bin/bash\n' "$uid" "$gid")     4< <(printf 'hd-view:x:%s:\n' "$gid")

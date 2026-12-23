#!/bin/sh
# PaPaPad systemd 用户服务启动器。
#
# 与 scripts/papapad-launch.sh（niri spawn-at-startup 用）的区别：
# - 本脚本不重定向日志，stdout/stderr 交给 systemd journal（journalctl --user -u papapad）；
# - 兜底补齐会话环境变量，避免 user manager 未 import 环境时找不到 Wayland/niri。
cd /home/tomdan/PaPaPad || exit 1

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
export DBUS_SESSION_BUS_ADDRESS="${DBUS_SESSION_BUS_ADDRESS:-unix:path=$XDG_RUNTIME_DIR/bus}"

if [ -z "$WAYLAND_DISPLAY" ]; then
    # niri 的套接字形如 niri.<wayland-display>.<pid>.sock，从中还原 WAYLAND_DISPLAY。
    for sock in "$XDG_RUNTIME_DIR"/niri.wayland-*.sock; do
        [ -S "$sock" ] || continue
        base=${sock##*/}
        name=${base#niri.}
        name=${name%.sock}
        WAYLAND_DISPLAY=$(printf '%s' "$name" | cut -d. -f1-2)
        export WAYLAND_DISPLAY
        export NIRI_SOCKET="$sock"
        break
    done
fi

export XDG_SESSION_TYPE="${XDG_SESSION_TYPE:-wayland}"
export XDG_CURRENT_DESKTOP="${XDG_CURRENT_DESKTOP:-niri}"

exec ./target/release/papapad

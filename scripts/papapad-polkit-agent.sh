#!/bin/sh
# PaPaPad Polkit 认证代理入口（systemd 用户服务；也可在 niri 会话内手动调试）。
# 代理自身不提权；密码校验交给系统的 socket 激活 polkit-agent-helper-1。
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

# 认证进程只持有短暂明文密码：不生成 core dump，收紧新文件权限。
umask 077
ulimit -c 0 2>/dev/null || true

exec ./target/release/papapad --polkit-agent

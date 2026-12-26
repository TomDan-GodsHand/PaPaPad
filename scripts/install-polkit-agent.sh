#!/bin/sh
# 安装并启用 PaPaPad 自研 Polkit 认证代理（systemd 用户服务）。
# 用法：脚本只更新 ~/.config/systemd/user 下的用户服务；niri 的 polkit-gnome
# 启动项不会被自动修改（见结尾提示，避免悄悄改坏合成器配置）。
set -eu

REPO=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
BIN="$REPO/target/release/papapad"
UNIT_SRC="$REPO/config/papapad-polkit-agent.service"
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
UNIT_DST="$UNIT_DIR/papapad-polkit-agent.service"

if [ ! -x "$BIN" ]; then
    echo "找不到 $BIN" >&2
    echo "请先构建 release：cd \"$REPO\" && cargo build --release" >&2
    exit 1
fi

install -Dm644 "$UNIT_SRC" "$UNIT_DST"
echo "已安装 $UNIT_DST"

if ! systemctl --user daemon-reload; then
    echo "systemctl --user 不可用：请在 niri 图形会话中重试。" >&2
    exit 1
fi
systemctl --user enable papapad-polkit-agent.service
systemctl --user restart papapad-polkit-agent.service
echo "已启用并启动 papapad-polkit-agent.service"
systemctl --user --no-pager --lines=8 status papapad-polkit-agent.service || true

NIRI_CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}/niri/config.kdl"
if [ -f "$NIRI_CONFIG" ] && grep -Eq '^[[:space:]]*spawn-at-startup[[:space:]].*polkit-gnome-authentication-agent-1' "$NIRI_CONFIG"; then
    echo
    echo "注意：$NIRI_CONFIG 里仍然会启动 polkit-gnome。"
    echo "请删除或注释下面这类启动项（例如）："
    echo '  spawn-at-startup "/usr/lib/polkit-gnome/polkit-gnome-authentication-agent-1"'
    echo "然后 niri validate，并结束当前 polkit-gnome 进程 / 重新登录，确保只保留一个认证代理："
    echo "  pkill -f polkit-gnome-authentication-agent-1"
    echo "  papapad-polkit-agent.service 会在 polkitd 允许后自动完成注册。"
fi

echo
echo "查看日志：journalctl --user -u papapad-polkit-agent -f"

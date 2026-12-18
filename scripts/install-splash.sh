#!/usr/bin/env bash
# PaPaPad 自研启动画面安装脚本（framebuffer 用户态阶段；需 root）。
# 安装后在下次启动时由 systemd 在 greetd 之前向 /dev/fb0 绘制启动图。
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
  echo "请用 root 运行：sudo bash $0" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO="${PAPAPAD_REPO:-$(cd "$SCRIPT_DIR/.." && pwd)}"
BIN="$REPO/target/debug/papapad"
# 启动/关机画面只需要极短的绘制时间：若已构建 release 二进制（≈11MB，绘制约0.12s），优先使用它。
if [ -x "$REPO/target/release/papapad" ]; then
  BIN="$REPO/target/release/papapad"
fi
UNIT_SRC="$REPO/config/papapad-splash.service"

if [ ! -x "$BIN" ]; then
  echo "找不到可执行文件 $BIN，请先 cargo build。" >&2
  exit 1
fi

install -Dm755 "$BIN" /usr/local/bin/papapad-splash
install -Dm644 "$UNIT_SRC" /etc/systemd/system/papapad-splash.service
systemctl daemon-reload
systemctl enable papapad-splash.service

echo
echo "自研启动画面已安装并启用（不立即执行，避免打断当前会话）。"
echo "重启后 systemd 会在 greetd 之前运行："
echo "  /usr/local/bin/papapad-splash --boot-splash"
echo "日志：journalctl -u papapad-splash -b --no-pager"
echo "如果黑屏/异常：TTY(Ctrl+Alt+F3) 登录后执行"
echo "  sudo systemctl disable papapad-splash.service && sudo reboot"

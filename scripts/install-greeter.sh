#!/usr/bin/env bash
# PaPaPad 自研 greeter 安装脚本：需要 root（sudo bash scripts/install-greeter.sh）。
# 安装/配置 greetd + cage 作为底层启动器，图形登录界面/用户选择/PAM 认证由 PaPaPad 自己提供。
# 不会立即重启 greetd（当前 niri 会话可能占用 VT1）；安装后请自行重启电脑测试。
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
  echo "请用 root 运行：sudo bash $0" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO="${PAPAPAD_REPO:-$(cd "$SCRIPT_DIR/.." && pwd)}"
BIN="$REPO/target/debug/papapad"
# release 构建（≈11MB vs debug≈191MB）加载/启动更快，缩短 splash → 登录界面的黑屏空窗。
if [ -x "$REPO/target/release/papapad" ]; then
  BIN="$REPO/target/release/papapad"
fi
DEST=/usr/local/bin/papapad-greeter

if [ ! -x "$BIN" ]; then
  echo "找不到可执行文件 $BIN，请先 cargo build。" >&2
  exit 1
fi

echo "== 1/6 安装 greetd + cage =="
pacman -S --needed --noconfirm greetd cage

echo "== 2/6 安装 PaPaPad greeter 二进制 =="
install -Dm755 "$BIN" "$DEST"
install -Dm755 "$REPO/scripts/papapad-niri-session.sh" /usr/local/bin/papapad-niri-session

echo "== 3/7 创建/准备 greeter 用户 =="
if ! id greeter >/dev/null 2>&1; then
  useradd --system --create-home --home-dir /var/lib/greeter --shell /usr/bin/nologin greeter
fi
for group in video render input; do
  getent group "$group" >/dev/null 2>&1 && usermod -aG "$group" greeter || true
done

echo "== 4/7 创建主题与壁纸共享镜像目录 =="
SYNC_DIR=/var/lib/papapad/greeter-sync
SYNC_OWNER="${SUDO_USER:-root}"
mkdir -p "$SYNC_DIR"
chown "$SYNC_OWNER:greeter" "$SYNC_DIR"
chmod 755 "$SYNC_DIR"
if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ]; then
  if id "$SUDO_USER" >/dev/null 2>&1; then
    su -s /bin/sh "$SUDO_USER" -c "\"$DEST\" --sync-greeter" || true
  fi
fi

echo "== 5/7 PAM 服务 =="
if [ ! -f /etc/pam.d/greetd ]; then
  cat > /etc/pam.d/greetd <<'EOF'
#%PAM-1.0
auth       required     pam_securetty.so
auth       requisite    pam_nologin.so
auth       include      system-local-login
account    include      system-local-login
session    include      system-local-login
EOF
fi
bash "$REPO/scripts/setup-keyring-pam.sh"

echo "== 6/7 greetd 配置（cage 小亭 + 自研 greeter） =="
mkdir -p /etc/greetd
if [ -f /etc/greetd/config.toml ]; then
  cp -a /etc/greetd/config.toml "/etc/greetd/config.toml.bak-papapad-$(date +%s)"
fi
cat > /etc/greetd/config.toml <<'EOF'
[terminal]
vt = 1

[default_session]
command = "cage -s -- /usr/local/bin/papapad-greeter --greeter"
user = "greeter"
EOF

echo "== 7/7 启用 greetd，禁用 getty@tty1（下次启动生效；不停止当前会话） =="
systemctl disable getty@tty1.service >/dev/null 2>&1 || true
systemctl enable greetd.service

echo
echo "安装完成。不要在当前 niri 会话中重启 greetd；请手动重启电脑："
echo "  重启后应出现 PaPaPad 自研图形登录界面，而不是 TTY 登录。"
echo "如果登录失败或无法显示，可在 TTY (Ctrl+Alt+F3) 或正常 SSH 登录后查看："
echo "  journalctl -u greetd -b --no-pager | tail -50"
echo "  /tmp 下如有 greeter 日志也请保留。"

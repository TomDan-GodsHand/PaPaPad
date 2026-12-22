#!/usr/bin/env bash
# PaPaPad Plymouth 定制开机/关机动画一键安装脚本（Arch Linux + systemd-boot + greetd；需 root）。
#
# 功能：
#   1) 备份 mkinitcpio.conf、boot entries、plymouth 配置并生成自动回滚脚本
#   2) 安装 plymouth 并停用旧的静态 framebuffer papapad-splash.service
#   3) 安装 plymouth/papapad 主题（怪诞定格 10fps）并设置 ShowDelay=0
#   4) 向 /etc/mkinitcpio.conf 的 HOOKS 注入 plymouth（位于 udev/systemd 之后）
#   5) 向当前根分区的 systemd-boot entries 追加 splash 与 vt.global_cursor_default=0
#   6) 为 greetd.service 配置 plymouth 平滑交接（消除中间黑屏空窗）
#   7) 运行 mkinitcpio -P 重建 initramfs
#
# 用法：sudo bash scripts/install-plymouth.sh

set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
  echo "请用 root 运行：sudo bash $0" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO="${PAPAPAD_REPO:-$(cd "$SCRIPT_DIR/.." && pwd)}"
THEME_SRC="$REPO/plymouth/papapad"
THEME_DST="/usr/share/plymouth/themes/papapad"

if [ ! -f "$THEME_SRC/papapad.plymouth" ] || [ ! -f "$THEME_SRC/frames/loop-00.png" ]; then
  echo "找不到 Plymouth 主题或动画帧，请先运行：node scripts/generate-plymouth-frames.mjs" >&2
  exit 1
fi

BACKUP="/var/backups/papapad-plymouth-$(date +%Y%m%d-%H%M%S)"
mkdir -p "$BACKUP/entries"

echo "== 1/7 备份现有启动配置到 $BACKUP =="
cp -a /etc/mkinitcpio.conf "$BACKUP/mkinitcpio.conf"
if [ -f /etc/plymouth/plymouthd.conf ]; then
  cp -a /etc/plymouth/plymouthd.conf "$BACKUP/plymouthd.conf"
fi
if [ -f /etc/systemd/system/greetd.service.d/plymouth.conf ]; then
  cp -a /etc/systemd/system/greetd.service.d/plymouth.conf "$BACKUP/greetd-plymouth.conf"
fi
for f in /boot/loader/entries/*.conf; do
  [ -f "$f" ] && cp -a "$f" "$BACKUP/entries/$(basename "$f")"
done

cat > "$BACKUP/rollback.sh" <<EOF
#!/usr/bin/env bash
set -euo pipefail
cp -a "$BACKUP/mkinitcpio.conf" /etc/mkinitcpio.conf
if [ -f "$BACKUP/plymouthd.conf" ]; then
  cp -a "$BACKUP/plymouthd.conf" /etc/plymouth/plymouthd.conf
fi
if [ -f "$BACKUP/greetd-plymouth.conf" ]; then
  cp -a "$BACKUP/greetd-plymouth.conf" /etc/systemd/system/greetd.service.d/plymouth.conf
else
  rm -f /etc/systemd/system/greetd.service.d/plymouth.conf
fi
cp -a "$BACKUP/entries/"*.conf /boot/loader/entries/
systemctl daemon-reload
mkinitcpio -P
echo "已回滚到安装 Plymouth 前的状态，请重启验证。"
EOF
chmod +x "$BACKUP/rollback.sh"

echo "== 2/7 安装 plymouth 并停用旧 papapad-splash.service =="
pacman -S --needed --noconfirm plymouth
if systemctl is-enabled papapad-splash.service >/dev/null 2>&1; then
  systemctl disable papapad-splash.service || true
fi

echo "== 3/7 安装 PaPaPad Plymouth 主题（怪诞定格 10fps） =="
rm -rf "$THEME_DST"
mkdir -p "$THEME_DST/frames"
install -Dm644 "$THEME_SRC/papapad.plymouth" "$THEME_DST/papapad.plymouth"
install -Dm644 "$THEME_SRC/papapad.script" "$THEME_DST/papapad.script"
install -Dm644 "$THEME_SRC/frames/"*.png "$THEME_DST/frames/"

mkdir -p /etc/plymouth
cat > /etc/plymouth/plymouthd.conf <<'EOF'
[Daemon]
Theme=papapad
ShowDelay=0
DeviceTimeout=5
EOF

echo "== 4/7 在 /etc/mkinitcpio.conf 中启用 plymouth hook =="
python3 - <<'PY'
import re
path = "/etc/mkinitcpio.conf"
text = open(path, encoding="utf-8").read()

def patch_hooks(match):
    body = match.group(1)
    tokens = body.split()
    tokens = [t for t in tokens if t != "plymouth"]
    if "kms" in tokens:
        idx = tokens.index("kms") + 1
    elif "udev" in tokens:
        idx = tokens.index("udev") + 1
    elif "systemd" in tokens:
        idx = tokens.index("systemd") + 1
    else:
        idx = 1
    tokens.insert(idx, "plymouth")
    print("mkinitcpio HOOKS 更新为:", " ".join(tokens))
    return f"HOOKS=({' '.join(tokens)})"

new_text, count = re.subn(r"^HOOKS=\(([^)]*)\)", patch_hooks, text, count=1, flags=re.M)
if count == 0:
    raise SystemExit("未在 /etc/mkinitcpio.conf 中找到 HOOKS=(...)")
open(path, "w", encoding="utf-8").write(new_text)
PY

echo "== 5/7 为当前根分区的 systemd-boot entries 追加 splash 参数 =="
ROOT_PARTUUID=$(lsblk -no PARTUUID "$(findmnt -no SOURCE / | sed 's/\[.*//')" | head -1 | tr -d '[:space:]')
if [ -z "$ROOT_PARTUUID" ]; then
  echo "无法确定根分区 PARTUUID" >&2
  exit 1
fi
export ROOT_PARTUUID
python3 - <<'PY'
import glob, os
partuuid = os.environ["ROOT_PARTUUID"]
changed = 0
for path in sorted(glob.glob("/boot/loader/entries/*.conf")):
    text = open(path, encoding="utf-8").read()
    if f"root=PARTUUID={partuuid}" not in text:
        continue
    lines = text.splitlines()
    out = []
    for line in lines:
        if line.strip().startswith("options "):
            parts = line.split()
            for token in (
                "quiet",
                "splash",
                "loglevel=3",
                "rd.udev.log_priority=3",
                "vt.global_cursor_default=0",
            ):
                if token not in parts:
                    parts.append(token)
            out.append(" ".join(parts))
        else:
            out.append(line)
    open(path, "w", encoding="utf-8").write("\n".join(out) + "\n")
    changed += 1
    print("已更新启动项:", path)
if changed == 0:
    raise SystemExit("未找到匹配当前根分区的 systemd-boot entry")
PY

echo "== 6/7 配置 greetd 与 Plymouth 平滑交接（保留 ~1.2s 开机动画仪式感） =="
mkdir -p /etc/systemd/system/greetd.service.d
cat > /etc/systemd/system/greetd.service.d/plymouth.conf <<'EOF'
[Unit]
Conflicts=plymouth-quit-wait.service plymouth-quit.service
After=plymouth-start.service

[Service]
ExecStartPre=-/usr/bin/sleep 1.2
ExecStartPre=-/usr/bin/plymouth quit --retain-splash
EOF
systemctl daemon-reload

echo "== 7/7 重建 initramfs (mkinitcpio -P) =="
mkinitcpio -P

echo
echo "PaPaPad Plymouth 开机/关机动画安装完成！"
echo "备份与一键回滚脚本：$BACKUP/rollback.sh"
echo "本地预演命令（可选，按 Ctrl+C 或等 5 秒自动退出）："
echo "  sudo plymouthd && sudo plymouth --show-splash && sleep 5 && sudo plymouth quit"
echo "重启后即可看到全新的「怪诞定格」PaPaPad 开机与关机动画。"

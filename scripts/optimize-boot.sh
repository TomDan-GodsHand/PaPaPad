#!/usr/bin/env bash
# PaPaPad 启动/关机观感优化（需要 root）：
# 1) systemd-boot 菜单超时 timeout 0 → 直接启动默认项（不展示启动菜单/等待）
# 2) 当前根分区的 systemd-boot entries options 加 quiet loglevel=3 → 减少内核/关机控制台输出
# 备份到 /var/backups/papapad-boot-<时间>/，可手动回滚。
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
  echo "请用 root 运行：sudo bash $0" >&2
  exit 1
fi

BACKUP="/var/backups/papapad-boot-$(date +%Y%m%d-%H%M%S)"
mkdir -p "$BACKUP"

if [ ! -f /boot/loader/loader.conf ]; then
  echo "找不到 /boot/loader/loader.conf（systemd-boot 未安装/未挂载 /boot）" >&2
  exit 1
fi
cp -a /boot/loader/loader.conf "$BACKUP/loader.conf"

python3 - <<'PY'
path = "/boot/loader/loader.conf"
lines = open(path, encoding="utf-8").read().splitlines()
out = []
seen = False
for line in lines:
    if line.strip().startswith("timeout "):
        out.append("timeout 0")
        seen = True
    else:
        out.append(line)
if not seen:
    out.insert(0, "timeout 0")
open(path, "w", encoding="utf-8").write("\n".join(out) + "\n")
print("loader.conf timeout=0")
PY

ROOT_PARTUUID=$(lsblk -no PARTUUID "$(findmnt -no SOURCE / | sed 's/\[.*//')" | head -1 | tr -d '[:space:]')
if [ -z "$ROOT_PARTUUID" ]; then
  echo "无法确定根分区 PARTUUID" >&2
  exit 1
fi
for f in /boot/loader/entries/*.conf; do
  cp -a "$f" "$BACKUP/$(basename "$f")"
done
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
                "loglevel=3",
                "systemd.show_status=never",
                "systemd.log_level=err",
                "udev.log_level=3",
            ):
                if token not in parts:
                    parts.append(token)
            out.append(" ".join(parts))
        else:
            out.append(line)
    open(path, "w", encoding="utf-8").write("\n".join(out) + "\n")
    changed += 1
    print("updated", path)
if changed == 0:
    raise SystemExit("no matching loader entry updated")
PY

systemctl daemon-reload
echo "启动优化完成（备份：$BACKUP）。"
echo "请重启电脑验证：systemd-boot 不再等待菜单，启动画面更早出现，关机时显示自研关机画面。"
echo "回滚：cp -a $BACKUP/loader.conf /boot/loader/loader.conf; cp -a $BACKUP/*.conf /boot/loader/entries/; systemctl daemon-reload"

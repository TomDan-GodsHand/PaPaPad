#!/usr/bin/env bash
# PaPaPad 启用真正的 hibernate（S4）：btrfs swapfile + initramfs resume hook；
# 恢复位置由 systemd-hibernate-resume 的 EFI HibernateLocation 自动提供（不再写 resume= 启动参数，
# 否则冷启动时 initramfs 会尝试从空 hibernation image 恢复并打印 "Unable to resume ... continuing boot process"）。
# 需要 root：sudo bash scripts/install-hibernate.sh
# 会备份 /etc/fstab、/etc/mkinitcpio.conf 和修改的 /boot/loader/entries/*.conf 到
# /var/backups/papapad-hibernate-<时间>/（包含 rollback.sh）。重启后才生效。
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
  echo "请用 root 运行：sudo bash $0" >&2
  exit 1
fi

SWAPFILE=/swap/swapfile
SWAP_SIZE="${PAPAPAD_HIBERNATE_SWAP_SIZE:-12G}"
BACKUP="/var/backups/papapad-hibernate-$(date +%Y%m%d-%H%M%S)"
ENTRY_DIR=/boot/loader/entries

for cmd in btrfs findmnt lsblk python3 mkinitcpio systemctl swapon; do
  command -v "$cmd" >/dev/null || { echo "缺少命令：$cmd" >&2; exit 1; }
done

ROOT_FSTYPE=$(findmnt -no FSTYPE /)
if [ "$ROOT_FSTYPE" != "btrfs" ]; then
  echo "当前根文件系统是 $ROOT_FSTYPE；本脚本只支持 btrfs 根分区的 swapfile 方案。" >&2
  exit 1
fi
mountpoint -q /boot || { echo "/boot 未挂载，无法读取 systemd-boot 条目。" >&2; exit 1; }
grep -qw disk /sys/power/state || { echo "/sys/power/state 不含 disk，内核不支持休眠。" >&2; exit 1; }
command -v mkinitcpio >/dev/null || true

ROOT_SOURCE=$(findmnt -no SOURCE /)
ROOT_DEV="${ROOT_SOURCE%%\[*}"
ROOT_UUID=$(findmnt -no UUID / | head -1 | tr -d '[:space:]')
ROOT_PARTUUID=$(lsblk -no PARTUUID "$ROOT_DEV" | head -1 | tr -d '[:space:]')
if [ -z "$ROOT_UUID" ] || [ -z "$ROOT_PARTUUID" ]; then
  echo "无法确定根分区 UUID/PARTUUID（UUID=$ROOT_UUID PARTUUID=$ROOT_PARTUUID）" >&2
  exit 1
fi

shopt -s nullglob
entries=("$ENTRY_DIR"/*.conf)
matched=()
for entry in "${entries[@]}"; do
  if grep -q "root=PARTUUID=$ROOT_PARTUUID" "$entry"; then
    matched+=("$entry")
  fi
done
if [ "${#matched[@]}" -eq 0 ]; then
  echo "在 $ENTRY_DIR 没有找到含 root=PARTUUID=$ROOT_PARTUUID 的启动条目；不做任何修改。" >&2
  exit 1
fi

mkdir -p "$BACKUP"
cp -a /etc/fstab "$BACKUP/fstab"
cp -a /etc/mkinitcpio.conf "$BACKUP/mkinitcpio.conf"
for entry in "${matched[@]}"; do
  cp -a "$entry" "$BACKUP/$(basename "$entry")"
done
SLEEP_DROPIN=/etc/systemd/sleep.conf.d/90-papapad-hibernate.conf
HAD_SLEEP_DROPIN=0
if [ -f "$SLEEP_DROPIN" ]; then
  cp -a "$SLEEP_DROPIN" "$BACKUP/90-papapad-hibernate.conf"
  HAD_SLEEP_DROPIN=1
fi

echo "== 1/5 创建/复用 btrfs swapfile：$SWAPFILE（$SWAP_SIZE） =="
mkdir -p /swap
if [ ! -f "$SWAPFILE" ]; then
  btrfs filesystem mkswapfile --size "$SWAP_SIZE" "$SWAPFILE"
  chmod 600 "$SWAPFILE"
else
  echo "swapfile 已存在，复用：$SWAPFILE"
  chmod 600 "$SWAPFILE"
fi

if ! swapon --show=NAME --noheadings 2>/dev/null | grep -qx "$SWAPFILE"; then
  swapon "$SWAPFILE"
fi

if ! grep -qE "^[[:space:]]*${SWAPFILE}[[:space:]]" /etc/fstab; then
  printf '\n%s none swap defaults,pri=200 0 0\n' "$SWAPFILE" >> /etc/fstab
fi

OFFSET=$(btrfs inspect-internal map-swapfile -r "$SWAPFILE" | tr -d '[:space:]')
case "$OFFSET" in
  ''|*[!0-9]*) echo "无法获取 swapfile 的 resume offset：$OFFSET" >&2; exit 1 ;;
esac

echo "== 2/5 清理 systemd-boot 启动参数（移除 resume=/resume_offset=，改用 EFI HibernateLocation） =="
export ROOT_UUID ROOT_PARTUUID OFFSET
python3 - <<'PY'
import glob, os, re
uuid = os.environ["ROOT_UUID"]
partuuid = os.environ["ROOT_PARTUUID"]
offset = os.environ["OFFSET"]
changed_any = False
for path in sorted(glob.glob("/boot/loader/entries/*.conf")):
    text = open(path, encoding="utf-8").read()
    if f"root=PARTUUID={partuuid}" not in text:
        continue
    lines = text.splitlines()
    changed = False
    for i, line in enumerate(lines):
        stripped = line.strip()
        if not stripped.startswith("options "):
            continue
        parts = [p for p in stripped.split()
                 if not p.startswith("resume=") and not p.startswith("resume_offset=")]
        lines[i] = " ".join(parts)
        changed = True
    if changed:
        open(path, "w", encoding="utf-8").write("\n".join(lines) + "\n")
        print("updated", path)
        changed_any = True
if not changed_any:
    raise SystemExit("no loader entry options line was updated")
PY

echo "== 3/5 HOOKS 增加 resume =="
python3 - <<'PY'
import re
path = "/etc/mkinitcpio.conf"
text = open(path, encoding="utf-8").read()
m = re.search(r"^HOOKS=\((.*?)\)", text, re.M | re.S)
if not m:
    raise SystemExit("mkinitcpio.conf 中找不到 HOOKS=")
hooks = m.group(1).split()
if "resume" not in hooks:
    if "filesystems" in hooks:
        hooks.insert(hooks.index("filesystems") + 1, "resume")
    else:
        hooks.append("resume")
    text = text[:m.start()] + "HOOKS=(" + " ".join(hooks) + ")" + text[m.end():]
    open(path, "w", encoding="utf-8").write(text)
print("HOOKS=(" + " ".join(hooks) + ")")
PY

echo "== 4/5 重新生成 initramfs =="
TARGET_USER="${SUDO_USER:-tomdan}"
HIBERNATE_DELAY=$(python3 - "$TARGET_USER" <<'PY'
import sys
user = sys.argv[1]
path = f"/home/{user}/.config/papapad/config.toml"
delay = 1800
try:
    import tomllib
    with open(path, "rb") as f:
        config = tomllib.load(f)
    idle = config.get("idle", {})
    # 新配置分通电/电池两套；HibernateDelaySec 是系统级单值，优先取电池档的非 0 值。
    candidates = []
    for profile in ("battery", "ac"):
        section = idle.get(profile)
        if isinstance(section, dict):
            candidates.append(section.get("hibernate_after_secs"))
    candidates.append(idle.get("hibernate_after_secs"))  # 旧版扁平字段
    for value in candidates:
        if isinstance(value, int) and not isinstance(value, bool) and value > 0:
            delay = value
            break
except Exception:
    pass
print(delay)
PY
)
mkdir -p /etc/systemd/sleep.conf.d
printf '[Sleep]\nHibernateDelaySec=%ss\n' "$HIBERNATE_DELAY" > "$SLEEP_DROPIN"
echo "HibernateDelaySec=${HIBERNATE_DELAY}s（Modern Standby 后转休眠）→ $SLEEP_DROPIN"
echo "（PaPaPad 设置里改“睡眠后转休眠”后，需重新运行本脚本同步此值；通电/电池共用此系统级延迟，脚本优先取电池档非 0 值）"

mkinitcpio -P

cat > "$BACKUP/rollback.sh" <<EOF
#!/usr/bin/env bash
# 回滚到安装 hibernate 之前的状态（只恢复启动/initramfs 配置；swapfile 保留不删）
set -euo pipefail
cp -a "$BACKUP/fstab" /etc/fstab
cp -a "$BACKUP/mkinitcpio.conf" /etc/mkinitcpio.conf
for f in "$BACKUP"/*.conf; do
  [ "\$(basename "\$f")" = "mkinitcpio.conf" ] && continue
  cp -a "\$f" "$ENTRY_DIR/\$(basename "\$f")"
done
if [ "$HAD_SLEEP_DROPIN" = "1" ]; then
  mkdir -p /etc/systemd/sleep.conf.d
  cp -a "$BACKUP/90-papapad-hibernate.conf" "$SLEEP_DROPIN"
else
  rm -f "$SLEEP_DROPIN"
fi
mkinitcpio -P
echo "已恢复启动项/initramfs 配置。swapfile $SWAPFILE 还在，可手动 swapoff + 删除。"
EOF
chmod +x "$BACKUP/rollback.sh"

echo "== 5/5 完成 =="
echo "备份/回滚：$BACKUP/rollback.sh"
echo "root UUID=$ROOT_UUID PARTUUID=$ROOT_PARTUUID swapfile_offset=$OFFSET（由 EFI HibernateLocation 自动使用）"
echo "HibernateDelaySec=${HIBERNATE_DELAY}s（来自 ${TARGET_USER} 的 PaPaPad 配置；无配置时默认 1800）"
echo
echo "请手动重启电脑（不要现在 systemctl hibernate）。"
echo "重启后验证："
echo "  busctl --system call org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager CanHibernate"
echo "  期望返回 s \"yes\"; 然后保存工作后测试 sudo systemctl hibernate"
echo "成功后可在 PaPaPad 设置应用「系统休眠 hibernate」填秒数（0 关闭；如 1800/3600）。"

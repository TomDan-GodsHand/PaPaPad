#!/usr/bin/env bash
# 为 greetd 与 passwd 配置 pam_gnome_keyring.so（幂等、带备份）。
# 使用方法：sudo bash scripts/setup-keyring-pam.sh
#
# 效果：
# - 下次经 greetd 输入密码登录时，自动创建/解锁 ~/.local/share/keyrings/login.keyring；
# - 通过 passwd 修改登录密码时，同步更新密钥环主密码；
# - 均使用 optional，绝不会阻塞登录或改密流程。
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
  echo "请用 root 运行：sudo bash $0" >&2
  exit 1
fi

PAM_SO="/usr/lib/security/pam_gnome_keyring.so"
if [ ! -f "$PAM_SO" ]; then
  echo "未找到 $PAM_SO，请先安装 gnome-keyring（sudo pacman -S gnome-keyring）。" >&2
  exit 1
fi

STAMP="$(date +%s)"
GREETD_PAM="/etc/pam.d/greetd"
PASSWD_PAM="/etc/pam.d/passwd"

echo "== 1/2 配置 $GREETD_PAM =="
if [ ! -f "$GREETD_PAM" ]; then
  cat > "$GREETD_PAM" <<'EOF'
#%PAM-1.0

auth       required     pam_securetty.so
auth       requisite    pam_nologin.so
auth       include      system-local-login
auth       optional     pam_gnome_keyring.so
account    include      system-local-login
session    include      system-local-login
session    optional     pam_gnome_keyring.so auto_start
EOF
  echo "已创建 $GREETD_PAM"
else
  HAS_AUTH=0
  HAS_SESSION=0
  grep -Eq '^[[:space:]]*auth[[:space:]].*pam_gnome_keyring\.so' "$GREETD_PAM" && HAS_AUTH=1 || true
  grep -Eq '^[[:space:]]*session[[:space:]].*pam_gnome_keyring\.so' "$GREETD_PAM" && HAS_SESSION=1 || true

  if [ "$HAS_AUTH" -eq 1 ] && [ "$HAS_SESSION" -eq 1 ]; then
    echo "已配置，跳过。"
  else
    cp -a "$GREETD_PAM" "${GREETD_PAM}.bak-papapad-${STAMP}"
    TMP="$(mktemp)"
    python3 - "$GREETD_PAM" "$TMP" "$HAS_AUTH" "$HAS_SESSION" <<'PY'
import re, sys

src, dst, has_auth, has_session = sys.argv[1], sys.argv[2], sys.argv[3] == "1", sys.argv[4] == "1"
lines = open(src, "r", encoding="utf-8").read().splitlines(True)

def insert_after_last(lines, prefix_re, new_line):
    idx = -1
    for i, line in enumerate(lines):
        if re.match(prefix_re, line):
            idx = i
    if idx >= 0:
        lines.insert(idx + 1, new_line)
    else:
        if lines and not lines[-1].endswith("\n"):
            lines[-1] += "\n"
        lines.append(new_line)

if not has_auth:
    insert_after_last(lines, r"^\s*auth\s+", "auth       optional     pam_gnome_keyring.so\n")
if not has_session:
    insert_after_last(lines, r"^\s*session\s+", "session    optional     pam_gnome_keyring.so auto_start\n")

with open(dst, "w", encoding="utf-8") as f:
    f.writelines(lines)
PY
    cat "$TMP" > "$GREETD_PAM"
    rm -f "$TMP"
    echo "已更新 $GREETD_PAM（备份：${GREETD_PAM}.bak-papapad-${STAMP}）"
  fi
fi

echo "== 2/2 配置 $PASSWD_PAM =="
if [ -f "$PASSWD_PAM" ]; then
  if grep -Eq '^[[:space:]]*password[[:space:]].*pam_gnome_keyring\.so' "$PASSWD_PAM"; then
    echo "已配置，跳过。"
  else
    cp -a "$PASSWD_PAM" "${PASSWD_PAM}.bak-papapad-${STAMP}"
    if [ -s "$PASSWD_PAM" ] && [ "$(tail -c 1 "$PASSWD_PAM" | wc -l)" -eq 0 ]; then
      printf '\n' >> "$PASSWD_PAM"
    fi
    printf 'password   optional     pam_gnome_keyring.so\n' >> "$PASSWD_PAM"
    echo "已更新 $PASSWD_PAM（备份：${PASSWD_PAM}.bak-papapad-${STAMP}）"
  fi
else
  echo "未找到 $PASSWD_PAM，跳过。"
fi

echo
echo "--- 当前 $GREETD_PAM ---"
cat "$GREETD_PAM"
if [ -f "$PASSWD_PAM" ]; then
  echo "--- 当前 $PASSWD_PAM ---"
  cat "$PASSWD_PAM"
fi
echo
echo "配置完成。请注销并重新通过 greetd 输入密码登录（或重启电脑）："
echo "登录时会自动创建并解锁 ~/.local/share/keyrings/login.keyring。"

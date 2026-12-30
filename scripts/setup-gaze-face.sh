#!/usr/bin/env bash
# Surface Pro 7+ 人脸解锁（方案 A：GunduLabs/gaze，IR-only /dev/video81）配置与 PAM 接入脚本。
#
# 分两阶段执行（幂等、带时间戳备份、不碰 system-auth / login / sshd）：
#   1. 先以普通用户（不要用 sudo）安装 AUR 包：
#        paru -S gaze-bin
#   2. 配置 IR 桥接可信标记 + 移除 /dev/video81 uaccess ACL + 写入 /etc/gaze/config.toml + 启动 gazed：
#        sudo bash scripts/setup-gaze-face.sh configure
#   3. 以普通用户录入与测试人脸、并把登录密码存入 TPM 供 greetd 解锁密钥环：
#        gaze add-face default
#        gaze test
#        gaze keyring
#        sudo gaze doctor
#   4. 确认 gaze test 稳定通过后，再启用 PAM（greetd + papapad-lock；sudo/polkit-1 幂等检查）：
#        sudo bash scripts/setup-gaze-face.sh enable-pam
#
# 可选：
#   sudo bash scripts/setup-gaze-face.sh enable-pam --force
#   sudo bash scripts/setup-gaze-face.sh status
set -euo pipefail

STAMP="$(date +%s)"
IR_BRIDGE="/usr/local/bin/surface-ir-bridge"
IR_MARKER="/run/surface_ir_bridge_dev"
IR_LOOPBACK="/dev/video81"
IR_CARD_LABEL="Surface IR Camera"
UDEV_RULE="/etc/udev/rules.d/71-surface-ir-no-uaccess.rules"
UDEV_SHADOW="/etc/udev/rules.d/70-uaccess.rules"
UDEV_VENDOR="/usr/lib/udev/rules.d/70-uaccess.rules"
GAZE_CONF="/etc/gaze/config.toml"
PAM_GAZE="/usr/lib/security/pam_gaze.so"
PAM_KEYRING="/usr/lib/security/pam_gnome_keyring.so"
PAM_LOCK="/etc/pam.d/papapad-lock"
PAM_FACE="/etc/pam.d/papapad-face"
PAM_GREETD="/etc/pam.d/greetd"

require_root() {
  if [ "$(id -u)" -ne 0 ]; then
    echo "请用 root 运行：sudo bash $0 ${1:-}" >&2
    exit 1
  fi
}

backup_file() {
  local target="$1"
  if [ -f "$target" ]; then
    cp -a "$target" "${target}.bak-papapad-${STAMP}"
    echo "  已备份：${target}.bak-papapad-${STAMP}"
  fi
}

has_untrusted_ir_acl() {
  if command -v udevadm >/dev/null 2>&1; then
    if udevadm info --query=property --name="$IR_LOOPBACK" 2>/dev/null | grep -Eq '(^|,)uaccess(,|$)|^TAGS=.*:uaccess:'; then
      return 0
    fi
  fi
  if command -v getfacl >/dev/null 2>&1; then
    if getfacl -p "$IR_LOOPBACK" 2>/dev/null | grep -Eq '^user:[^:]+:.w'; then
      return 0
    fi
  fi
  local mode
  mode="$(stat -c '%a' "$IR_LOOPBACK" 2>/dev/null || echo '')"
  if [ -n "$mode" ]; then
    # 其他人有写权限（如 662/666）也不安全
    local other_perm=$(( 8#${mode: -1} ))
    if (( (other_perm & 2) != 0 )); then
      return 0
    fi
  fi
  return 1
}

patch_ir_bridge() {
  echo "== 2/5 为 surface-ir-bridge 写入可信来源标记 ($IR_MARKER) 与 90° 逆时针旋正 =="
  if [ ! -f "$IR_BRIDGE" ]; then
    echo "错误：未找到 $IR_BRIDGE" >&2
    exit 1
  fi

  local need_marker=0
  local need_rotate=0
  local need_flip_dir=0
  grep -q "surface_ir_bridge_dev" "$IR_BRIDGE" || need_marker=1
  if grep -q "np.rot90(out, -1)" "$IR_BRIDGE"; then
    need_flip_dir=1
  elif ! grep -q "np.rot90(out, 1)" "$IR_BRIDGE"; then
    need_rotate=1
  fi

  if [ "$need_marker" -eq 0 ] && [ "$need_rotate" -eq 0 ] && [ "$need_flip_dir" -eq 0 ]; then
    echo "  $IR_BRIDGE 已包含 marker 与正确的 90° 旋正逻辑，跳过修改。"
  else
    local backup="${IR_BRIDGE}.bak-papapad-${STAMP}"
    cp -a "$IR_BRIDGE" "$backup"
    echo "  已备份：$backup"

    python3 - "$IR_BRIDGE" "$IR_MARKER" "$need_marker" "$need_rotate" "$need_flip_dir" <<'PY'
import sys

path, marker = sys.argv[1], sys.argv[2]
need_marker = sys.argv[3] == "1"
need_rotate = sys.argv[4] == "1"
need_flip_dir = sys.argv[5] == "1"
text = open(path, "r", encoding="utf-8").read()

if need_marker:
    helper_block = f'''
BRIDGE_MARKER = {marker!r}
BRIDGE_LOOPBACK = None


def write_bridge_marker(source_node, loopback_node):
    if not source_node or not loopback_node:
        return
    tmp = BRIDGE_MARKER + ".tmp"
    content = f"{{source_node}}\\n{{loopback_node}}\\n"
    with open(tmp, "w", encoding="utf-8") as fh:
        fh.write(content)
    os.chmod(tmp, 0o644)
    os.replace(tmp, BRIDGE_MARKER)
'''

    anchor_setup_hdr = "def setup_graph(entity):"
    anchor_setup_ret = "    return node, csi"
    anchor_main_exit = '        sys.exit(f"no v4l2loopback device labelled {LOOPBACK_LABEL!r}")'

    if anchor_setup_hdr not in text or anchor_setup_ret not in text:
        raise SystemExit("未找到 setup_graph() 锚点，停止修改以避免破坏脚本。")
    if anchor_main_exit not in text:
        raise SystemExit("未找到 main() loopback 锚点，停止修改以避免破坏脚本。")

    text = text.replace(anchor_setup_hdr, helper_block + "\n\n" + anchor_setup_hdr, 1)

    setup_pos = text.index(anchor_setup_hdr)
    ret_pos = text.index(anchor_setup_ret, setup_pos)
    text = (
        text[:ret_pos]
        + "    write_bridge_marker(node, BRIDGE_LOOPBACK)\n"
        + text[ret_pos:]
    )

    exit_pos = text.index(anchor_main_exit) + len(anchor_main_exit)
    text = (
        text[:exit_pos]
        + "\n    global BRIDGE_LOOPBACK\n    BRIDGE_LOOPBACK = loopback"
        + text[exit_pos:]
    )

if need_flip_dir:
    old = "yuyv[..., 0] = np.rot90(out, -1)"
    new = "yuyv[..., 0] = np.rot90(out, 1)"
    if text.count(old) != 1:
        raise SystemExit(f"旋正方向修正锚点匹配次数异常 ({text.count(old)}): {old!r}")
    text = text.replace(old, new, 1)
    text = text.replace(
        "# Surface Pro 7+ OV7251 raw readout is rotated 90 deg CCW; rotate 90 deg CW on output.",
        "# Surface Pro 7+ OV7251 raw readout is rotated 90 deg CW; rotate 90 deg CCW on output.",
    )

if need_rotate:
    replacements = [
        (
            "IR_W, IR_H = 640, 480",
            "IR_W, IR_H = 640, 480\n# Surface Pro 7+ OV7251 raw readout is rotated 90 deg CW; rotate 90 deg CCW on output.\nOUT_W, OUT_H = IR_H, IR_W",
        ),
        (
            "yuyv = np.empty((IR_H, IR_W, 2), dtype=np.uint8)",
            "yuyv = np.empty((OUT_H, OUT_W, 2), dtype=np.uint8)",
        ),
        (
            "yuyv[..., 0] = out",
            "yuyv[..., 0] = np.rot90(out, 1)",
        ),
        (
            "s_fmt(out_fd, BUF_TYPE_OUTPUT, FMT_YUYV, IR_W, IR_H)",
            "s_fmt(out_fd, BUF_TYPE_OUTPUT, FMT_YUYV, OUT_W, OUT_H)",
        ),
        (
            "os.write(out_fd, bytes(IR_W * IR_H * 2))",
            "os.write(out_fd, bytes(OUT_W * OUT_H * 2))",
        ),
    ]
    for old, new in replacements:
        if text.count(old) != 1:
            raise SystemExit(f"旋正补丁锚点匹配次数异常 ({text.count(old)}): {old!r}")
        text = text.replace(old, new, 1)

with open(path, "w", encoding="utf-8") as fh:
    fh.write(text)
PY

    if ! python3 -m py_compile "$IR_BRIDGE"; then
      echo "错误：补丁后 Python 语法校验失败，正在回滚 $backup" >&2
      cp -a "$backup" "$IR_BRIDGE"
      exit 1
    fi
    echo "  已完成补丁并通过语法校验。"
  fi

  systemctl restart surface-ir-bridge.service
  local waited=0
  while [ "$waited" -lt 10 ]; do
    if [ -f "$IR_MARKER" ] && [ "$(wc -l < "$IR_MARKER")" -ge 2 ]; then
      break
    fi
    sleep 0.5
    waited=$((waited + 1))
  done

  if [ ! -f "$IR_MARKER" ]; then
    echo "错误：重启 surface-ir-bridge.service 后仍未生成 $IR_MARKER" >&2
    journalctl -u surface-ir-bridge.service -n 20 --no-pager >&2 || true
    exit 1
  fi

  echo "  $IR_MARKER 内容："
  sed 's/^/    /' "$IR_MARKER"
  ls -l "$IR_MARKER"
}

restrict_ir_acl() {
  echo "== 3/5 收紧 $IR_LOOPBACK 权限（移除普通用户 uaccess 写 ACL） =="
  cat > "$UDEV_RULE" <<EOF
# Gaze requires virtual IR nodes fed by a trusted bridge to be unwritable by unprivileged users.
SUBSYSTEM=="video4linux", KERNEL=="video81", ATTR{name}=="$IR_CARD_LABEL", TAG-="uaccess", GROUP="video", MODE="0660"
EOF
  chmod 644 "$UDEV_RULE"

  udevadm control --reload-rules
  udevadm trigger --action=change "$IR_LOOPBACK"
  udevadm settle --timeout=5 || true
  if command -v setfacl >/dev/null 2>&1; then
    setfacl -b "$IR_LOOPBACK" || true
  fi

  if has_untrusted_ir_acl; then
    echo "  TAG-=\"uaccess\" 未能清除 uaccess 标签，改为在 $UDEV_SHADOW 中排除 $IR_CARD_LABEL。"
    if [ ! -f "$UDEV_VENDOR" ]; then
      echo "错误：未找到 $UDEV_VENDOR，无法自动生成 shadow 规则。" >&2
      exit 1
    fi
    backup_file "$UDEV_SHADOW"
    python3 - "$UDEV_VENDOR" "$UDEV_SHADOW" "$IR_CARD_LABEL" <<'PY'
import sys

src, dst, label = sys.argv[1], sys.argv[2], sys.argv[3]
lines = open(src, "r", encoding="utf-8").read().splitlines(True)
old = 'SUBSYSTEM=="video4linux", TAG+="uaccess"'
new = f'SUBSYSTEM=="video4linux", ATTR{{name}}!="{label}", TAG+="uaccess"'
replaced = 0
out = []
for line in lines:
    if old in line and not line.lstrip().startswith("#"):
        out.append(line.replace(old, new))
        replaced += 1
    else:
        out.append(line)
if replaced == 0:
    raise SystemExit(f"未在 {src} 中找到 {old!r}")
with open(dst, "w", encoding="utf-8") as fh:
    fh.writelines(out)
PY
    chmod 644 "$UDEV_SHADOW"
    udevadm control --reload-rules
    udevadm trigger --action=change "$IR_LOOPBACK"
    udevadm settle --timeout=5 || true
    if command -v setfacl >/dev/null 2>&1; then
      setfacl -b "$IR_LOOPBACK" || true
    fi
  fi

  echo "  当前权限："
  ls -l "$IR_LOOPBACK"
  if command -v getfacl >/dev/null 2>&1; then
    getfacl -p "$IR_LOOPBACK" | sed 's/^/    /'
  fi
  if command -v udevadm >/dev/null 2>&1; then
    udevadm info --query=property --name="$IR_LOOPBACK" | grep -E '^(TAGS|CURRENT_TAGS)=' | sed 's/^/    /' || true
  fi

  if has_untrusted_ir_acl; then
    echo "警告：$IR_LOOPBACK 似乎仍带有 uaccess 或非 root 写 ACL，请检查上面的输出。" >&2
  fi

  local user="${SUDO_USER:-}"
  if [ -n "$user" ] && id -nG "$user" 2>/dev/null | tr ' ' '\n' | grep -qx 'video'; then
    echo "  提示：用户 $user 当前在 video 组内。Gaze 信任 $IR_LOOPBACK 所属组（video）的成员，"
    echo "        所以 root:video 0660 满足 Gaze 安全检查；若希望更严格防重放，可考虑调整组权限。"
  fi
}

detect_ir_driver() {
  local phys_node
  phys_node="$(head -n 1 "$IR_MARKER" 2>/dev/null | tr -d '[:space:]')"
  if [ -z "$phys_node" ]; then
    return 0
  fi
  local dev_name="${phys_node#/dev/}"
  local drv_link="/sys/class/video4linux/${dev_name}/device/driver"
  if [ -e "$drv_link" ]; then
    basename "$(readlink -f "$drv_link")"
  fi
}

write_gaze_config() {
  echo "== 4/5 写入 Gaze 配置 ($GAZE_CONF) =="
  mkdir -p /etc/gaze
  backup_file "$GAZE_CONF"

  local driver_line=""
  local detected_driver
  detected_driver="$(detect_ir_driver || true)"
  if [ -n "$detected_driver" ]; then
    driver_line="ir_source_driver = \"$detected_driver\""
    echo "  检测到物理采集驱动：$detected_driver"
  else
    echo "  未检测到物理采集驱动名，省略 ir_source_driver（Gaze 可选字段）。"
  fi

  cat > "$GAZE_CONF" <<EOF
# Surface Pro 7+ IR-only 人脸解锁配置（由 PaPaPad scripts/setup-gaze-face.sh 生成）
# 说明：
# - 仅使用 /dev/video81（OV7251 红外），避免打开 /dev/video80 前摄时重建 /dev/media0 触发 ENOLINK。
# - emitter_enabled = false：红外补光灯由 surface-ir-bridge 按需自动控制。
# - 首次启动 gazed 会下载 ONNX 模型到 /var/cache/gaze（国内网络可给 gazed 配置 HTTPS_PROXY）。

[inference]
execution_provider = "cpu"
device = "cpu"

[security]
level = "medium"

[cameras]
rgb = ""
ir = "$IR_LOOPBACK"
ir_source_marker = "$IR_MARKER"
${driver_line}
emitter_enabled = false
dark_luma_threshold = 20
auto_rotate = true

[auth]
abort_if_ssh = true
abort_if_lid_closed = true
abort_before_first_resume = false
require_confirmation_lock_screen = false
require_confirmation_elevation = true

[enrollment]
max_templates = 3
min_face_size_ratio = 0.25

[liveness]
enabled = true
threshold = 0.8
max_seconds = 3.0

[storage]
encrypt_templates = true
unlock_gnome_keyring = true
EOF
  chmod 644 "$GAZE_CONF"
}

cmd_configure() {
  require_root "configure"

  echo "== 1/5 检查依赖与硬件节点 =="
  if ! command -v gaze >/dev/null 2>&1 || ! command -v gazed >/dev/null 2>&1 || [ ! -f "$PAM_GAZE" ]; then
    echo "未检测到完整的 gaze-bin 安装（需要 gaze、gazed 与 $PAM_GAZE）。" >&2
    echo "请先以普通用户（不要加 sudo）执行：" >&2
    echo "  paru -S gaze-bin" >&2
    echo "安装完成后再重新运行：" >&2
    echo "  sudo bash $0 configure" >&2
    exit 1
  fi

  if [ ! -c "$IR_LOOPBACK" ]; then
    echo "错误：未找到红外摄像头节点 $IR_LOOPBACK，请检查 surface-camera-loopbacks.service。" >&2
    exit 1
  fi
  if [ ! -c /dev/tpmrm0 ]; then
    echo "错误：未找到 TPM 2.0 设备 /dev/tpmrm0；若确实无 TPM，需手动将 encrypt_templates 设为 false。" >&2
    exit 1
  fi

  patch_ir_bridge
  restrict_ir_acl
  write_gaze_config

  echo "== 5/5 启用并重启 gazed.service =="
  systemctl daemon-reload
  systemctl enable gazed.service
  systemctl restart gazed.service
  sleep 2
  if systemctl is-active --quiet gazed.service; then
    echo "  gazed.service 运行中。"
    systemctl status gazed.service --no-pager -l | head -n 18 || true
  else
    echo "警告：gazed.service 未处于 active 状态，最近日志：" >&2
    journalctl -u gazed.service -n 30 --no-pager >&2 || true
    echo "提示：若正在下载 ONNX 模型或因网络超时失败，可检查代理配置后重启 gazed。" >&2
  fi

  cat <<EOF

配置完成！接下来请以普通用户（不要加 sudo）依次执行：
  1. 录入红外人脸：
       gaze add-face default
  2. 测试识别（多测几次，含暗光与不同角度）：
       gaze test
  3. 录入登录密码到 TPM，使开机 greetd 刷脸也能自动解锁 GNOME 密钥环：
       gaze keyring
  4. 体检：
       sudo gaze doctor

确认 gaze test 稳定通过后，再启用 PAM（greetd + papapad-lock）：
  sudo bash $0 enable-pam
EOF
}

cmd_enable_pam() {
  require_root "enable-pam"
  local force=0
  if [ "${1:-}" = "--force" ]; then
    force=1
  fi

  if [ ! -f "$PAM_GAZE" ]; then
    echo "错误：未找到 $PAM_GAZE，请先安装 gaze-bin。" >&2
    exit 1
  fi

  if [ "$force" -eq 0 ]; then
    if ! systemctl is-active --quiet gazed.service; then
      echo "错误：gazed.service 未运行，暂不启用 PAM（或传 --force 跳过检查）。" >&2
      exit 1
    fi
    if ! [ -d /var/lib/gaze/users ] || [ -z "$(find /var/lib/gaze/users -type f 2>/dev/null | head -n 1)" ]; then
      echo "错误：/var/lib/gaze/users 中还没有已录入的人脸模板，请先执行 gaze add-face default 并用 gaze test 验证。" >&2
      exit 1
    fi
  fi

  echo "== 1/4 写入专用锁屏密码 PAM：$PAM_LOCK（不动 /etc/pam.d/login 与 system-auth） =="
  backup_file "$PAM_LOCK"
  cat > "$PAM_LOCK" <<'EOF'
#%PAM-1.0

-auth      requisite                   pam_faillock.so preauth
auth       [success=1 default=ignore]  pam_gaze.so
auth       substack                    system-local-login
account    include                     system-local-login
EOF
  chmod 644 "$PAM_LOCK"

  echo "== 2/4 写入专用锁屏刷脸 PAM：$PAM_FACE（不触发 pam_faillock authfail） =="
  backup_file "$PAM_FACE"
  cat > "$PAM_FACE" <<'EOF'
#%PAM-1.0

-auth      requisite    pam_faillock.so preauth
auth       required     pam_gaze.so
account    include      system-local-login
EOF
  chmod 644 "$PAM_FACE"

  echo "== 3/4 更新开机登录 PAM：$PAM_GREETD（使用 substack 保证 keyring 交接） =="
  backup_file "$PAM_GREETD"
  if [ -f "$PAM_KEYRING" ]; then
    cat > "$PAM_GREETD" <<'EOF'
#%PAM-1.0

auth       required                    pam_securetty.so
auth       requisite                   pam_nologin.so
-auth      requisite                   pam_faillock.so preauth
auth       [success=1 default=ignore]  pam_gaze.so
auth       substack                    system-local-login
auth       optional                    pam_gnome_keyring.so use_authtok
account    include                     system-local-login
session    include                     system-local-login
session    optional                    pam_gnome_keyring.so auto_start
EOF
  else
    cat > "$PAM_GREETD" <<'EOF'
#%PAM-1.0

auth       required                    pam_securetty.so
auth       requisite                   pam_nologin.so
-auth      requisite                   pam_faillock.so preauth
auth       [success=1 default=ignore]  pam_gaze.so
auth       substack                    system-local-login
account    include                     system-local-login
session    include                     system-local-login
EOF
    echo "  提示：未找到 $PAM_KEYRING，未写入 pam_gnome_keyring.so。"
  fi
  chmod 644 "$PAM_GREETD"

  echo "== 4/4 检查 sudo / polkit-1（不改动 system-auth / login / sshd） =="
  for f in /etc/pam.d/sudo /etc/pam.d/polkit-1; do
    if [ -f "$f" ] && grep -q "pam_gaze" "$f"; then
      echo "  $f：已包含 pam_gaze.so"
    else
      echo "  $f：未包含 pam_gaze.so（通常由 gaze-bin 安装钩子自动配置，可用 gaze doctor 确认）"
    fi
  done

  echo
  echo "=== 运行 gaze doctor（仅供参考，不中断脚本） ==="
  gaze doctor || true

  cat <<EOF

PAM 已启用。重要提示：
- /etc/pam.d/system-auth、/etc/pam.d/login、/etc/pam.d/sshd 未被修改，TTY/SSH 密码登录始终可用作兜底。
- 当前锁屏（src/ui/lock_screen.rs）还需切换到使用 "papapad-lock" PAM 服务，并在 auth_screen 接入自动刷脸触发。
- 如需回滚 PAM：
    sudo cp -a ${PAM_GREETD}.bak-papapad-${STAMP} ${PAM_GREETD}
    sudo rm -f ${PAM_LOCK} ${PAM_FACE}   # 或从对应 .bak-papapad-* 恢复
EOF
}

cmd_status() {
  echo "=== gaze-bin ==="
  command -v gaze || echo "gaze: 未安装"
  [ -f "$PAM_GAZE" ] && echo "pam_gaze.so: 存在 ($PAM_GAZE)" || echo "pam_gaze.so: 缺失"
  echo "=== gazed.service ==="
  systemctl is-active gazed.service 2>&1 || true
  echo "=== bridge marker ==="
  if [ -f "$IR_MARKER" ]; then
    ls -l "$IR_MARKER"
    cat "$IR_MARKER"
  else
    echo "缺失 ($IR_MARKER)"
  fi
  echo "=== $IR_LOOPBACK ACL ==="
  ls -l "$IR_LOOPBACK" 2>&1 || true
  command -v getfacl >/dev/null 2>&1 && getfacl -p "$IR_LOOPBACK" 2>&1 || true
  echo "=== PAM pam_gaze ==="
  grep -n "pam_gaze" /etc/pam.d/greetd /etc/pam.d/papapad-face /etc/pam.d/papapad-lock /etc/pam.d/sudo /etc/pam.d/polkit-1 2>/dev/null || echo "无"
}

case "${1:-}" in
  configure)
    cmd_configure
    ;;
  enable-pam)
    shift
    cmd_enable_pam "$@"
    ;;
  status)
    cmd_status
    ;;
  *)
    cat <<EOF
用法：
  sudo bash $0 configure
  sudo bash $0 enable-pam [--force]
  bash $0 status
EOF
    exit 1
    ;;
esac

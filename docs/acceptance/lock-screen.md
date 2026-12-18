# 自研锁屏组件（Phase 5 功能项，2026-12-18）

## 1. 结论
PaPaPad 现在有自研锁屏组件，替换第三方 `gtklock`。使用 compositor 的 `ext-session-lock-v1` 协议真正锁屏（不是只盖一层可被快捷键绕过的窗口），密码由系统 PAM 验证。

## 2. 实现
- `src/ui/lock_screen.rs`：`papapad --lock` 启动独立 GTK4 应用（application id `io.github.tomdan.papapad.lock`，NON_UNIQUE）。
  - 通过 `gtk4-session-lock = 0.5`（`gtk4_session_lock::Instance`）向 niri 请求 ext-session-lock，并把每个显示器的锁屏窗口 assign 给对应 monitor（Surface 单显示器 eDP-1）。
  - UI：渐变背景、PaPaPad 品牌字、96px 大时钟、日期、密码输入框（GtkPasswordEntry）、「解锁」按钮、错误提示；时钟每秒更新。
  - 认证：`libpam` 最小 FFI，`pam_start("login", username, conversation)` → `pam_authenticate` → `pam_acct_mgmt` → `pam_end`；在 `std::thread` 中阻塞认证，经 `async_channel` + GLib 80ms poll 回 UI。密码不写日志。
  - 成功：`instance.unlock()` → `unlocked` 信号 → app.quit；失败：显示“密码错误，请重试”，清空并重新聚焦，日志只写 PAM 错误码。
  - 已被其他锁占用时：`failed` 信号置位，退出而不创建窗口（`lock()` 可能在返回前同步发 failed，已用 `failed` Cell 守卫）。
- `src/main.rs`：启动时先检查 `--lock`，走 `ui::lock_screen::run()`（不初始化常驻后台）；`run_with_args(&["papapad-lock"])` 避免 GtkApplication 把 `--lock` 当未知选项。
- `src/backend/mod.rs`：控制中心「锁屏」的 `AppCommand::LockSession` 从 `loginctl lock-session` 改为 `spawn_lock_process()`：用 `std::env::current_exe()` 启动 `papapad --lock`（stdout/stderr 写 `/tmp/papapad-lock.log`），tokio task wait 回收子进程，不再经过 gtklock。
- `scripts/papapad-lock.sh`：`exec ./target/debug/papapad --lock > /tmp/papapad-lock.log 2>&1`，供 niri 快捷键与 swayidle 调用。
- `style/main.css`：`.lock-window` 渐变、`.lock-clock` 96px、`.lock-date`、`.lock-entry`、`.lock-unlock`、`.lock-error` 等。
- niri 配置（备份 `~/.config/niri/config.kdl.bak-papapad-lock-1125`）：
  - swayidle `timeout 300` / `before-sleep` 的 `"gtklock -d"` → `"/home/tomdan/PaPaPad/scripts/papapad-lock.sh"`
  - `Super+Alt+L` 的 hotkey-overlay-title 改 “Lock the Screen: PaPaPad”，spawn 改为该脚本
  - `niri validate` 通过；`pkill -x gtklock`，当前 `gtklock` 进程数 0。
  - niri 自启/手动重启的 swayidle 已用新参数重新启动（旧 swayidle 被替换）。

## 3. 真机验证（2026-12-18 11:26–11:28）
- 通过 `niri msg action spawn -- /home/tomdan/PaPaPad/scripts/papapad-lock.sh` 触发：`/tmp/papapad-lock.log` 出现 `自研锁屏已请求锁定，等待 PAM 解锁`，进程 `papapad --lock` 存活。
- 锁屏期间 niri 拒绝 spawn 新进程、`niri msg action screenshot-screen` 不产生文件（ext-session-lock 生效的表现）。
- 用户输入密码解锁：日志
  - `INFO PAM 验证成功，解锁`
  - `INFO 锁屏已解除`
  - `INFO 自研锁屏进程退出`
- 解锁后从 SSH 重新 `niri msg action spawn -- /home/tomdan/PaPaPad/scripts/papapad-launch.sh` 启动主程序 pid 29954；layers 仅 `awww-daemon`、`papapad-dock`、`papapad-topbar`；`org.freedesktop.Notifications` owner 仍为 PaPaPad；swayidle 运行新参数（papapad-lock.sh）。
- 之前用于诊断的 `--pam-check` 用错误密码测试过一次，返回 `认证失败（PAM 7 = PAM_AUTH_ERR）`，证明 PAM 对话/FFI 链路工作；诊断代码已移除。
- 备注：Windows 上传的 tar 曾把 `scripts/*.sh` 权限覆盖成 644，导致后续 niri spawn 失败；已在 Surface `chmod +x scripts/*.sh`，并把三个脚本在 git index 设为 100755（git update-index --chmod=+x）避免同步后再丢权限。

## 4. 已知限制 / 待办
- 当前只给第一个找到的 monitors 循环 assign（代码支持遍历所有显示器，每个显示器一个独立窗口；真机单屏）。
- PAM 服务使用 `login`（没有 `/etc/pam.d/papapad`，因为无 root 写系统配置）；可用，但未来可安装专用 pam 文件收紧。
- **swayidle 仍是第三方 idle 计时器**（不是锁屏 UI）：300s → 自研锁屏脚本，480s → 关闭显示器，resume → 开显示器，before-sleep → 自研锁屏。若要彻底去第三方，可后续实现自己的 idle 监听（读 `/dev/input` / logind idle）。
- 开机停在 TTY：系统没有 display manager（`systemctl get-default` = graphical.target，但 `display-manager.service` 未找到，未安装 sddm/gdm/greetd/lightdm）。目前需 tty 登录后运行 `niri-session`，与锁屏组件无关；要不要加登录管理器待用户定。

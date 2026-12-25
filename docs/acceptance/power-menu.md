# 电源菜单（长按电源 + 音量键 3 秒）

## 交互
- 正常亮屏桌面下，同时**按住电源键 + 音量加（或音量减）键至少 3 秒** → 自研 idle 的 evdev 线程检测组合键，发送 `AppEvent::PowerMenuRequested`。
- 主界面弹出全屏遮罩 + 居中电源面板，4 个按钮：
  1. **重启** → `AppCommand::Reboot` → `systemctl reboot`
  2. **休眠** → `AppCommand::Hibernate` → `systemctl hibernate`（正式 S4，已配置 swap/resume）
  3. **关机** → `AppCommand::PowerOff` → `systemctl poweroff`
  4. **注销** → `AppCommand::Logout` → `niri msg action quit --skip-confirmation`，结束 niri 会话回到自研 greeter 重新登录（退出登录）
- 轻点遮罩空白处 / Esc 关闭；不执行任何操作。
- 电源键单独短按仍保持：亮屏 → 锁屏并关闭显示器；熄屏 → 唤醒显示器并保留锁屏。
- 锁屏状态下长按组合键会被忽略（不会在锁屏之上弹电源菜单）。
- 控制中心**不再有电源栏**（原锁屏/睡眠/重启/关机按钮整块移除）；睡眠/自动休眠仍由 `PAPAPAD [idle.ac]` / `[idle.battery]` 的 Windows 式计时自动管理（通电 300/480/0/0、电池 180/300/600/1800 秒默认；旧版扁平 `[idle]` 自动迁移）。
- 调试：`PAPAPAD_SHOW_POWER_MENU=1 papapad` 启动时立即打开电源菜单，用于截图/视觉验证。

## 实现
- `src/backend/idle.rs`：evdev 追踪 `KEY_POWER`、`KEY_VOLUMEUP`、`KEY_VOLUMEDOWN` 的按下状态；`power_down && (volume_up || volume_down)` 持续 ≥3s 且当前未锁屏时 `events.try_send(PowerMenuRequested)`；电源键单按改为在**松开**时判断（若这次是按来唤醒屏幕或已触发组合键，则抑制松开动作）；音量键仍计入普通活动。
- `src/protocol.rs`：`AppEvent::PowerMenuRequested`；`AppCommand::Hibernate`、`AppCommand::Logout` 重新加入（供电源菜单使用）。
- `src/backend/mod.rs`：Hibernate 执行 `systemctl hibernate`；Logout 执行 `niri msg action quit --skip-confirmation`。
- `src/ui/power_menu.rs`：独立 GTK layer-shell overlay（namespace `papapad-power-menu`，Layer::Overlay，全屏遮罩，键盘 Exclusive 支持 Esc），主题/形态随主界面切换。
- `src/ui/topbar.rs`：创建并接收 `PowerMenuRequested` 打开；打开前关闭通知/控制中心、开始菜单；主题/形态同步。
- `style/main.css`：`.power-menu-*` 样式（遮罩、面板、4 个按钮）。
- `src/ui/center_panel.rs`：移除整个 power bar。

## 验证状态（2026-12-18 15:28）
- 构建成功，无 warning；`cargo test` 29 passed。
- 用户解锁后 watcher 于 15:26:54 重启主程序；**真实长按组合键验证**：15:27:31 日志 `电源键+音量键长按 3 秒 → 打开电源菜单`、`电源菜单打开`；15:27:32 关闭。随后单按电源键：15:27:36 锁屏 + `power-off-monitors`；15:27:37 唤醒；15:27:40 PAM 解锁成功。新行为已实测。
- 视觉截图 `power-menu1.png`（通过 `PAPAPAD_SHOW_POWER_MENU=1` 启动主程序后 niri screenshot-screen 截取）：全屏暗色遮罩 + 居中浅色圆角面板，标题「电源」、提示「长按电源键 + 音量键 3 秒唤起」、2×2 按钮「重启 / 休眠 / 关机 / 注销」。截完后已恢复正常主程序（pid 74088）。
- 注：未做真实的关机/重启/注销/休眠按钮点击测试（避免打断当前会话）；注销依赖 niri 的 `quit` 命令行为：会话退出后 greetd 应重新启动 greeter。

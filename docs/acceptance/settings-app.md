# PaPaPad 设置应用（独立进程，初版简单界面）

## 启动
- `papapad --settings`：独立 GTK4 应用（application id `io.github.tomdan.papapad.settings`，NON_UNIQUE），不依赖主程序存活。
- 桌面入口：`config/papapad-settings.desktop`（安装到 `~/.local/share/applications/papapad-settings.desktop`，开始菜单可搜索「PaPaPad 设置」）。
- `src/ui/settings.rs`。

## 界面 / 字段（全部映射到真实 `~/.config/papapad/config.toml`）
- **外观与模式**：主题（跟随系统/亮色/暗色）→ `theme.scheme`；模式策略（自动/锁定桌面/锁定平板）→ `mode.policy`
- **顶栏**：桌面高度、平板高度（px）→ `topbar.desktop_height/tablet_height`；动态岛；空闲隐藏灵动岛；桌面恢复横屏
- **Dock**：位置（底部/左侧/右侧/顶部）→ `dock.position`；窗口范围（当前/全部工作区）；平板边缘阈值（px）；固定应用（逗号分隔 `.desktop` id）
- **虚拟键盘**：平板自动弹出；横屏高度；竖屏高度
- **空闲与锁屏（通电 / 不通电两套策略）**：设置页拆为「通电时」`[idle.ac]` 与「不通电（电池）时」`[idle.battery]` 两组，各含空闲锁定、关闭显示器、睡眠 Modern Standby、睡眠后转休眠四个秒数。
  - 通电默认值：锁定 300s、息屏 480s、睡眠 0（关闭）、休眠 0（关闭）——只锁屏息屏，不睡眠不休眠，适合长时间运行任务。
  - 电池默认值：锁定 180s、息屏 300s、睡眠 600s、休眠 1800s——更快进入低功耗保续航；0 表示关闭该项。
  - 校验：息屏 ≥ 锁定；睡眠为 0 或 ≥ 息屏；休眠仅在睡眠启用时保留（否则归一化为 0）。非法值会在设置控件里自动修正。
  - 后端 `src/backend/idle.rs` 每次循环读取 `/sys/class/power_supply` 外接电源在线状态，实时在 `[idle.ac]` / `[idle.battery]` 间切换（插拔电即切换，无需重启）；环境变量 `PAPAPAD_IDLE_*_SECS` 仍可覆盖当前生效的阈值。
  - 旧版扁平 `[idle]` 字段自动迁移：缺失字段按旧默认（300/480/900/1800）补齐，并同时写入 `[idle.ac]` 与 `[idle.battery]`，升级后原有行为不变；保存时写为新结构。
  - 睡眠后转休眠的秒数受 systemd 全局 `HibernateDelaySec` 限制（两套策略共用），修改后需重新运行 `sudo bash scripts/install-hibernate.sh` 同步（脚本优先取电池档非 0 值，其次通电档，其次旧扁平字段）。
- **壁纸**：启用；亮色路径；暗色路径
- 底部：重新载入 / 保存并应用 / 关闭 + 状态行
- 写入使用 `toml::to_string_pretty` 全量写回；先读取现有 config 保留未在界面展示的字段（如 `theme.css_hot_reload`、`wallpaper.transition`、`gestures`）。

## 与 PaPaPad 联动
- 新增本地 Unix socket 控制通道：`$XDG_RUNTIME_DIR/papapad-control.sock`（`src/backend/control.rs`，主程序启动后在独立线程监听；runtime 目录用户私有）。
- 设置点「保存并应用」→ 写 config.toml → 向 socket 发 `reload-config`。主程序重读 config 并向命令通道发：
  - `SetThemeScheme(config.theme.scheme)` → `AppEvent::ThemeChanged` → 立即改 TopBar/Dock/StartMenu/CenterPanel 主题class
  - `SetModePolicy(config.mode.policy)` → ModeEngine 立即切换自动/锁定桌面/锁定平板
  - 响应 `ok: ...`；设置应用显示提示。
- 其余结构项（Dock 位置/固定应用/顶栏高度/动态岛/VKBD/空闲时间/壁纸/桌面恢复横屏）已写入 config，PaPaPad 下次启动读取生效（当前初版不做完整热重载）；设置界面 hint 明确说明。
- 控制 socket 另支持 `lock` → `AppCommand::LockSession`（自研锁屏）。

## 构建 / 验证状态（2026-12-18 11:40）
- 新增 `[idle]` Config 字段 + `config.example.toml`；`idle::spawn(lock_after, off)` 由 backend 读取 config（仍保留 `PAPAPAD_IDLE_LOCK_SECS` / `PAPAPAD_IDLE_OFF_SECS` 调试覆盖）。
- `cargo build` exit 0、无 warning；`cargo test` 27 passed（config example/default 仍通过）。
- **尚未真机查看设置窗口/点保存**：此时 niri 会话未运行（用户在 TTY，未重新 `niri-session`）。需要登录 niri 后验证界面、保存写文件、控制 socket 的 reload-config 与 lock。
- `papapad-settings.desktop` 已安装到 Surface 的 `~/.local/share/applications/`（待开始菜单扫描）。

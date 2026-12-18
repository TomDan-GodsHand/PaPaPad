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
- **空闲与锁屏**：空闲锁定秒数 → `idle.lock_after_secs`（默认 300）；关闭显示器秒数 → `idle.display_off_after_secs`（默认 480）；睡眠 Modern Standby 秒数 → `idle.sleep_after_secs`（默认 900；0=关闭；非 0 须≥息屏时间）；睡眠后转休眠秒数 → `idle.hibernate_after_secs`（默认 1800，Windows Hibernate after 语义；0=不转，需睡眠>0；修改后需重新运行 sudo bash scripts/install-hibernate.sh 同步 HibernateDelaySec）；保存前校验关闭时间 ≥ 锁定时间。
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

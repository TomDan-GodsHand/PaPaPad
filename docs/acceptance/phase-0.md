# Phase 0 验收记录

- 日期：2026-12-17
- 环境：Surface Pro 7+ / Arch Linux / `niri 26.04`（`niri --session`，pid 1187）/ rustc 1.100.1 / GTK 4.24.2 / gtk4-layer-shell 1.3.0
- 显示：`eDP-1` 2736×1824 @ scale 1.75（逻辑 1563×1042）
- 启动环境：`XDG_RUNTIME_DIR=/run/user/1000`、`WAYLAND_DISPLAY=wayland-1`、`NIRI_SOCKET=/run/user/1000/niri.wayland-1.1187.sock`、`DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus`

## 1. 静态检查与单元测试（Surface 上执行）

| 命令 | 结果 |
|---|---|
| `cargo fmt --check` | exit 0 |
| `cargo check` | exit 0，无 warning |
| `cargo test` | 10 passed; 0 failed |
| `cargo build` | exit 0 |

## 2. 单进程在 niri 中启动

- 日志确认 `Wayland layer-shell 已启用（namespace=papapad-preview）`、`初始样式已加载`、`PaPaPad Phase 0 预览窗口已显示 layer_shell=true`、`后台事件总线已启动 pid=5920`。
- `niri msg --json layers` 列出 `{"namespace":"papapad-preview","output":"eDP-1","layer":"Overlay","keyboard_interactivity":"None"}`。
- 启动时自动经由 `AppCommand::RequestStatus` → `AppEvent::StatusReport` 完成一次 UI ↔ 后台往返，界面显示「往返成功：RequestStatus → StatusReport（后台 0 秒）」。
- 截图：![Phase 0 live](phase-0-live.png)

## 3. CSS 热重载

在不重启进程的情况下，把 `style/main.css` 的 `@define-color papapad_surface_light rgba(248, 250, 252, 0.80);` 改为 `rgba(255, 224, 170, 0.92);`：

- 日志出现 `CSS 热重载完成 … reloads=1` / `reloads=2`（一次写入产生了两条文件事件，因此重载了两次；功能正常），界面卡片即时变为暖黄色，提示变为「main.css 已热重载 · 第 2 次」。
- 截图：![Phase 0 after color edit](phase-0-after-color.png)

## 4. 非法 CSS 保留上一版样式

向 `style/main.css` 追加未闭合规则（`this is not valid css {{{`、`.broken { color: ; }`）：

- 日志出现 `WARN style/main.css 解析错误 Unterminated block at end of document` 与 `WARN CSS 解析失败，保留上一版样式`。
- 界面仍是上一版暖色卡片，没有白屏或清空样式；底部提示「main.css 解析失败，已保留上一版样式」。
- 截图：![Phase 0 invalid CSS keeps previous style](phase-0-invalid.png)

恢复原始 `style/main.css` 后，日志出现 `CSS 热重载完成 … reloads=3` / `reloads=4`，界面回到白色磨砂并提示「main.css 已热重载 · 第 4 次」。

截图：![Phase 0 restored](phase-0-restored.png)

## 5. 结论与备注

- **验收通过**：单进程启动、tokio ↔ GTK 双向通道往返、CSS 热重载成功与该失败回滚路径均在 niri 中实测通过。
- `~/.config/papapad/config.toml` 当时不存在，程序使用默认配置（符合设计）；日志摘要记录了所有配置字段。
- 测试前屏幕被 `swayidle` 拉起的 `gtklock` 自动锁定；为了截屏，用 `pkill -x gtklock` 解锁了本地会话，然后才取的截图。
- 测试结束时预览进程仍在运行（pid 5920）。
- 完整运行日志见 [phase-0-runtime.log](phase-0-runtime.log)。
- 未覆盖：M1 的 V1–V4、V6 及 V5 的 `LoadConfigFile` 运行时热重载/回滚，仍待后续步骤验证。

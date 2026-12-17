# Phase 1 验收记录（CP1 可视化验收包）

- 日期：2026-12-17
- 环境：Surface Pro 7+ / Arch Linux / `niri 26.04`（`niri --session`，pid 1187）/ GTK 4.24.2 / gtk4-layer-shell 1.3.0
- 显示器：`eDP-1` 2736×1824 @ scale 1.75（逻辑 1563×1042）
- 运行方式：`niri msg action spawn -- /tmp/papapad-launch.sh`（由 niri 拉起，进程属于 seat0 的 wayland 会话，日志写入 `/tmp/papapad-run.log`）
- 验证时已临时停掉 `waybar` 与 `swayidle`；`~/.config/papapad/config.toml` 默认不存在（Auto 策略）

## 1. 构建与测试

| 命令 | 结果 |
|---|---|
| `cargo fmt --check` | exit 0 |
| `cargo check` | exit 0，无 warning |
| `cargo test` | 19 passed; 0 failed |
| `cargo build` | exit 0，无 warning |

## 2. Desktop 顶栏（Auto 策略）

![Phase 1 Desktop TopBar](phase-1-live.png)

- `niri msg --json layers`：`papapad-topbar`，`layer: Top`，`keyboard_interactivity: None`，输出 `eDP-1`。
- 左簇显示日期时间；中央灵动岛为 Idle 细条；右簇显示形态「桌面」、Wi-Fi `Mikoptik`、蓝牙、电量与降级标记。
- 启动时 FormFactorEngine 枚举到 Type Cover、外接键盘 0，决定 `Desktop`，通过包装配置校验 → 原子替换 `papapad-mode.kdl` → 收到 `ConfigLoaded { failed: false }` 后提交形态。
- 当 `tomdan` 不在 `input` 组时，`SW_TABLET_MODE` 节点（`/dev/input/event19`）打不开，后端上报 `SubsystemDegraded { module: "mode-evdev" }`，顶栏右侧出现 ⚠；这是预期的降级标记。此时仍能通过 udev 键盘枚举判断 Type Cover 是否接入。

## 3. 灵动岛 OSD

**音量**：执行 `wpctl set-mute @DEFAULT_AUDIO_SINK@ 0; wpctl set-volume @DEFAULT_AUDIO_SINK@ 0.30` 后，灵动岛展开为「音量 30%」+ 进度条：

![Volume OSD](phase-1-osd-volume.png)

**亮度**：通过 logind 会话对象 `/org/freedesktop/login1/session/_33` 调 `Session.SetBrightness("backlight", "intel_backlight", 57600)`（60%），后端轮询到 `actual_brightness` 变化后展开「亮度 60%」：

![Brightness OSD](phase-1-osd-brightness.png)

两条 OSD 均在 1.5s 后自动收回 Idle；亮度已恢复 96000、音量恢复 40%。

## 4. Tablet 模式（ForceTablet 测试配置）

临时写 `~/.config/papapad/config.toml`：`[mode]\npolicy = "tablet"`，重启应用后：

- 日志：`FormFactorEngine 提交有效形态 candidate=Tablet policy=ForceTablet`；
- `~/.config/niri/papapad-mode.kdl` 变为 `prefer-no-csd` + `proportion 1.0`，niri 热重载成功；
- 顶栏切换为 `.mode-tablet`（高度 34px），右簇显示「平板」；
- 由 niri spawn 启动的进程调用 `ClaimAccelerometer` 成功，`AccelerometerOrientation` 为 `normal`；
- 截图见下（测试后已删除测试配置，应用已回到 Auto/Desktop）。

![Tablet mode TopBar](phase-1-tablet-mode.png)

## 5. 待真机人工确认 / 已知限制

- **`input` 组**：尚未加入 `tomdan`，因此 `SW_TABLET_MODE` 读不到（降级 ⚠）。
  需要执行 `sudo usermod -aG input tomdan` 并重新进入 niri 会话，才能验证「反折 Type Cover」的 SW 开关路径；当前未加组时仍可通过**拔出/插回 Type Cover** 触发 udev 枚举路径。
- **硬件双态切换**：Auto 策略下拔掉 Type Cover → Tablet、插回 → Desktop 的完整用户操作尚未验证（单测覆盖判定规则；ForceTablet + kdl 热重载已在真机验证）。验证点：灵动岛提示、顶栏高度切换、模式标签、`papapad-mode.kdl`、新窗口标题栏/列宽。
- **重力旋转**：只验证了 `ClaimAccelerometer` 成功与 `normal` 读取；真实倾斜/旋转后的 niri 输出旋转与 400ms 防抖尚未用硬件动作验证。
- **MPRIS 媒体胶囊**：已实现 playerctl 轮询与 Unit Test；真实播放器（Firefox/音乐）尚未验证，暂停/播放切换与无播放器空态未实测。
- **IslandCard**：点击灵动岛暂未展开卡片（Phase 1 规划项，标为后续补齐）；`WindowActionPopover` 等随 Phase 2/3。
- **V2/V3/V4 Spike**：仍未完成（见 [spike-report.md](../spike-report.md)）。
- 测试期间临时停掉 `swayidle` 与 `waybar`；重新进入 niri 会话后它们按原配置回来。
- 完整桌面测试日志：[phase-1-runtime.log](phase-1-runtime.log)。（该日志来自最终 Desktop/Auto 启动。）

## 6. 用户真机反馈后的顶栏修订（2026-12-17）

用户真机测试：拔掉 Type Cover → 平板模式正常；插回 → 桌面模式正常；侧边音量键 → OSD 正常；**旋转设备没有触发旋转**（日志 16:38:58–16:39:04 Tablet 期间没有 orientation 变化事件，仍待查）。

根据用户对外观的反馈，已完成并重新真机截图：

1. **TopBar 透明无背景**：`topbar-frame` 的底色/边线已去除；仅保留文字与灵动岛。
2. **灵动岛无信息时隐藏**：`island_button.set_visible(false)`；OSD/通知出现时才显示，结束后再次隐藏。
3. **字体加粗**：时钟、状态项、OSD 文案统一 `font-weight: bold`。
4. **根据壁纸自动选黑/白字**：新增 `WallpaperContrast` 后端任务读取 `awww query`；纯色解析 RGB 亮度，图片采样顶部 12% 条带的平均亮度，阈值 `0.55`。
   - 当前黑底 `color: 000000` → `light_text=true` → 白字（见下图）；
   - 临时 `awww clear FFFFFF` 后 → 日志 `壁纸对比度更新 light_text=false`，界面切为黑字（见 `phase-1-light-wallpaper-contrast.png`）；之后已恢复 `000000`。
5. **不再显示「桌面/平板」文字**；右簇只留 Wi‑Fi、蓝牙、电量。
6. **降级提示改为灵动岛 toast**，移除了顶栏固定的 ⚠ 图标。

修订后的空闲态（透明背景 + 白字 + 隐藏灵动岛）：

![透明 TopBar 空闲态](phase-1-transparent-idle.png)

修订后的 OSD（仅灵动岛有底色）：

![透明 TopBar 音量 OSD](phase-1-transparent-osd.png)

白色壁纸时自动切换为黑字：

![浅色壁纸自动黑字](phase-1-light-wallpaper-contrast.png)

验证：`cargo test` 21 passed / 0 failed；`cargo build` 无 warning；`壁纸对比度更新 light_text=true/false` 已由真机日志确认。

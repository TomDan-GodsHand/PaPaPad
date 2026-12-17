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

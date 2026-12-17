# PaPaPad M1 Spike Gate 报告

- 日期：2026-12-17
- 环境：Surface Pro 7+ / Arch Linux / `niri 26.04`（8ed0da4） / rustc 1.100.1 / GTK 4.24.2 / gtk4-layer-shell 1.3.0 / wvkbd 0.21 / fcitx5 5.1.25
- 说明：本报告只记录**已观察到**的结果；未完成项明确标为待做，不把计划当通过。

## 状态总览

| 编号 | 状态 | 结论 |
|---|---|---|
| V1 | ✅ 通过 | `wvkbd-mobintl --hidden` 预热后，`SIGUSR2` 显示、`SIGUSR1` 隐藏，进程保持存活 |
| V2 | ✅ 通过（基本） | fcitx5 addon 已构建并被加载；FocusTest Entry 获焦触发焦点=true，切窗/关窗触发 false→true；本地 socket 转发到 PaPaPad 监听端成功 |
| V3 | 🟡 已实装 | StartMenu 改为 `GtkOverlay`：全屏 `.start-menu-backdrop` 铺底并带 click gesture → 点击外部关闭；面板为上层 Overlay 子控件。dim/层级截图已确认，真实鼠标点击待用户确认 |
| V4 | 🟡 运行时切换通过 | `examples/spike_kbmode` 实测已映射层 `keyboard_interactivity`: None → OnDemand → Exclusive → None；Esc/关闭后焦点恢复尚未单独用物理键盘验证 |
| V5 | ✅ 通过 | 候选 kdl 用包装配置校验；非法候选被拦；niri 热重载成功/失败事件与回滚路径已实测 |
| V6 | ✅ 通过（带注意项） | `Session.SetBrightness` 可通过 seat0 活跃会话修改 `intel_backlight`；`/session/auto` 从 SSH 进程调用会失败；`brightnessctl set` 对 tomdan 无权限 |

## V1 · wvkbd 预热与信号显隐

步骤（均在同一 niri 会话里，以 `XDG_RUNTIME_DIR=/run/user/1000`、`WAYLAND_DISPLAY=wayland-1`、`NIRI_SOCKET=/run/user/1000/niri.wayland-1.1187.sock` 执行）：

1. `wvkbd-mobintl --help` 显示 `--hidden - Start hidden (send SIGUSR2 to show)`，与修正后的设计一致。
2. `setsid nohup wvkbd-mobintl --hidden > /tmp/wvkbd.log 2>&1 &` → `niri msg --json layers` 里**没有** wvkbd 层。
3. `kill -USR2 <pid>` → niri layers 出现 `{"namespace":"wvkbd","output":"eDP-1","layer":"Overlay","keyboard_interactivity":"None"}`，屏幕底部显示键盘。
4. `kill -USR1 <pid>` → wvkbd 层从 layers 消失，进程仍存活（`Ssl`）。

证据截图：[v1-wvkbd-shown.png](acceptance/v1-wvkbd-shown.png)（显示时屏幕底部为 wvkbd 键盘）。
未覆盖：wvkbd 的 `exclusive_zone` 数值没有从 `niri msg layers` 暴露，只做视觉确认（键盘覆盖屏幕底部）；横向/纵向高度参数 `280/340` 的最终微调留到 Phase 3。

## V2 · fcitx5 焦点桥插件（通过）

- 已确认 fcitx5 的 `Controller1` 没有逐输入框焦点信号；`InputContext1.FocusIn/FocusOut` 是客户端对自有上下文对象调用的方法，第三方无法旁听。
- 已实现最小 addon：`fcitx-bridge/`（C++20/CMake，`papapad_fcitx_bridge.cpp` + addon.conf）。它用 `instance_->watchEvent(InputContextFocusIn/Out)` 观察焦点事件，通过**本地 Unix datagram socket** `$XDG_RUNTIME_DIR/papapad-fcitx-focus.sock` 发 `'1'`/`'0'`（替代原计划的 `org.papapad.FcitxFocus1` D-Bus 名称，私有桥用 socket 更简单；不抢 `input-method-v2`）。
- PaPaPad 端：`backend/focus.rs` 绑定该 socket，记录 `fcitx 输入框焦点变化 focused=…` 并发 `AppEvent::TextInputFocusChanged`；`topbar.rs` 仅记录（Phase 3 VKBD 再消费）。
- 安装/加载（2026-12-17 真机）：库 `libpapapad_fcitx_bridge.so` 构建成功（29 KB）；复制到 `~/.local/lib/fcitx5/`，addon conf 复制到 `~/.local/share/fcitx5/addon/`；用 `FCITX_ADDON_DIRS=$HOME/.local/lib/fcitx5:/usr/lib/fcitx5 fcitx5 -d -r` 重启后日志出现 `Loaded addon papapad_fcitx_bridge`。
- 验证：启动 `examples/focus_test.rs`（GTK4 Entry 自动获焦的小窗口）→ PaPaPad 日志 `focused=false` 随后 `focused=true`；关闭该窗口回到 Ghostty 又记录 `false→true`（Ghostty 也有文本输入上下文）。证据：[v2-fcitx.log](acceptance/v2-fcitx.log)、[v2-focus-test.log](acceptance/v2-focus-test.log)。当前未单独用 Firefox 验证；插件本身只关心 fcitx 的 InputContext 事件，理论上与前端无关。
- 持久化：已新增 `scripts/fcitx5-launch.sh`（设置 `FCITX_ADDON_DIRS` 后 exec fcitx5），并将 Surface niri 的 `spawn-at-startup "fcitx5" "-d"` 改为调用该脚本（`niri validate` exit 0；通过脚本重启后确认 `Loaded addon papapad_fcitx_bridge`）。下次完整重启后复核自动加载。
- 失败回退（保留）：自动弹 VKBD 降级为实验功能，控制中心手动开关保留；不抢 `input-method-v2`。

## V3 · Overlay 叠放 / Backdrop（已实装，待鼠标确认）

- 已在 StartMenu 使用：`GtkOverlay` 的底 child 是铺满开始的 `.start-menu-backdrop`（半透明遮罩 + `GestureClick` → `close()`），上层 `add_overlay(panel)` 放搜索框与应用网格。点击面板中的控件不会落到 backdrop。
- 截图（`docs/acceptance/phase-2-start-menu.png`）确认面板在遮罩上层；打开时 `niri msg layers` 显示 Overlay/on-demand。点击空白关闭还需用户实际点一下确认。
- 回退：若点击穿透/误关闭，改回“独立全屏 backdrop surface + 面板 surface”的两窗方案（`examples/spike_layer.rs` 已备）。

## V4 · 运行时 KeyboardMode 切换（运行时切换通过）

- `examples/spike_kbmode` 在一个已映射的 Overlay layer surface 上按 1.5s/5s/8s 定时切换到 OnDemand / Exclusive / None；`niri msg --json layers` 三次读取分别得到 `None / OnDemand / Exclusive / None`，日志 `SPIKE_V4_SWITCH` 对应。说明无需重建 surface 即可改变键盘交互模式。
- 尚未用真实键盘单独验证：Exclusive 下 Esc 是否被层消费、关闭后原应用焦点是否恢复；但开始菜单的 OnDemand 搜索框已由用户确认可以输入并过滤。

## V5 · kdl 候选校验、热重载与回滚

### 离线（`niri validate`）

- 临时目录里主配置含 `include "papapad-mode.kdl"`，合法候选（Desktop：`prefer-no-csd false` + `proportion 0.5`；Tablet：`prefer-no-csd` + `proportion 1.0`）→ `niri validate -c` exit 0。
- 包装配置把 include 指向 `.papapad-mode.kdl.tmp`：合法候选 exit 0，非法候选（未闭合块）exit 1。
- 用真实 `~/.config/niri/config.kdl` 的拷贝在末尾追加 include：Desktop/Tablet 两种候选均 exit 0。
- **重复声明 `prefer-no-csd` 不会让 validate 失败**：主配置已有全局 `prefer-no-csd` 时，Desktop 必须显式写 `prefer-no-csd false` 才能恢复标题栏。

### 运行时（真实 niri 26.04）

- 把 Tablet 候选写入 `~/.config/niri/papapad-mode.kdl`（文件被 niri 监视）→ `niri msg --json event-stream` 收到 `"ConfigLoaded":{"failed":false}`。
- 发送 `niri msg action load-config-file` → 再收到一次 `{"failed":false}`。
- 临时写入语法错误的候选文件 → 收到 `{"failed":true}`，journal 输出 `unclosed curly braces`；恢复合法 Desktop 候选 → 重新收到 `{"failed":false}`。
- 这一步还发现并修正了 PaPaPad 的 `load_config_file_and_wait` 一个布尔返回颠倒 bug；修复后 FormFactorEngine 在真机上成功提交 Desktop/Tablet，日志为 `FormFactorEngine 提交有效形态 ...`，不再报 `ConfigLoaded.failed = true`。
- 真实 `~/.config/niri/config.kdl` 已迁移：末尾 `include "papapad-mode.kdl"`；原有全局 `prefer-no-csd` 与 `default-column-width` 由动态文件接管（备份 `config.kdl.bak-papapad-phase1`）。

## V6 · logind 背光

- 当前 `intel_backlight`：`max_brightness=96000`、`actual_brightness=96000`。
- 从 SSH session 调用 `/org/freedesktop/login1/session/auto` 的 `SetBrightness` → 失败：`Your session has no seat, refusing.`。
- 显式使用 seat0 活跃会话对象 `/org/freedesktop/login1/session/_33`：`SetBrightness("backlight","intel_backlight",48000)` → `brightness=48000`、`actual_brightness=48001`；恢复 96000 → 96000。
- `brightnessctl -d intel_backlight set 60%` 以 tomdan 运行 → `Failed to set brightness: Operation not permitted`；它不能当无条件兜底。
- **实现选择**：BrightnessAdapter 写亮度时先尝试 `/session/auto`，失败则枚举 `loginctl list-sessions` 中 seat0、active、wayland 的会话并构造其 logind 对象路径；再失败才回退 brightnessctl。由 niri `spawn` 拉起的 PaPaPad 属于 seat 会话，`/session/auto` 可用；从 SSH 直接启动的调试进程不属于 seat 会话（传感器 `ClaimAccelerometer` 也会被拒绝），因此真机测试必须用 niri spawn/自启方式。

### 旋转补充（同日实测）

- `ClaimAccelerometer` 必须绑定在**持续存活**的 D-Bus 连接上。用 `busctl call` 获取 Claim 时，busctl 进程退出后 iio-sensor-proxy 会立即按 client vanished 停止轮询，导致 `AccelerometerOrientation` 永远停在 `normal`；原始加速度计读数仍在变化。
- 修复为 zbus 持久连接持有 Claim 后，真机旋转日志依次更新 `Rotate90 → Rotate180 → Rotate270 → Normal`，`niri msg outputs` 的 transform 同步变化。证据见 `docs/acceptance/phase-1.md` §7。

## 提醒 / 未解决的阻塞

- `tomdan` 当前不在 `input` 组（`uid=1000(tomdan) gid=1000(tomdan) 组=...983(video),998(wheel)`），`/dev/input/event19` 打不开，`SW_TABLET_MODE` 读不到；需要 `sudo usermod -aG input tomdan` 并重新进入 niri 会话。当前 udev 键盘枚举路径仍可用于「Type Cover 拔插」。
- 以上 V1/V5/V6 的通过不改变 V2/V3/V4 仍待验证的事实；Phase 2 前做 V3/V4，Phase 3 前做 V2。

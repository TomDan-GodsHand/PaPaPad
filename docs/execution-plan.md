# PaPaPad 执行进度计划书（Execution Plan）

> 基线：设计文档修订 `6a01a59`（已推送）。当前仓库**还没有业务代码**，本计划从 Spike Gate 开始，严格按 [design.md](design.md) 的 Phase 0 → Phase 4 推进。
> 编制日期：2026-12-17 ｜ `D1` = 实际开工日

## 一、目标与完成定义

**目标**：在 Surface Pro 7+（Arch Linux + `linux-surface` + `niri 26.04`）交付可持续日常使用的单进程 Rust / GTK4 桌面外壳，最终可撤掉 `waybar`、`fuzzel`、`mako`。

**整体完成条件**

1. Phase 0–4 的验收标准全部有真机证据（截图/日志/录屏 + 复现步骤）。
2. Surface 上 `cargo check` / `cargo test` 通过；`cargo build` 产物能在 niri 会话中正常启动。
3. 双态切换、Dock、控制中心、通知、手势、虚拟键盘关键链路闭环；无 `unwrap()` 崩溃。
4. 连续运行 24h 无崩溃；空闲 CPU 接近 0；RSS 目标 < 35MB（超标需记录原因和优化项）。
5. 代码、验收记录、设计文档三者一致，改动全部推送。

## 二、执行原则

- **先 Spike 后实现**：system-foundation §八 的 V1–V6 未通过前，不把对应能力写成已验收；失败按文档中的回退方案降级并更新设计。
- **每阶段闭环**：实现 → `cargo fmt --check` / `cargo check` / `cargo test` → Surface 真机验收 → 用户确认 → `git review` → commit + push。
- **小步提交**：每个阶段按子里程碑拆 commit；不把未经核实的代码、无关改动、凭据提交进去。
- **线程纪律**：GTK 操作只在 GLib 主线程；I/O 只走 tokio 后台；跨线程只用 `async_channel<AppEvent>` 与 `mpsc<AppCommand>`（有界，带回执与背压规则）。
- **可降级**：任何适配器失败只降级本模块并上报 `SubsystemDegraded`；不得拖垮整个 Shell。
- **计划滚动更新**：每完成一个里程碑，更新本文件的状态看板、实际耗时和下一阶段排期。

## 三、总览

| 里程碑 | 内容 | 前置依赖 | 预计 | 交付物 / 退出标准 |
|---|---|---|---|---|
| **M0** 设计基线 | 文档修订与推送 | — | ✅ 完成 | `6a01a59`；评审发现的事实错误与矛盾已修 |
| **M1** Spike Gate | V1–V6 真机验证 | M0 | 2–3 个有效工作日 | `docs/spike-report.md`：每条 pass/fail + 命令 + 截图 + 最终选型/回退方案 |
| **M2** Phase 0 | Cargo 骨架、事件总线、配置、CSS 热重载 | M1 | 1–2 天 | 单进程启动；`cargo check/test`；改 CSS 即时生效 |
| **M3** Phase 1 | FormFactorEngine + TopBar/灵动岛 + 系统状态/旋转 | M2；V5、V6 | 4–6 天 | 撤 `waybar`；拔插键盘自动双态；音量键 OSD |
| **M4** Phase 2 | NiriAdapter、SmartDock、StartMenu、Overlay 基础 | M3；V3、V4 | 4–6 天 | 四边 Dock 可用；列序/暂存最小化；撤 `fuzzel` |
| **M5** Phase 3 | 手势、ControlCenter、模态框、VKBD、Session | M4；V1、V2、V4 | 5–7 天 | 五指 Overview；边缘呼出 Dock；点输入框弹键盘且 fcitx5 可中文 |
| **M6** Phase 4 | 通知守护/通知中心、主题与体验打磨 | M5 | 3–4 天 | 撤 `mako`；通知—灵动岛—通知中心闭环 |
| **M7** 收尾 | 稳定性、降级矩阵、性能、发布 | M6 | 2–3 天 | 24h 拷机；验收记录齐；`v0.1.0` tag |
| **合计** |  |  | **21–31 个有效工作日（4–6 周）** | 不含外部等待与系统重装；区间已包含缓冲 |

> 节奏示意：第 1 周 M1+M2；第 2–3 周 M3；第 3–4 周 M4；第 5–6 周 M5；第 6–7 周 M6；第 7 周 M7。以实际开工日顺延。
> 角色：AI 负责实现、脚本验证、提交；**用户负责 Surface 真机上的视觉/触控确认与权限操作**（加入 `input` 组等）。AI 的远程检查不能替代真机确认。

## 四、逐里程碑工作分解与验收

### M1 · Spike Gate（D1–D3，2–3 天）

按 [system-foundation.md §八](system-foundation.md) 逐项做最小验证，先 V2/V3 这两个最可能推翻方案的项：

- [x] **V2 fcitx5 焦点桥**：最小 fcitx5 addon 观察 `InputContextFocusIn/Out` → 本地 Unix datagram socket `$XDG_RUNTIME_DIR/papapad-fcitx-focus.sock` 发 `'1'/'0'`（替代原 D-Bus 方案）→ `backend/focus.rs` 监听并记录；GTK4 Entry 与 Ghostty 均已观察到焦点 true/false 事件；确认不抢 `input-method-v2`。失败 → 自动弹 VKBD 降级为实验功能，保留控制中心手动开关。
- [ ] **V3 Overlay 叠放**：同层 `Layer::Overlay` 的 `BackdropCatcher` 与面板叠放 + 点外部关闭。失败 → 采用经 niri 验证的替代方案，并回写 component-architecture。
- [ ] **V4 KeyboardMode**：已映射 surface 的 `None ↔ OnDemand/Exclusive` 运行时切换、Esc、焦点恢复。失败 → 重建 surface 方案。
- [ ] **V1 wvkbd**：`wvkbd-mobintl --hidden`；`SIGUSR2` 显示、`SIGUSR1` 隐藏；检查 layer / exclusive_zone / 旋转.
- [ ] **V5 kdl 候选校验/热重载/回滚**：包装配置 `niri validate -c`、`LoadConfigFile { path: None }`、`ConfigLoaded { failed: false }`、非法候选回滚。
- [ ] **V6 logind 背光**：`Session.SetBrightness` 对 `intel_backlight` 的权限与效果；失败 → `brightnessctl` 兜底。

**退出标准**：`docs/spike-report.md` 记录每条的命令、环境（niri / fcitx5 / wvkbd / kernel 版本）、原始输出或截图、结论（通过 / 回退）；并提交推送。任何失败项的回退方案写回设计文档。

### M2 · Phase 0（D4–D5，1–2 天）

- [ ] 初始化 Cargo 工程（edition 2024；已在 Surface 验证 rustc/cargo 1.100.1、GTK 4.24.2、gtk4-layer-shell 1.3.0、niri 26.04）。
  - 依赖：`gtk4 0.11.5`（v4_14）、`gtk4-layer-shell 0.9.0`、`tokio 1.54`、`niri-ipc 26.4`、`zbus 6.6`、`async-channel 2.5`、`serde`、`toml`、`notify 9`、`anyhow`、`tracing`。
- [ ] 按 component-architecture 建目录骨架：`src/main.rs`、`protocol.rs`、`core/`、`backend/`、`ui/`；建立 `style/main.css` 与 `config/config.example.toml`。
- [ ] 事件与命令通道：有界 `async_channel<AppEvent>`（256）与 `mpsc<AppCommand>`（128）；`CommandFailed` 等回执约定先落地为类型与 reducer 骨架。
- [ ] tokio 独立线程；GTK 主线程用 `glib::spawn_future_local` 消费事件；`BackendReady` + `RequestStatus` 往返验证。
- [ ] `Config` 全部字段 + 默认值 + `Config::parse/load_from` 单测；配置路径与 `PAPAPAD_STYLE` 覆盖。
- [ ] `CssProvider` 加载 + `notify` 监听 `style/main.css`；解析错误保留上一版（`parsing-error` 信号）；主题/模式类挂载；双主题 token 用 `@define-color` + 选择器。
- [ ] 最小预览 surface：单进程启动、layer-shell 可用。

**验收**：Surface `cargo check`、`cargo test` 通过；niri 会话里单进程启动无报错；修改 `style/main.css` 颜色不重启即时刷新；日志与截图存 `docs/acceptance/phase-0.md`。

### M3 · Phase 1（D6–D11，4–6 天）

1. **FormFactorEngine**（先做，风险最高）
   - udev/evdev 采集 `SW_TABLET_MODE`、Type Cover、外接 USB/蓝牙键盘（过滤虚拟设备与按键节点）；300ms 防抖；`ModePolicy` 与有效 `FormFactor` 唯一 owner；`watch<FormFactor>`。
   - kdl：候选 `.tmp` → 同目录包装配置 `niri validate -c` → rename → `LoadConfigFile { path: None }` → 等 `ConfigLoaded`（≤500ms）；失败回滚 + `SubsystemDegraded`。
   - UI 只镜像 `AppEvent::FormFactorChanged`；`SetModePolicy`、`SetRotationLock` 命令接好。
2. **系统适配器**（独立 supervisor，可降级、可重连）
   - `battery.rs`（UPower + PPD）、`network.rs`（NM）、`bluetooth.rs`（BlueZ）、`audio.rs`（wpctl + MPRIS）、`brightness.rs`（sysfs + logind）。
   - 统一 `SubsystemDegraded/Recovered`、`CommandFailed` 与重连退避。
3. **TopBarSurface**
   - 30/34px 双态高度 + `exclusive_zone`；左侧时钟/未读点，中央灵动岛，右侧形态/Wi-Fi/蓝牙/电量；竖屏响应式（1042/912px）。
   - 滚动音量/亮度（桌面）；点击时钟/右侧将接到后续 panel（Phase 3/4 占位入口）。
4. **DynamicIsland + IslandCard + OSD**
   - 6 级优先级状态机（P1 低电 ≤12% → P6 Idle）；OSD 音量/亮度/形态/旋转锁 1.5s 自动收缩；MPRIS 常驻胶囊 + 展开卡片；连续按键重置计时。
5. **OrientationEngine**
   - iio-sensor-proxy claim/release；Tablet 且未锁旋转 → 400ms 防抖 → `niri msg` 输出旋转；Desktop 恢复 normal；旋转锁归后台所有。

**验收**：`cargo check/test`；真机拔/插键盘自动切双态、niri 新窗口标题栏与列宽按模式生效；旋转自动/锁定/恢复；侧边音量键/亮度调节出现灵动岛 OSD；退出 `waybar` 后桌面仍可用。证据存 `docs/acceptance/phase-1.md`。

### M4 · Phase 2（D12–D17，4–6 天）

1. **NiriAdapter**：双 socket（EventStream + Action）；镜像 workspaces/windows/layout/focus/overview；按 `(col_idx, tile_idx)` 列序；`FocusWindow`、`FocusWorkspace`、列宽 50↔100、居中、`papapad-minimized` 暂存/恢复、移新工作区、关闭、Overview、截图；命令结果/失败回执。
2. **状态内核**：`AppStore` reducer + `DirtyFlags` + `SurfaceView`；`OverlayCoordinator` + `BackdropCatcher`（按 M1 结论）；`Theme` 热重载；`metrics.rs` 布局常量。
3. **SmartDockSurface**：四边停靠（横/纵自适应）、桌面常驻 `exclusive_zone` / 平板隐藏 `exclusive_zone=0`、图钉临时常驻；开始按钮、工作区指示、Overview、固定应用；运行窗口按 niri 列序且同列 `×N`；状态清单（focused/running/minimized/launching/…）与溢出滚动；点击行为按链路 3。
4. **WindowActionPopover**：满宽/半宽、居中、暂存最小化、移新工作区、关闭；长按 450ms / 右键。
5. **StartMenuSurface + AppRegistry**：后台 tokio 扫描 `.desktop`（中文名/图标/拼音/模糊搜索）→ `AppsUpdated`；`LaunchDesktopApp { desktop_id }` 用 GIO `DesktopAppInfo` 解析与启动；Desktop 搜索浮窗 / Tablet 5×4 自适应抽屉；键盘导航与空态、失败态。

**验收**：真机四边 Dock 配置均可生效；窗口按钮按 niri 逻辑聚焦/切列宽/暂存/恢复；列序与屏幕一致；平板模式 Dock 隐藏、可从停靠边呼出（Phase 3 手势前用测试入口验证）；StartMenu 双态可用；退出 `fuzzel`。证据存 `docs/acceptance/phase-2.md`。

### M5 · Phase 3（D18–D24，5–7 天）

1. **TouchGestureEngine**：只读 evdev 不 grab；MT Protocol B 状态机；按输出旋转变换坐标；五指捏合 → `ToggleOverview`；停靠边内滑 → 显示 Dock + `EdgeSwipeProgress`；顶栏左右角下滑 → CC/Notify；无 `input` 权限优雅降级（`SubsystemDegraded`）。
2. **ControlCenterSurface**：亮度/音量滑块（UI 30ms 节流 + 后端合并）；8 磁贴（Wi-Fi、蓝牙、PPD、旋转锁、形态、主题、DND、VKBD）；Wi-Fi/蓝牙二级抽屉；系统状态卡片；截图按钮。
3. **模态与 Session**：`WifiAuthModal`、`SessionConfirmModal`、`SessionController`（logind Lock/Suspend/Reboot/PowerOff、PrepareForSleep、Inhibit）。
4. **VkbdBridge**：按 M1 V2 结论集成 `papapad-fcitx-bridge` + `org.papapad.FcitxFocus1`；Tablet + `auto_popup_in_tablet` 才允许；`wvkbd-mobintl --hidden` 受监管子进程；`SIGUSR2` 显 / `SIGUSR1` 隐；旋转/主题变化后重启；手动开关兜底。
5. **EdgeSwipeIndicator** 与各面板自动收起、焦点归还。

**验收**：平板模式拔键盘后五指捏合进 Overview；停靠边内滑呼出 Dock；点 Firefox 地址栏弹 `wvkbd`，能通过 `fcitx5` 输入中文；控制中心各磁贴真实可用；无 `input` 权限时仅手势降级；证据存 `docs/acceptance/phase-3.md`。

### M6 · Phase 4（D25–D29，3–4 天）

1. **NotificationDaemon**：`org.freedesktop.Notifications` 服务端（zbus）：`Notify`、`CloseNotification`、`GetCapabilities`、`GetServerInformation`、`ActionInvoked`、`NotificationClosed`；ID 生命周期、替换、超时；历史 ≤100。
2. **NotifyCenterSurface**：月历、通知历史、单条关闭、清空、DND、未读归零；灵动岛横幅 → 展开 → 动作；`desktop-entry` 聚焦对应 niri 窗口。
3. **打磨**：暗/亮 token 微调，动画曲线，空/错/等待态补全；可选 `[wallpaper]` 调 `awww`；无键盘开机（`greetd` 或自动登录 + `gtklock`）验证。
4. **DND / 优先级 / 通知动作回执** 与 `CommandFailed` 路径全量走查。

**验收**：撤掉 `mako` 后桌面通知可用；`notify-send`/浏览器下载完成/低电量等都能在灵动岛与通知中心闭环；双态完整日常使用；证据存 `docs/acceptance/phase-4.md`。

### M7 · 收尾与稳定（D30–D32，2–3 天）

- [ ] 24h 拷机；空闲 CPU / RSS / 启动耗时记录（目标：空闲 CPU ≈0%、RSS <35MB）。
- [ ] 故障注入：停 BlueZ / 停 iio-sensor-proxy / 无 `input` 权限 / niri 重启 / CSS 语法错误 / wvkbd 崩溃 / D-Bus 超时；逐项确认降级与恢复。
- [ ] 配置热重载、状态持久化（state.json 原子写）、窗口暂存恢复边界。
- [ ] 文档同步：本计划状态、验收文档、README；打 tag `v0.1.0`。

## 五、风险清单与预案

| 风险 | 触发信号 | 影响的阶段 | 预案 |
|---|---|---|---|
| V2 fcitx5 焦点插件不可行 | 插件无法稳定收到焦点 / 导致输入法异常 | M5 自动 VKBD | 自动弹出降实验功能，保留控制中心手动开关；不抢 `input-method-v2`；更新 Phase 3 验收口径 |
| V3 Overlay 叠放不成立 | backdrop 挡不住外部点击或盖住面板 | M4 所有浮层 | 采用 niri 验证过的替代结构（独立层或面板输入区）；预留 0.5–1 天 |
| V4 KeyboardMode 运行时不生效 | 切模式后无法输入 / Esc 失效 | M4/M5 文本面板 | 映射前设模式，关闭时重建 surface |
| niri 26.04 IPC 行为偏差 | 某个 action/字段与 niri-ipc 26.4 不同 | M3–M5 | 锁定 niri-ipc 26.4；先写最小 IPC 冒烟，集成前用 `niri msg` 验证 |
| `input` 组未生效 | 手势打开 evdev 报 EACCES | M3 手势/M5 | 用户把 tomdan 加入 `input` 并重新登录；未生效时仅手势降级，双态走 udev 回退 |
| D-Bus 服务缺失/权限弹窗 | NM/BlueZ/PPD 报错、polkit 拒绝 | M3/M5 | 每个适配器独立 supervisor；界面显式 degraded；失败写 `CommandFailed` |
| 估算偏差 | 某阶段超出上限 | 全局 | 每个里程碑结束更新本计划；先保验收与降级，不赶工跳过验证 |

## 六、状态看板

| 阶段 | 状态 | 开始 | 完成 | 证据 |
|---|---|---|---|---|
| M0 设计基线 | ✅ 已完成 | — | 2026-12-17 | commit `6a01a59`、`3e28956`，已推送 |
| M1 Spike Gate | ✅ 通过 | 2026-12-17 | 2026-12-17 | V1/V5/V6 通过；V2 fcitx 焦点桥、V3 Backdrop（待鼠标确认项）、V4 运行时 KeyboardMode 均有实测证据，见 `docs/spike-report.md` |
| M2 Phase 0 | ✅ 已完成（提前于 M1 其余项） | 2026-12-17 | 2026-12-17 | `docs/acceptance/phase-0.md` + 4 张截图 + 运行日志 |
| M3 Phase 1 | ✅ 核心验收通过 | 2026-12-17 | 2026-12-17 | `docs/acceptance/phase-1.md`：顶栏/OSD/双态/反折/旋转/input 组已验证；旋转动画与细节样式后置 |
| M4 Phase 2 | ✅ 核心验收通过 | 2026-12-17 | 2026-12-17 | `docs/acceptance/phase-2.md`：透明居中图标 Dock（样式基线）、多窗口折叠、全屏开始菜单、四边停靠、Backdrop、最小化/恢复全部实测 |
| M5 Phase 3 | 🟡 进行中 | 2026-12-17 | — | `docs/acceptance/phase-3.md`：VkbdBridge 自动显隐真机验证；双页面板/控制中心初版运行（音量/亮度/静音/旋转锁/模式）；触屏手势与磁贴待补 |
| M6 Phase 4 | 🟡 进行中 | 2026-12-17 | — | `docs/acceptance/phase-4.md`：原生通知服务已接管 mako，通知历史+灵动岛横幅验证；信号/动画/视觉打磨待做 |
| M7 收尾 | ⬜ 未开始 | — | — | 待填 |

## 七、下一步（立即）

1. 在 Surface 上进入 niri 会话，按 V2 → V3 → V4 → V1 → V5 → V6 顺序做 Spike；记录原始证据。
2. 产出 `docs/spike-report.md` 并提交推送。
3. 按通过的结论开始 M2（Phase 0）实现。

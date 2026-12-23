# AGENTS.md

## 项目概览

**PaPaPad（帕帕平板）** 是专为 Surface Pro 7+（Arch Linux + `linux-surface` + `niri`）打造的**双态自适应原生桌面外壳（Desktop Shell & System UI）**。

核心设计真相源体系：
- [产品总体设计与分阶段路线](docs/design.md)
- [系统底层与运行时底座设计](docs/system-foundation.md)
- [全量组件清单、组件架构与交互协议](docs/component-architecture.md)
- [组件界面规范与 GTK4 视觉设计稿](docs/ui-spec.md)（含 [SVG 矢量设计稿与可交互 HTML 原型](docs/mockups/interactive-prototype.html)）
- [Surface Pro 7+ 硬件安装实测](docs/install.md)

技术栈：**Rust (edition 2024)** + **`gtk4-rs`** + **`gtk4-layer-shell`** + **`tokio`** + **`niri-ipc`** + **`zbus`** + 独立 CSS 热重载。

---

## 核心产品基调（开发任何模块前必须遵守）

1. **全局双态变量（`FormFactor::Desktop | FormFactor::Tablet`）**：
   - 全系统共享唯一的双态状态（支持 `Auto` 自动感知键盘插拔 / `SW_TABLET_MODE` / 蓝牙键盘，以及手动锁定）。
   - 每个 Layer Shell surface 的根容器动态挂载 `.mode-desktop` / `.mode-tablet`（同时挂 `.theme-light` / `.theme-dark`）。
   - **标题栏双态联动**：桌面模式显示应用原生标题栏（去掉 `prefer-no-csd`，默认 `0.5` 列宽）；平板模式隐藏标题栏（开启 `prefer-no-csd`，默认 `1.0` 列宽），通过生成 `~/.config/niri/papapad-mode.kdl` 并调用 `niri-ipc` 热重载实现。有效 `FormFactor` 与 `ModePolicy` 归后台 `FormFactorEngine` 独占，UI 只镜像 `AppEvent::FormFactorChanged`；候选 kdl 必须先用指向 `.tmp` 的包装配置校验，热重载成功后才提交与广播。
2. **Fluent 2（Windows 11 / WinUI 3）视觉语言**：
   - **完全放弃液态玻璃（Liquid Glass）**，统一采用 Microsoft **Fluent 2**（https://fluent2.microsoft.design/，视觉参考 [docs/fluent2-design-spec.webp](docs/fluent2-design-spec.webp)）。
   - **三类材质分工**：**Mica / Mica Alt**（不透明窗口底板，微吸壁纸色、低渲染开销，用于应用主窗口）；**Acrylic**（半透明磨砂，仅用于瞬态浮层如日历弹窗/菜单/控制中心/通知中心）；**Smoke**（半透明暗色遮罩，用于模态弹窗背景）。
   - **色彩与层级**：Light（`Base #F3F3F3` · `Card #FFFFFF` · `Text #1C1C1C` · `Accent #0078D4`）；Dark（`Base #202020` · `Card #2C2C2C` · `Text #FFFFFF` · `Accent #60CDFF`）；语义色 `Success #0F7B0F` / `Warning #9D5D00` / `Critical #C42B1C`。
   - **栅格与圆角**：`4px / 8px` 栅格；基础控件（按钮/输入框/下拉框）`4px` 圆角，内容卡片与浮层 `8px` 圆角（大对话框 `12px`），`1px` 细腻边框。
   - 所有颜色、圆角、字体与可由 CSS 表达的尺寸间距（padding/margin、min-width/min-height 等）必须定义在独立 CSS 文件（`style/main.css`）中并支持热重载，禁止在 Rust 代码里硬编码颜色值；GtkBox/GtkGrid spacing、GtkStack、GtkScrolledWindow 等 CSS 无法控制的布局属性集中为 `src/ui/metrics.rs` 的命名常量（按 `FormFactor` 取值），不得散落硬编码。GTK4 CSS 不支持 `--var()` / `var()`，亮暗 token 用 `@define-color` 与 `.theme-light` / `.theme-dark` 选择器（详见 `docs/ui-spec.md`）。
3. **外壳布局架构**：
   - **顶部极细常驻状态栏 + 中央灵动岛（Dynamic Island）**：承载时间、系统状态、OSD（音量/亮度/双态切换）、MPRIS 媒体卡片与通知横幅。
   - **独立可自定义停靠位置（上/下/左/右）的 Dock**：桌面模式常驻（设置 `exclusive_zone`）；平板模式缩出屏幕外（`exclusive_zone = 0`），通过停靠边缘向内滑动手势呼出。
   - **懂 `niri` 的窗口模型**：Dock 窗口区严格按 `niri` 当前工作区从左到右的列顺序排列；由于 `niri` 无原生最小化，通过专用暂存工作区（`papapad-minimized`）模拟最小化与恢复。
4. **平板核心交互**：
   - **五指向内捏合**触发 `niri` `ToggleOverview`。
   - **iPad 级虚拟键盘**：平板模式下输入框获焦自动弹出、失焦自动收起；桌面模式绝不自动弹出。

---

## 关键架构约束与 Wayland / `niri` 避坑（严禁违反）

1. **GTK4 主线程与 `tokio` 严格隔离**：
   - 所有 GTK4 / `gtk4-layer-shell` 控件操作**必须在 GLib 主线程执行**。
   - 所有阻塞/异步 I/O（`niri-ipc`、`zbus`、`evdev`/`udev`、子进程调用）运行在独立 `tokio` 运行时线程中。
   - 线程间仅通过单向通道通信：`async_channel::Sender<AppEvent>`（后台 → UI）与 `tokio::sync::mpsc::Sender<AppCommand>`（UI → 后台）。禁止在 GTK4 回调中执行阻塞调用。
2. **禁止与 `fcitx5` 抢占 `input-method-v2`**：
   - Wayland 单 seat 仅允许一个 `input-method-v2` 客户端，`fcitx5` 已占用该协议用于中文输入。
   - 自动弹出虚拟键盘的焦点来源由随仓库发布的小型 fcitx5 插件 `papapad-fcitx-bridge` 提供（观察 `InputContextFocusIn/Out` 后经 `org.papapad.FcitxFocus1` 转发给 `VkbdBridge`）；`Controller1` 没有逐输入框焦点信号，`InputContext1.FocusIn/FocusOut` 不能从旁监听。该桥是 Phase 3 前置 Spike（见 `docs/system-foundation.md` §八）；不通过时保留控制中心手动开关。严禁再引入另一个抢占 `input-method-v2` 的守护进程。
3. **复用成熟系统守护进程，不重复造轮子**：
   - 网络（`NetworkManager`）、蓝牙（`BlueZ`）、音频（`PipeWire`/`WirePlumber`）、电量（`UPower`）、电源模式（`power-profiles-daemon`）、重力感应（`iio-sensor-proxy`）、背光（`intel_backlight`）一律通过 D-Bus (`zbus`) 或轻量 CLI 封装。
   - 壁纸守护进程在当前 Arch 源中已更名为 **`awww` / `awww-daemon`**（非旧名 `swww`）。
4. **触摸屏手势权限与容错**：
   - 若读取 `/dev/input/event*` 需用户加入 `input` 组；设备缺失或权限不足时必须优雅降级（记录警告日志，不得 panic 导致整个 Shell 崩溃）。
5. **优雅降级与单进程稳定性**：
   - 任何一个后端（如蓝牙关闭、`iio-sensor-proxy` 未启动、`niri` 重连）出错时，必须自动重连或降级显示，严禁 `unwrap()` 导致桌面外壳闪退。

---

## 开发节奏与验收原则

严格按 [docs/design.md](docs/design.md) 中的 **Phase 0 → Phase 4** 顺序推进：
- 每个 Phase 完成后必须满足对应验收标准，且保证 `cargo check` / `cargo test` 通过。
- 修改 `niri` 相关配置生成逻辑时，优先使用 `niri validate` 校验生成结果。
- 本仓库当前位于 Windows 同步开发目录，Linux 真机编译与图形验证在 Surface Pro 7+（Arch Linux + `niri 26.04`）上进行。

---

## 子代理（Subagent）与 Agent Teams 使用原则（必须主动考虑）

在开始任何**多步骤或多模块**工作之前，必须先做一次“这件事该不该派子代理”的显式判断；**默认主动考虑并行委派**，而不是默认自己单干。只有在明确不适用时才不派。

1. **优先派子代理的场景**（满足任一条即应考虑并行委派）：
   - 相互独立、可并行的工作块：例如同时改两个互不依赖的模块、同时做“代码调查”与“实机采样验证”、同时写单元测试与文档。
   - 需要大范围阅读/检索的调查：跨多文件的调用链梳理、日志归因、第三方库/内核行为查证——把中间过程留在子代理上下文里，不塞进主上下文。
   - 独立的复核/审查：让子代理以“专门找问题”的视角复查 diff、边界条件与回归风险。
   - 可自包含交付的子任务：给出输入、输出与完成判据即可闭环。
2. **不要派子代理的场景**：
   - 强耦合、需频繁往返的实时调试（尤其依赖真机状态、采样时序、同一文件反复试错）——主代理自己做更快更准。
   - 只改几行的单点小修；需要与用户多轮澄清才能确定范围的任务。
3. **委派时的硬性要求**：
   - 每个子代理的任务描述必须写清：**范围**（可写文件/目录前缀，避免写冲突）、**完成判据**、**必须遵守的架构约束**（见上文“关键架构约束与 Wayland / `niri` 避坑”）、**需要返回的证据**（日志片段、测试结果、文件与行号）。
   - 已使用 Timeline 任务树时，委派信息里带上 `Timeline: tree=<id>; tasks=<ids>`，并**先在共享任务板登记任务再派发**；写范围重叠的任务必须拆开或用依赖串行。
   - 并发上限 8；不要在容量已满时继续派发。
4. **回收与验收**：
   - 子代理返回后，主代理必须**亲自验证**：读改动 diff、跑 `cargo check` / `cargo test`、核对真机日志，确认无误后再标记任务完成；**不得直接采信子代理结论**。
   - 最终答复由主代理整合输出，子代理不代替主代理向用户汇报结论。
5. **自检（防惯性单干）**：任务结束时，如果全程没有派任何子代理，必须在答复里用一句话说明“这次为什么不适合并行委派”。

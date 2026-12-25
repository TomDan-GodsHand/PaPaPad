# PaPaPad 产品设计与技术架构规格书

> 本文档是 **PaPaPad（帕帕平板）** 的核心产品设计真相源，面向 Surface Pro 7+（Arch Linux + `niri` + Rust / GTK4 Layer Shell），用于指导后续分阶段开发与模块演进。
>
> **深度技术与界面设计分册**：
> - **系统底层**：[系统底层与运行时底座设计（硬件/evdev/Wayland/niri-ipc/D-Bus/会话编排）](system-foundation.md)
> - **组件与交互**：[全量 27 组件清单、微内核架构与事件协议（`AppEvent` / `AppCommand` / 时序状态机）](component-architecture.md)
> - **界面与设计稿**：[组件界面与 GTK4 视觉交互规范](ui-spec.md) · [可交互双态 HTML 桌面原型](mockups/interactive-prototype.html)
> - **执行计划**：[执行进度计划书（Spike Gate、Phase 0–4 排期与验收）](execution-plan.md)

---

## 一、产品定位与核心基调

`PaPaPad` 是专为 **Surface Pro 7+ 二合一平板**打造的原生桌面外壳与系统交互层（Desktop Shell & System UI）。

### 核心设计原则
1. **全局双态自适应（Global Form-Factor）**：整个系统维护统一的全局形态变量 `FormFactor`（`Desktop` / `Tablet`），像现代二合一系统一样根据键盘连接/平板姿态自动识别并实时广播，所有 UI 组件、窗口规则、手势与虚拟键盘行为统一响应。
2. **顺应 `niri` 基因，而非硬搬 Windows**：借鉴 Windows 任务栏/开始菜单的直观心智与 iPadOS/Android 的平板交互，但底层深度贴合 `niri` 的 **纵向动态工作区 + 横向无限滚动列 + 原生 Overview** 空间模型。
3. **Fluent 2（Windows 11 / WinUI 3）视觉语言**：**完全放弃液态玻璃（Liquid Glass）**，统一采用 Microsoft Fluent 2（https://fluent2.microsoft.design/，参考 [fluent2-design-spec.webp](fluent2-design-spec.webp)）的 Mica / Acrylic / Smoke 三类材质与分层规范，支持亮色 / 暗色双主题自动或手动切换，所有视觉样式通过独立 CSS 热重载。
4. **单进程、事件驱动、极低占用**：后台守护全部复用成熟 Linux 服务（`NetworkManager`、`PipeWire/WirePlumber`、`BlueZ`、`UPower`、`iio-sensor-proxy`、`power-profiles-daemon`、`fcitx5`），前台外壳与平板联动收敛进单个 Rust 进程。

---

## 二、视觉与设计系统（Fluent 2 / WinUI 3）

> 唯一视觉真相源：[Microsoft Fluent 2](https://fluent2.microsoft.design/) · [Windows 11 Fluent 2 视觉规范图](fluent2-design-spec.webp)。**已明确完全放弃液态玻璃（Liquid Glass）。**

### 1. 色彩与语义 Token（独立 CSS 文件，支持热重载）

| 语义 | 亮色模式（Light） | 暗色模式（Dark） | 用途 |
|---|---|---|---|
| **Mica / Base** | `#F3F3F3` | `#202020` | 窗口底板（Mica / Mica Alt Base Layer） |
| **Card / Surface** | `#FFFFFF` | `#2C2C2C` | 内容卡片、列表容器（Content Card） |
| **Acrylic Flyout** | `rgba(249, 249, 249, 0.85)` | `rgba(44, 44, 44, 0.82)` | 瞬态浮层（顶栏日历弹窗、控制中心、菜单） |
| **Smoke Scrim** | `rgba(0, 0, 0, 0.30)` | `rgba(0, 0, 0, 0.50)` | 模态弹窗背景遮罩 |
| **Stroke / Border** | `rgba(0, 0, 0, 0.06)` | `rgba(255, 255, 255, 0.07)` | `1px` 卡片与控件细腻边框 |
| **Text Primary** | `#1C1C1C` | `#FFFFFF` | 主标题、正文、时间 |
| **Text Secondary** | `#5D5D5D` | `#C5C5C5` | 副标题、辅助说明、占位符 |
| **Accent** | `#0078D4` | `#60CDFF` | 强调按钮、选中态指示条、开关开启、滑块进度 |
| **Semantic Success** | `#0F7B0F` | `#6CCB5F` | 充电中、已连接、成功状态 |
| **Semantic Warning** | `#9D5D00` | `#FCE100` | 低电量警告、注意提示 |
| **Semantic Critical** | `#C42B1C` | `#FF99A4` | 错误、关闭、关机确认 |

> 完整分层与控件规范见 [ui-spec.md §二](ui-spec.md)。GTK4 CSS **不支持** `--x` 自定义属性与 `var()`；这里的名字是语义名，落地时用 `@define-color papapad_<token>_light/_dark` 定义，并由 `.theme-light` / `.theme-dark` 选择器分别引用。

### 2. 三类材质、圆角栅格与动效规范
- **三类材质（严格区分）**：
  - **Mica / Mica Alt（Opaque · Base Layer）**：不透明窗口底板，轻微融合桌面色调、低渲染开销，用于独立应用（设置、日历等）主窗口。
  - **Acrylic（Translucent · Transient）**：半透明磨砂 + 轻微高光描边，仅用于瞬态浮层（弹出菜单、顶栏日历弹窗、控制中心、通知中心）。真实背景模糊由 GTK 4.24 的 CSS `backdrop-filter` 经 `ext-background-effect-v1` 请求 `niri` 合成器执行；不支持时自动回退为 `82%–88%` 微透底色。
  - **Smoke（Dimmed Black · Modal）**：半透明暗色遮罩，用于模态对话框背景层。
- **栅格与圆角**：`4px / 8px` 基准栅格；基础控件（按钮/输入框/下拉框）**`4px`** · 内容卡片/悬浮面板 **`8px`** · 大模态对话框 **`12px`** · 胶囊/状态指示条 **`999px`**。
- **字体**：优先 `Segoe UI Variable` / `Segoe UI`，Linux 环境回退至 `Noto Sans CJK SC`；等宽/图标 `CaskaydiaCove Nerd Font Propo` + `Noto Color Emoji`。
- **动效**：克制利落的 Fluent 缓动（`120ms–180ms cubic-bezier(0.1, 0.9, 0.2, 1)`）。
- **CSS 模式类**：每个 Layer Shell surface 的根容器都由统一入口挂载 `.mode-desktop` / `.mode-tablet` 与 `.theme-light` / `.theme-dark`（不是只有一个全局根窗口），CSS 按模式切换热区尺寸与间距。

---

## 三、核心机制：全局双态引擎（Form-Factor Engine）

### 1. 状态模型
```rust
pub enum ModePolicy {
    Auto,          // 自动识别（默认）
    ForceDesktop,  // 手动锁定桌面模式
    ForceTablet,   // 手动锁定平板模式
}

pub enum FormFactor {
    Desktop,
    Tablet,
}
```

> **所有权**：`ModePolicy` 与有效 `FormFactor` 由后台 `FormFactorEngine` 独占持有并广播（`AppEvent::FormFactorChanged`）；GTK 的 `AppStore` 只镜像用于渲染，不再自行决定 `Auto` 的结果。详见 [component-architecture.md](component-architecture.md) 链路 1。

### 2. 自动识别优先级（`ModePolicy::Auto`）
1. **硬件开关 / Type Cover 检测**：通过 `udev` / `evdev` 监听 `SW_TABLET_MODE` 开关事件，以及 Surface Type Cover 键盘设备的连接/断开。
2. **外接/蓝牙键盘检测**：通过 `udev` / `BlueZ` 检测外接 USB 或蓝牙键盘接入（接入视为 `Desktop`，断开且无 Type Cover 时切回 `Tablet`）。
3. **防抖处理**：状态变化做 `300ms` 防抖，避免翻折键盘盖瞬间频繁抖动。
4. **切换反馈**：形态发生实际变化时，通过顶部**灵动岛**弹出简短胶囊提示（如「已切换至平板模式」/「已切换至桌面模式」）。

### 3. 双态全局行为对照表

| 维度 | 桌面模式（`Desktop`） | 平板模式（`Tablet`） |
|---|---|---|
| **窗口标题栏（CSD）** | **显示**（移除 `prefer-no-csd`，鼠标点关闭/最大化/拖拽更顺手） | **隐藏**（启用 `prefer-no-csd`，把 3:2 屏幕全部让给内容） |
| **`niri` 默认列宽** | `proportion 0.5`（方便双窗对比/开发） | `proportion 1.0`（单应用满宽沉浸体验） |
| **顶部状态栏** | 常驻，紧凑高度（`28–30px`） | 常驻，极细高度（`32–34px`），支持下拉手势 |
| **可自定义位置 Dock** | **常驻显示**，预留 `exclusive_zone` 不遮挡窗口 | **缩回屏幕外**（`exclusive_zone = 0`），从停靠边缘向内滑呼出，呼出期间临时预留 `exclusive_zone` 让窗口自动退让，折叠后归 0 |
| **开始菜单（Launcher）** | 全屏 + 动态留出 Dock（顶栏此形态隐藏）；`Column`/`Fullscreen` 可切换；打开不自动聚焦 | 全屏 + 动态留出顶栏（Dock 此形态隐藏）；打开不自动聚焦避免软键盘遮挡 |
| **屏幕重力旋转** | 默认锁定横屏（避免敲代码误转） | 自动开启重力感应旋转（受控于旋转锁） |
| **虚拟键盘** | **永不自动弹出** | iPad 体验：点输入框自动弹出、失焦自动收起、支持手动收起 |
| **多指触控手势** | 保留基础手势，不干扰键鼠 | 全面开启（五指捏合进 Overview、边缘滑呼出 Dock 等） |

### 4. `niri` 标题栏与列宽双态联动实现
`~/.config/niri/config.kdl` 通过 **放在末尾** 的 `include "papapad-mode.kdl"` 引入动态模式文件（niri include 具有位置性，后面的设置覆盖前面的）。`PaPaPad` 切换 `FormFactor` 时覆写 `~/.config/niri/papapad-mode.kdl` 并通过 `niri-ipc` 触发配置热重载：
- **Desktop 模式生成内容**：写入 `prefer-no-csd false`（显式覆盖主配置里可能存在的全局 `prefer-no-csd`），设置 `layout { default-column-width { proportion 0.5; } }`。
- **Tablet 模式生成内容**：写入 `prefer-no-csd`，设置 `layout { default-column-width { proportion 1.0; } }`。

> 迁移当前 niri 配置时：主配置里原有的全局 `prefer-no-csd` 和 `layout { default-column-width ... }` 由动态文件接管（主配置中的旧值会在 include 之前被覆盖）；include 必须位于主配置的 `layout` 等设置之后。Spike V5 已确认：重复声明 `prefer-no-csd` 不会让 `niri validate` 报错，所以桌面模式必须显式写 `false` 才能恢复标题栏。

> [!NOTE]
> 部分桌面应用只在启动时协商一次 `xdg-decoration`（CSD），对已打开的窗口可能不会立即显隐标题栏；平板模式下仍可通过 Dock 窗口操作气泡、Overview 和手势完整控制任意窗口。

---

## 四、模块架构与功能规格

### 模块 1：顶部状态栏 + 灵动岛（Top Bar & Dynamic Island）
- **形态**：`Layer::Top`，锚定顶部，全天候常驻（平板模式下也保持极细，不遮挡主要内容）。
- **三段式布局**：
  - **左侧**：日期与时间（点击展开通知中心 + 迷你日历）。
  - **中央 — 灵动岛（Dynamic Island）**：
    - 默认空闲时保持隐形或极简小药丸（可配置为完全隐藏）。
    - **动态事件承载**：
      1. **OSD 反馈**：按 Surface 侧边音量键、调节亮度、插拔键盘切换桌面/平板模式、开关旋转锁时，平滑展开进度条/状态胶囊，1.5s 后自动收缩。
      2. **媒体播放（MPRIS）**：有音乐/视频播放时显示专辑小图标与音波状态；点击展开成紧凑播放控制卡片（上一首 / 播放暂停 / 下一首）。
      3. **通知聚合**：新通知到来时先从灵动岛滑出预览（替代传统死板弹窗），支持上滑/点击忽略或展开。
      4. **系统实时状态**：录屏中、低电量提醒、计时器等后续可扩展为灵动岛胶囊。
  - **右侧**：当前形态小图标（桌面/平板）、Wi-Fi、蓝牙、电量（百分比 + 充电状态）；点击或从右上角下滑展开「快捷控制中心」。

### 模块 2：快捷控制中心（Control Center）
- **触发**：点击状态栏右侧区域，或平板模式下从屏幕右上角向下滑动。
- **层级**：`Layer::Overlay`，点击空白处或再次点击自动收起。
- **核心控件（大热区圆角卡片网格）**：
  - **双滑块**：屏幕亮度滑块（`intel_backlight`）、主音量滑块（`WirePlumber` + 一键静音）。
  - **状态磁贴（点击开关，长按/点箭头展开子列表或打开兜底设置）**：
    - Wi-Fi（显示当前 SSID）
    - 蓝牙（显示已连设备数）
    - 电源模式（省电 / 均衡 / 性能，`power-profiles-daemon`）
    - 屏幕旋转锁（锁定当前方向 / 自动旋转）
    - 形态切换（自动 / 桌面 / 平板三态循环）
    - 主题切换（自动 / 亮色 / 暗色）
    - 勿扰模式（DND）
    - 虚拟键盘手动开关（兜底入口）
  - **底部会话条**：锁屏（`gtklock`）、休眠、重启、关机（带二次确认防误触）。

### 模块 3：懂 `niri` 的可自定义位置 Dock（Smart `niri` Dock）
- **停靠位置**：用户在 `config.toml` 或控制中心/右键菜单自定义停靠在 **底部（默认）/ 左侧 / 右侧 / 顶部（避开状态栏）**。
- **双态显隐**：
  - `Desktop`：常驻显示，设置 `exclusive_zone`。
  - `Tablet`：默认折叠缩出屏幕外（`exclusive_zone = 0`），通过停靠边缘向内滑以滑动动画呼出；呼出期间临时设置 `exclusive_zone = Dock 厚度` 让 niri 中的窗口自动退让，4 秒后以滑动动画折叠并恢复 0。
  - **底色规则**：顶栏与 Dock 一致——仅当前工作区存在「最大化贴边」窗口时使用实体底色，否则保持透明（桌面模式下顶栏本身隐藏）。
- **区域划分（自动适配横向/纵向布局）**：
  1. **开始按钮**：呼出「双态开始菜单」。
  2. **工作区与总览区**：
     - 紧凑工作区指示器（直连 `niri-ipc` 动态工作区；Dock 在左右两侧时天然竖排，与 `niri` 纵向工作区方向一致）。
     - **Overview 按钮**：一键进入 `niri` 全局总览。
  3. **固定常用应用 + `niri` 窗口条带（核心特色）**：
     - 正在运行的窗口**严格按当前工作区从左到右的 `niri` 列顺序排列**（同列上下堆叠窗口带叠层角标），保留空间感。
     - 支持配置「仅显示当前工作区窗口（默认）」或「显示全部工作区窗口（按工作区分组）」。
     - **点击交互**：
       - 点击**未聚焦窗口** → `niri` 平滑滚动并聚焦该窗口（跨工作区自动切换）。
       - 点击**已聚焦窗口** → 切换列宽（50% ↔ 100%），或长按/右键弹出快捷气泡：**「满宽 / 居中 / 最小化(暂存) / 移到新工作区 / 关闭」**。
- **「最小化」的 `niri` 模拟机制（Scratchpad Workspace）**：
  - 由于 `niri` 无原生最小化协议，`PaPaPad` 维护一个逻辑暂存集合（将窗口移至专用末尾工作区或命名工作区 `papapad-minimized`）。
  - 暂存窗口在 Dock 中保留图标并显示「已收起」视觉状态；再次点击即通过 `niri-ipc` 移回当前工作区并聚焦。

### 模块 4：双态开始菜单 / 应用启动器（Start Menu）
- **数据源**：扫描 XDG `.desktop` 文件（`/usr/share/applications`、`~/.local/share/applications`），读取图标、本地化中文名、分类与执行命令，支持按使用频率排序。
- **全屏 + 动态留白**：全屏 `Layer::Overlay` 表面按当前形态与 Dock 位置动态设置四边 margin；内容区使用 **Acrylic 亚克力**材质、把顶栏 / Dock 留出来（平板露顶栏、桌面露 Dock，互不遮挡，仍可点）。
- **两种应用形态**（`dock.start_menu_layout`）：`Column` 居中单列 A–Z / `Fullscreen` 全屏图标网格；打开**不**自动聚焦搜索框，关闭再打开**清空**搜索。
- **搜索体验**：打开不自动聚焦，但未聚焦时直接键入可打印字符会立即聚焦搜索框并输入；查询为空时不弹出下拉；**输入后**搜索框下方展开下拉，先列匹配的搜索历史（最多 3 条，点击填入）再列联想匹配应用（最多 6 条，点击直接启动）；历史落盘 `~/.local/share/papapad/search_history.txt`（最多 8 条）。
- **左下角常驻**：竖排三个 papapad 应用（设置 / 日历 / 应用中心），纯图标、无背景底色、悬停 tooltip、点击直达。

### 模块 5：触控手势引擎（Touch Gesture Engine）
- **实现方式**：在后台 `tokio` 线程中监听触摸屏设备（`evdev` / `libinput` 多点触控帧），不依赖外部重型脚本，直接通过通道触发 Shell 动作或 `niri-ipc`。
- **核心手势清单**：
  1. **五指向内捏合（5-finger pinch-in）** → 调用 `niri-ipc` 触发 `ToggleOverview`（总览）。
  2. **Dock 停靠边缘向内滑**（平板模式下从停靠边缘 8% 触发带内单指向内滑动 ≥3%）→ 以滑动动画呼出隐藏的 Dock；4 秒后自动以滑动动画折叠回去。
  3. **顶部右上角向下滑** → 展开快捷控制中心。
  4. **顶部左上角向下滑** → 展开通知中心。
  5. **（可选）四指左右/上下滑** → 辅助切换 `niri` 列与工作区（与 `niri` 原生手势互补，可配置开关避免冲突）。

### 模块 6：iPad 级虚拟键盘桥接（Auto-Popup VKBD Bridge）
- **Wayland 避坑约束（关键）**：
  - Wayland 同一时刻只允许一个 `input-method-v2` 客户端；为了保留 **`fcitx5` 原生中文输入**，虚拟键盘不得抢占 `input-method-v2`。
- **实现方案**：
  - 焦点来源不能靠监听 `org.fcitx.Fcitx.Controller1`（它没有逐输入框焦点信号）；`InputContext1.FocusIn/FocusOut` 是各客户端对自有上下文的调用。方案是由随 PaPaPad 发布的 `papapad-fcitx-bridge` 小型 fcitx5 插件观察 `InputContextFocusIn/Out`，经 `org.papapad.FcitxFocus1` 转给后台（Phase 3 前置 Spike，见 [system-foundation.md §八](system-foundation.md)）。验证不通过时，自动弹出降为实验功能，保留控制中心手动开关。
  - **策略规则**：
    - `FormFactor::Desktop`：**禁止自动弹出**（用户手动点控制中心按钮除外）。
    - `FormFactor::Tablet`：检测到输入框获焦 → 自动拉起 `wvkbd-mobintl`（根据当前屏幕横竖方向自动计算合适高度，如横屏 `280px`、竖屏 `340px`）；检测到失焦或点击键盘收起键 → 自动收起。
  - **演进预留**：通过抽象 `VirtualKeyboardBackend` trait，前期封装 `wvkbd-mobintl`，后期可无缝替换为自研 GTK4 Layer Shell 虚拟键盘。

### 模块 7：重力自动旋转引擎（Orientation Daemon）
- 后台 `zbus` 监听 `net.hadess.SensorProxy`（`iio-sensor-proxy`）的 `AccelerometerOrientation` 属性变化。
- 仅在 **`FormFactor::Tablet` 且未开启旋转锁** 时响应，经 `400ms` 防抖后通过 `niri-ipc` 旋转 `eDP-1` 输出（`normal` / `90` / `180` / `270`）。
- 切换回 `FormFactor::Desktop` 时，自动恢复 `normal` 横屏（可配置开关）。

### 模块 8：通知服务与通知中心（Notifications，替换 `mako`）
- 通过 `zbus` 注册并实现标准桌面通知协议 `org.freedesktop.Notifications`。
- 收到通知时：
  - 若未开启勿扰模式，通过顶部**灵动岛**展示短暂横幅预览；
  - 同步写入内存历史列表，点击状态栏左侧时间或左上角下滑可打开通知中心查看、单条清除或一键清空。

---

## 五、技术架构与目录规划

### 1. 线程与事件总线模型（严禁阻塞 GTK4 主线程）
```mermaid
flowchart LR
    subgraph TOKIO["Tokio 异步运行时 (后台线程)"]
        NIRI["niri-ipc 事件流 & 指令执行"]
        DBUS["zbus (NM / BlueZ / UPower / IIO / PPD / fcitx5 / MPRIS / Notify)"]
        INPUT["evdev / udev (双态检测 + 多指触控手势)"]
        AUDIO["WirePlumber / brightnessctl"]
    end

    TOKIO -- "async_channel::Sender<AppEvent>" --> GTK_LOOP
    subgraph GTK["GLib / GTK4 主线程 (UI 渲染)"]
        GTK_LOOP["glib::spawn_future_local 接收事件"]
        STORE["AppState (含全局 FormFactor)"]
        SURFACES["Layer Shell Surfaces: TopBar+Island / Dock / ControlCenter / StartMenu / Notifications"]
        GTK_LOOP --> STORE --> SURFACES
    end
    SURFACES -- "tokio::sync::mpsc::Sender<AppCommand>" --> TOKIO
```

### 2. 推荐工程目录结构
```text
PaPaPad/
├── AGENTS.md                 # 面向 AI 协作开发（DeepSeek 等）的工程铁律
├── Cargo.toml
├── docs/
│   ├── design.md             # 本文档：完整产品设计与规格
│   ├── plan.md               # 早期底座规划
│   └── install.md            # Surface Pro 7+ 实测安装指南
├── config/
│   └── config.example.toml   # 默认配置模板
├── style/
│   └── main.css              # 中性磨砂玻璃亮/暗主题（支持热重载）
└── src/
    ├── main.rs               # 启动 tokio 线程 + GTK4 Application + CSS 热重载
    ├── config.rs             # config.toml 解析与热监听
    ├── state.rs              # AppState / FormFactor / AppEvent / AppCommand
    ├── backend/
    │   ├── mod.rs
    │   ├── mode.rs           # 双态感知（udev/SW_TABLET_MODE/蓝牙键盘）+ papapad-mode.kdl 生成
    │   ├── niri.rs           # niri-ipc 事件流、窗口/工作区同步、暂存最小化、输出旋转
    │   ├── gesture.rs        # 触摸屏多点触控（五指捏合 Overview + 边缘滑出 Dock）
    │   ├── vkbd.rs           # fcitx5 焦点桥 + wvkbd 横竖屏自动拉起/收起（SIGUSR2 显、SIGUSR1 隐）
    │   ├── sensor.rs         # iio-sensor-proxy 重力感应
    │   ├── network.rs        # NetworkManager (zbus)
    │   ├── bluetooth.rs      # BlueZ (zbus)
    │   ├── battery.rs        # UPower + power-profiles-daemon (zbus)
    │   ├── audio.rs          # WirePlumber 音量/静音 + MPRIS 媒体状态
    │   ├── brightness.rs     # intel_backlight 亮度读写
    │   ├── session.rs        # logind 电源/锁屏、PrepareForSleep、可选 awww 壁纸协同
    │   └── notifications.rs  # org.freedesktop.Notifications D-Bus 服务端
    └── ui/
        ├── mod.rs
        ├── topbar.rs         # 顶部常驻状态栏 + 中央灵动岛
        ├── dock.rs           # 可自定义四边停靠、双态显隐、懂 niri 的 Dock
        ├── start_menu.rs     # 双态开始菜单（桌面搜索 / 平板图标网格）
        ├── control_center.rs # 右上角下拉快捷控制中心
        └── notify_center.rs  # 左上角通知中心 + 日历
```

### 3. 核心配置文件规划（`~/.config/papapad/config.toml`）
```toml
[mode]
policy = "auto"                # "auto" | "desktop" | "tablet"
desktop_restore_landscape = true

[theme]
scheme = "auto"                # "auto" | "light" | "dark"
css_hot_reload = true

[topbar]
desktop_height = 30
tablet_height = 34
dynamic_island = true
island_idle_hidden = false      # true = 空闲时完全隐藏灵动岛

[dock]
position = "bottom"            # "bottom" | "left" | "right" | "top"
window_scope = "current_workspace"  # "current_workspace" | "all_workspaces"
pinned_apps = ["firefox.desktop", "com.mitchellh.ghostty.desktop", "org.gnome.Nautilus.desktop", "com.github.flxzt.rnote.desktop"]
tablet_edge_threshold_px = 16

[gestures]
enable_five_finger_overview = true
enable_edge_swipe_dock = true

[vkbd]
auto_popup_in_tablet = true
landscape_height = 280
portrait_height = 340

[wallpaper]
enabled = false                 # true = 由 SessionController 调 awww 按主题换壁纸
light = ""                      # 亮色壁纸路径
dark = ""                       # 暗色壁纸路径
transition = "fade"
```

---

## 六、分阶段实施路线与验收标准（面向 DeepSeek 逐步落地）

> 每一阶段完成后，均可直接替换掉对应的过渡组件，确保系统随时处于可日常使用的状态。
>
> ⚠ 开工前先通过 [system-foundation.md §八](system-foundation.md) 的 **Spike Gate**（wvkbd 信号、fcitx5 焦点桥插件、Overlay 叠放、运行时 KeyboardMode、kdl 候选校验、logind 背光）；未通过的项不得写成已验收能力。

### Phase 0：工程骨架与事件总线
- 初始化 Cargo 工程（`gtk4`、`gtk4-layer-shell`、`tokio`、`niri-ipc`、`zbus`、`async-channel`、`serde`/`toml`、`notify`）。
- 跑通 `tokio ↔ async_channel ↔ GTK4 主线程` 双向通道、`config.toml` 读取、`style/main.css` 文件监听热重载。
- **验收**：启动单进程无报错，修改 `style/main.css` 颜色后界面无需重启即时刷新。

### Phase 1：全局双态引擎 + 顶部状态栏 & 灵动岛 + 重力旋转（替换 `waybar` 基础功能）
- 实现 `backend/mode.rs`（双态自动检测 + 手动覆写 + `papapad-mode.kdl` 生成并触发 `niri` 热重载）。
- 实现 `backend/sensor.rs`（平板模式自动旋转 + 桌面模式自动回横屏）。
- 实现 `backend/battery.rs`、`network.rs`、`bluetooth.rs`、`audio.rs`、`brightness.rs`。
- 实现 `ui/topbar.rs`：中性磨砂顶栏 + 中央灵动岛（承载音量/亮度/双态切换 OSD 与 MPRIS 媒体卡片）。
- **验收**：拔掉键盘自动切平板模式并隐藏新窗口标题栏、允许重力旋转；插回键盘自动回桌面模式恢复横屏与标题栏；按侧边音量键灵动岛弹出平滑进度条；可撤掉 `waybar`。

### Phase 2：懂 `niri` 的可自定义 Dock + 双态开始菜单（替换 `fuzzel`）
- 实现 `backend/niri.rs` 实时同步工作区与列顺序窗口列表，实现暂存工作区模拟最小化。
- 实现 `ui/dock.rs`：支持四边停靠、桌面常驻 / 平板隐藏、按 `niri` 列顺序展示窗口与叠层角标、开始按钮与 Overview 按钮。
- 实现 `ui/start_menu.rs`：扫描 `.desktop` 文件，桌面模式紧凑搜索浮窗、平板模式大图标网格。
- **验收**：桌面模式 Dock 常驻四边可调，点击窗口按 `niri` 逻辑聚焦/切列宽/暂存最小化；平板模式 Dock 自动隐藏；可撤掉 `fuzzel`。

### Phase 3：触控手势引擎 + 快捷控制中心 + iPad 级虚拟键盘
- 实现 `backend/gesture.rs`：识别**五指向内捏合**触发 `niri` Overview，识别 **Dock 停靠边缘向内滑**呼出平板 Dock，右上/左上边缘下滑展开控制/通知中心。
- 实现 `ui/control_center.rs`：亮度/音量滑块、Wi-Fi/蓝牙/电源模式/旋转锁/双态切换/主题切换磁贴、电源会话条。
- 实现 `backend/vkbd.rs`：通过 `papapad-fcitx-bridge` 插件提供的焦点状态，平板模式下点输入框自动显示 `wvkbd-mobintl`、失焦自动隐藏，桌面模式不弹（Spike V2 不通过时手动开关兜底）。
- **验收**：拔掉键盘盖后，五指捏合顺畅进 Overview，底边上滑拉出 Dock，点浏览器地址栏自动弹虚拟键盘且能正常用 `fcitx5` 输入中文。

### Phase 4：原生通知系统与细节打磨（替换 `mako`）
- 实现 `backend/notifications.rs`（`org.freedesktop.Notifications`）与 `ui/notify_center.rs`，通知横幅接入顶部灵动岛。
- 打磨亮/暗双色磨砂玻璃细节、动画曲线与无键盘开机体验（`greetd` 或自动登录 + `gtklock`）。
- **验收**：可撤掉 `mako`，日常平板与桌面双态切换全流程闭环。

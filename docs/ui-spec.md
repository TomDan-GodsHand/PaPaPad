# PaPaPad 组件界面与 GTK4 视觉交互设计规范（UI/UX Specification）

> 本文档定义 **PaPaPad** 全部前端界面组件的**视觉栅格度量、GTK4 Widget 树结构、CSS 类名契约、双态尺寸变形规则与手势/键鼠交互细节**，并内嵌全套矢量设计稿。
>
> - **在线/本地交互体验**：直接在任意浏览器打开 [docs/mockups/interactive-prototype.html](mockups/interactive-prototype.html)，即可实时交互测试桌面/平板双态切换、亮/暗主题、横竖屏、四边 Dock、灵动岛多态与软键盘联动。
> - **关联文档**：[产品总体规格](design.md) · [系统底层与运行时底座](system-foundation.md) · [组件架构与交互协议](component-architecture.md)

---

## 一、屏幕基准与双态度量体系（Surface Pro 7+ 3:2）

### 1. 视口基准分辨率

Surface Pro 7+ 配备 `12.3"` `2736 × 1824`（`3:2` 黄金平板比例，`267 PPI`）触控屏，所有界面布局同时兼容两档推荐 Wayland 逻辑缩放：

| `niri` 输出缩放 | 横屏逻辑分辨率 (`Normal` / `180°`) | 竖屏逻辑分辨率 (`90°` / `270°`) | 适用偏好 |
|---|---|---|---|
| **`scale 1.75`（默认推荐）** | **`1563 × 1042` px** | **`1042 × 1563` px** | 兼顾桌面双列代码阅读与平板宽敞触控 |
| **`scale 2.0`** | **`1368 × 912` px** | **`912 × 1368` px** | 极致清晰整数倍渲染、更大手指触控目标 |

> [!IMPORTANT]
> **竖屏窄边自适应硬约束**：所有居中或下拉浮层（`ControlCenter`、`NotifyCenter`、`Tablet StartMenu`、`Modal`）的宽度绝不允许超过 **`540px`**（控制/通知中心固定 `380–410px`），确保在 `2.0x` 竖屏最窄 `912px` 逻辑宽度下依然留有充裕的点击空白关闭区。

### 2. 双态控件几何度量对照表（`.mode-desktop` vs `.mode-tablet`）

每个 Layer Shell surface 的根容器都由统一入口挂载 `.mode-desktop` / `.mode-tablet` 与 `.theme-light` / `.theme-dark`（不是只有一个全局窗口根节点）。**CSS 能表达的尺寸**（`padding` / `margin`、`min-width` / `min-height`、圆角、字号）写在 `style/main.css`；GTK 布局属性（`GtkBox` / `GtkGrid` 的 `spacing`、`GtkStack` 的 `hhomogeneous`、`GtkScrolledWindow` 的 `max-content-height` 等）CSS 无法控制，统一集中到 `src/ui/metrics.rs` 的命名常量（按 `FormFactor` 取值）。颜色、圆角、字体、可样式化间距严禁在 Rust 中写死。

| 度量维度 | `.mode-desktop`（键鼠精确操作） | `.mode-tablet`（手指单手触控） |
|---|---|---|
| **最小可点击热区** | `28 × 28 px` | **`44 × 44 px`**（核心应用图标 `60 × 60 px`；顶栏高度例外见下） |
| **顶部状态栏高度** | `30 px` (`exclusive_zone = 30`) | **`34 px`** (`exclusive_zone = 34`) |
| **Dock 容器厚度 / 图标尺寸** | 厚度 `52 px` · 图标容器 `38 × 38 px` | 厚度 **`58 px`** · 图标容器 **`44 × 44 px`** |
| **面板内边距 / 子项间距** | `padding: 14px` · 间距 `8px` | `padding: 18px` · 间距 `12px` |
| **滑块轨道高度（亮度/音量）** | `32 px` | **`42 px`**（手指盲拖不脱轨粗胶囊滑块） |
| **正文字号 / 标题字号** | `12.5px` / `14.5px` | `13.5px` / `16px` |

> **顶栏触控例外**：平板模式顶栏高度固定 `34px`（产品定义“极细常驻”），无法同时满足 `44px` 最小高度。顶栏按钮的**横向热区不得小于 `44px`**，高度为整条 `34px`；从顶栏左右角下滑是打开控制/通知中心的主要触控入口。其余所有触控按钮必须满足 `44 × 44 px`。
>
> 下方 Widget 树里的 `width-request=396`、`spacing=12`、`column-spacing=10` 等是尺寸标注，不是要求各处硬编码：能由 CSS 实现的用 CSS，其余进 `src/ui/metrics.rs`。

---

## 二、Fluent 2（WinUI 3）视觉系统与 GTK4 CSS 落地规范

![Windows 11 Fluent 2 设计规范](fluent2-design-spec.webp)

> **设计方向决议**：**完全放弃液态玻璃（Liquid Glass）**，统一采用 Microsoft **Fluent 2 / WinUI 3**（https://fluent2.microsoft.design/）。

### 1. 色彩与语义 Token 表

严禁在 Rust 源码中写任何 `#RRGGBB` 或 `rgba(...)`，统一维护在 `style/main.css`：

| Token 语义名 | 亮色主题 (`.theme-light`) | 暗色主题 (`.theme-dark`) | 应用范围 |
|---|---|---|---|
| `mica-base` | `#F3F3F3` | `#202020` | 窗口底层画布（Mica / Mica Alt Base Layer） |
| `card-surface` | `#FFFFFF` | `#2C2C2C` | 内容卡片、列表行背景（Content Card） |
| `acrylic-flyout` | `rgba(249, 249, 249, 0.85)` | `rgba(44, 44, 44, 0.82)` | 瞬态浮层（顶栏日历弹窗、控制中心、通知中心、菜单） |
| `smoke-scrim` | `rgba(0, 0, 0, 0.30)` | `rgba(0, 0, 0, 0.50)` | 模态弹窗背景暗化遮罩 |
| `control-fill` | `rgba(255, 255, 255, 0.70)` | `rgba(255, 255, 255, 0.06)` | Standard 按钮、下拉框、输入框默认底色 |
| `subtle-hover` | `rgba(0, 0, 0, 0.04)` | `rgba(255, 255, 255, 0.06)` | Subtle 按钮与列表项悬停态 |
| `border-hairline` | `rgba(0, 0, 0, 0.06)` | `rgba(255, 255, 255, 0.07)` | `1px` 卡片与控件细腻边框 |
| `control-border-bottom` | `rgba(0, 0, 0, 0.16)` | `rgba(255, 255, 255, 0.09)` | 按钮/输入框底边微立体描边 |
| `text-primary` | `#1C1C1C` | `#FFFFFF` | 主文本、时钟、标题 |
| `text-secondary` | `#5D5D5D` | `#C5C5C5` | 副标题、时间戳、辅助状态 |
| `accent` | `#0078D4` | `#60CDFF` | 强调按钮、焦点底线、开关开启、导航指示条、滑块进度 |
| `semantic-success` | `#0F7B0F` | `#6CCB5F` | 充电中、连接成功 |
| `semantic-warning` | `#9D5D00` | `#FCE100` | 电量警告、提示 |
| `semantic-critical` | `#C42B1C` | `#FF99A4` | 错误、关闭窗口、关机确认 |

> **GTK4 落地约定**：Token 名是语义名称，不是 GTK CSS 的自定义属性。GTK4 CSS **不支持** `--x` / `var()`；在 `style/main.css` 中用 `@define-color papapad_<name>_light ...` / `_dark` 定义，再由 `.theme-light` / `.theme-dark` 选择器分别引用。CSS 里不要写 `var(--mica-base)`。

### 2. 三类材质分工（完全放弃液态玻璃）

| 材质 | 特性 | 使用场景 |
|---|---|---|
| **Mica / Mica Alt** | 不透明（Opaque · Base Layer），微吸桌面背景色调、渲染开销极低 | 独立应用主窗口（设置、日历等）底层画布 |
| **Acrylic** | 半透明磨砂（Translucent · Transient），配合轻微高光描边 | 仅用于瞬态浮层（顶栏日历弹窗、控制中心、通知中心、右键菜单、开始菜单） |
| **Smoke** | 半透明暗色遮罩（Dimmed Black · Modal） | 模态确认对话框（如关机确认）背景遮罩 |

### 3. 分层架构（Layering & Panels）

自下而上遵循 WinUI 3 三层结构：
1. **Mica Alt Base**（底层）：整窗底层画布（`#F3F3F3` / `#202020`）。
2. **Commanding Layer**（中层）：顶部工具栏、左侧导航栏（`NavigationView`）。
3. **Content Card**（顶层）：内容卡片（`#FFFFFF` / `#2C2C2C`），**`8px` 圆角 + `1px` 边框**。

### 4. 核心控件与栅格规范（`4px / 8px` Grid）

- **圆角阶梯**：基础控件（`Accent` / `Standard` / `Subtle` / `Disabled` 按钮、`TextBox`、`ComboBox`）**`4px`** · 内容卡片 / 瞬态浮层 / 面板 **`8px`** · 大对话框 **`12px`** · `ToggleSwitch` / `Slider` / 导航指示条 **`999px`**。
- **核心控件特征**：
  - **Button**：`Accent`（实心主色填充）、`Standard`（白/深灰底 + 微立体底边描边）、`Subtle`（无底色，仅悬停浅灰）、`Disabled`（降低不透明度）。
  - **TextBox**：`4px` 圆角 + 获焦时底部 **`2px` Accent 焦点线**。
  - **ToggleSwitch**：`40×20px` 胶囊；Off 为描边空心轨道 + 灰圆点，On 为实心 Accent 填充 + 亮/暗反色圆点。
  - **CheckBox / RadioButton / Slider / ProgressBar**：严格遵循 WinUI 3 比例与 Accent 填充语义。

### 5. GTK4 CSS 关键工程约束（避坑必读）

1. **窗口透明底色初始化**：所有 Layer Shell `ApplicationWindow` 必须在 CSS 中设置 `window.papapad-surface { background-color: transparent; }`，由内部根容器绘制圆角与 Acrylic/Mica 背景，避免圆角外出现直角底块。
2. **Wayland 背景模糊**：GTK 4.24+ 支持 CSS `backdrop-filter: blur()`，会通过 Wayland `ext-background-effect-v1` 请求合成器模糊底层内容；`niri 26.04` 已实现该协议。因此 **Acrylic** 瞬态浮层（右键菜单、托盘浮层、控制中心/通知中心、日历弹窗、开始菜单底板）在 `style/main.css` 中统一叠加 `backdrop-filter: blur(24px)`，底色保持 `82%–88%`（token：亮 `0.85` / 暗 `0.82`）+ `1px` 高光描边 + 柔和阴影，由合成器执行真实磨砂（`niri` 的模糊强度由全局 `blur` 配置控制，CSS 的 `blur(24px)` 半径仅作回退/语义参数）。若环境为 GTK < 4.24 或合成器不支持 `ext-background-effect-v1`（或 niri 配置了 `blur { off }`），会自动退化为无模糊的半透明底板，无需改 CSS。**限制**：GTK 根据渲染节点树计算模糊区域，带 `backdrop-filter` 的控件其祖先不得设置 `opacity < 1`，否则模糊不生效。**Mica** 仍是不透明低开销实色底板（完美还原 WinUI 3）。

---

## 三、全量界面设计稿总览

### 1. 桌面模式全景设计稿（`FormFactor::Desktop` · 亮色磨砂主题）

![桌面模式全景设计稿](mockups/01-desktop-mode.svg)

- **核心视觉特征**：
  - 顶栏 `30px` 紧凑常驻，中央灵动岛展示后台 MPRIS 音乐律动胶囊。
  - `niri` 工作区默认 `proportion 0.5` 双列并排，保留应用原生 CSD 标题栏（方便鼠标拖拽、最大化与点关闭）。
  - 底部 `SmartDock` 常驻并预留 `exclusive_zone = 58px`；同列上下堆叠的两个窗口（Firefox + Nautilus）在 Dock 中自动聚合为带 **`×2`** 角标的列项；已暂存窗口（Papers）在右侧虚线槽位半透明显示。
  - 开始菜单全屏展开，内容区为 Acrylic 亚克力，但动态留出顶栏 / Dock（不遮挡、仍可点）；打开不自动聚焦搜索框；`Enter` 启动首个匹配，支持搜索历史与联想。

---

### 2. 平板模式横/竖屏全景设计稿（`FormFactor::Tablet` · 暗色磨砂主题）

![平板模式横竖屏设计稿](mockups/02-tablet-mode.svg)

- **核心视觉特征**：
  - 切入平板模式瞬间，灵动岛弹出 `📱 已切换至平板模式` 胶囊，`niri` 热重载启用 `prefer-no-csd` + `proportion 1.0` 满宽沉浸画布。
  - Dock 默认缩回屏幕外（`exclusive_zone = 0`），从停靠边向内滑呼出为 `Layer::Overlay` 悬浮条，右侧附带平板专属 **`📌 固定`** 锁定键。
  - 开始菜单全屏展开，顶部留出顶栏（`margin_top = tablet_height`），Dock 隐藏故底部不留白；打开不自动聚焦搜索框，避免软键盘遮挡图标。
  - 竖屏旋转（`90°`）后点击任意输入框，底部 `340px` 软键盘 `<10ms` 瞬时滑出，`niri` 视口自动上缩避让，同时 `fcitx5` 中文候选框原生浮动在光标旁。

---

## 四、逐组件 GTK4 Widget 树与交互详单

### 组件 1 & 2：`TopBarSurface` 与 `DynamicIsland`（含 `IslandCardSurface`）

> **[2026-12-17 真机反馈修订]**
> - **TopBar 整条无背景色、直接透明**：去掉原有整条 glass 底色与底边描边；只有灵动岛自身保留胶囊底色。
> - **灵动岛空闲时完全不显示**：不显示 `64×8` idle 细条；只有 OSD / 临时通知 / MPRIS / 低电量告警等有信息时才出现，信息结束后隐藏。
> - **顶栏文字加粗**；文字颜色根据当前背景图（`awww query` 的纯色或图片顶部条带亮度）自动切换黑字/白字，而不是由亮暗主题决定。
> - **右簇不显示「桌面 / 平板」文字**；只保留 Wi‑Fi、蓝牙、电量。形态信息由 `.mode-*` 类驱动布局而不再显式写文字。
> - **降级提示改为灵动岛通知**（2.5 秒 toast），不在顶栏固定显示 ⚠ 图标。
> 以下 Widget 树与「旧设计稿」是细节细化前的参考，以上五条优先。

![顶部状态栏与灵动岛全状态设计稿](mockups/03-dynamic-island-states.svg)

#### GTK4 Widget 树结构
```text
ApplicationWindow.papapad-surface#topbar-window (Layer::Top, Anchor: L+T+R)
└── gtk4::CenterBox.topbar-frame
    ├── [start] gtk4::Button.topbar-pill.clock-trigger        --> 点击切换 NotifyCenterSurface
    │   └── gtk4::Box (Horizontal, spacing=6)
    │       ├── gtk4::Label.clock-label ("12月17日 周四 14:28")
    │       └── gtk4::Box.unread-dot (有未读通知时 visible=true)
    ├── [center] gtk4::Button.dynamic-island                  --> 点击切换 IslandCardSurface / 执行通知默认动作
    │   └── gtk4::Stack.island-stack (TransitionType::Crossfade, 180ms)
    │       ├── [page "idle"]       gtk4::Box.island-idle-bar (64×8px)
    │       ├── [page "osd"]        gtk4::Box (Icon + GtkLevelBar.osd-progress + PctLabel)
    │       ├── [page "mode-toast"] gtk4::Box (ModeIcon + StatusLabel)
    │       ├── [page "mpris"]      gtk4::Box (CoverImage + EqualizerDrawingArea + TrackTitle)
    │       ├── [page "notif"]      gtk4::Box (AppIcon + SummaryLabel + ActionChip)
    │       └── [page "alert"]      gtk4::Box.island-critical (AlertIcon + WarningLabel + QuickFixBtn)
    └── [end] gtk4::Button.topbar-pill.control-trigger        --> 点击切换 ControlCenterSurface
        └── gtk4::Box (Horizontal, spacing=8)
            ├── gtk4::Box.mode-badge (Icon + "桌面"/"平板")
            ├── gtk4::Box.wifi-indicator (SignalIcon + SSID)
            ├── gtk4::Box.bt-indicator (BtIcon + ConnectedCount)
            └── gtk4::Box.battery-indicator (BatteryIcon + PctLabel)
```

#### 尺寸与交互约束
- **灵动岛宽度自适应**：`GtkStack` 设 `hhomogeneous = false`，宽度在 `180ms` 内由 GTK 层对 `set_size_request` 做补间（如 `glib::timeout_add_local`）。GTK4 CSS 不保证支持对 `min-width` 的 `transition`，不要把它当实现依据；颜色/透明度等才交给 CSS。
- **滚轮快捷调节（Desktop 彩蛋）**：鼠标悬停在顶栏右侧状态簇上下滚动滚轮调节主音量；按住 `Shift` 滚轮调节屏幕背光亮度。
- **竖屏响应式（逻辑宽 `1042px` / `912px`）**：左簇只保留 `HH:MM`（日期移入通知中心）；右簇隐藏 SSID 与形态文字，只留 Wi‑Fi / 蓝牙图标 + 电量百分比；灵动岛 MPRIS 页隐藏曲名，只留封面 + 音波（最大宽 `148px`）。三簇之间最小间距 `8px`，灵动岛不得被压到 `<120px`；仍放不下时优先压缩右簇文字，绝不能溢出顶栏。

---

### 组件 5 & 6：`ControlCenterSurface` 与 `NotifyCenterSurface`

![快捷控制中心与通知中心设计稿](mockups/04-control-and-notify-center.svg)

#### `ControlCenterSurface` GTK4 Widget 树结构
```text
ApplicationWindow.papapad-surface#control-center (Layer::Overlay, Anchor: Top+Right, margin: 8 12)
└── gtk4::Box.panel-frame.control-center-box (Vertical, width-request=396, spacing=12)
    ├── gtk4::Box.cc-header (标题 + 电池充放电预计剩余时间 + Button.screenshot-btn "✂️ 截图")
    ├── gtk4::Box.sliders-card (Vertical, spacing=8)
    │   ├── gtk4::Overlay.fat-slider (GtkScale.brightness-scale + 左侧叠加图标标签 + 右侧百分比)
    │   └── gtk4::Box (Horizontal: GtkOverlay.fat-slider[volume-scale] + ToggleButton.mute-btn)
    ├── gtk4::Grid.tiles-grid (2 列 × 4 行, column-spacing=10, row-spacing=10)
    │   ├── [0,0] SplitTileWidget#wifi-tile      (左半开关 Wi-Fi，右侧箭头展开 wifi-revealer)
    │   ├── [1,0] SplitTileWidget#bt-tile        (左半开关蓝牙，右侧箭头展开 bt-revealer)
    │   ├── [0,1] CycleTileWidget#power-tile     (省电 / 均衡 / 性能 三档循环)
    │   ├── [1,1] ToggleTileWidget#rotate-tile   (平板重力自动旋转 / 方向锁定)
    │   ├── [0,2] CycleTileWidget#mode-tile      (自动感知 / 锁定桌面 / 锁定平板)
    │   ├── [1,2] CycleTileWidget#theme-tile     (跟随系统 / 亮色磨砂 / 暗色磨砂)
    │   ├── [0,3] ToggleTileWidget#dnd-tile      (勿扰模式)
    │   └── [1,3] ToggleTileWidget#vkbd-tile     (虚拟键盘手动强制显隐)
    ├── gtk4::Revealer#wifi-revealer (SlideDown 180ms: 可滚动热点列表 GtkListBox, 点击加密项弹 WifiAuthModal)
    ├── gtk4::Revealer#bt-revealer   (SlideDown 180ms: 已配对蓝牙设备一键连断列表)
    └── gtk4::Box.session-power-bar (Horizontal, homogeneous=true: 锁屏 / 休眠 / 重启 / 关机)
```

#### `NotifyCenterSurface` GTK4 Widget 树结构
```text
ApplicationWindow.papapad-surface#notify-center (Layer::Overlay, Anchor: Top+Left, margin: 8 12)
└── gtk4::Box.panel-frame.notify-center-box (Vertical, width-request=388, spacing=12)
    ├── gtk4::Box.nc-header (标题 "通知与日历" + ToggleButton.dnd-chip + Button.clear-all-btn)
    ├── gtk4::Box.calendar-card (年月切换栏 + 7×6 月视图日期网格，今日高亮 .is-today)
    └── gtk4::ScrolledWindow (max-content-height=360, propagate-natural-height=true)
        └── gtk4::ListBox.notif-list (单条卡片含图标、应用名、相对时间、关闭 ✕、可选 Action 按钮行)
```

---

### 组件 3、4、8–10：`SmartDock`、`StartMenu`、手势热区与确认弹窗

> **[2026-12-17 用户反馈修订] 开始菜单不区分双态，始终全屏**（不再区分桌面紧凑浮窗 / 平板大图标网格）；Desktop 模式可以用更密集的网格（当前原型 6 列），Tablet 模式 4 列。Dock 仍随双态显示/隐藏。

> **[2026-12-24 开始菜单重设计]** 保持全屏，但通过 layer-shell 四边 `margin` 动态留出顶栏 / Dock（平板露顶栏、桌面露 Dock，互不遮挡）；继承 `Column`（单列 A–Z）/ `Fullscreen`（图标网格）两种应用形态；打开**不**自动聚焦搜索框，重开清空搜索；搜索历史 + 联想；左下角竖排三个 papapad 应用（纯图标、无底色、悬停 tooltip、点击直达）。设计稿见 [09](mockups/09-startmenu-column-desktop.svg)–[12](mockups/12-startmenu-column-dock-left.svg)。

> **[2026-12-17 Dock 内容修订 · 当前样式基线]** Dock 不显示工作区名称；不显示 Overview 按钮；居中、透明无整条背景，与 TopBar 一致。内容只保留：开始菜单按钮、用户手动固定的快捷方式、当前开启的软件。开启的软件只显示图标不显示名称；同一应用多窗口折叠为一个图标（现阶段用数字角标占位）。Dock 外层仍随双态显示/隐藏。**用户已确认当前图标版 Dock 作为现阶段样式基线（提交 `be97164`，截图见 `docs/acceptance/phase-2.md` §6）；后续只做已列出的功能项，样式细化在之后再改。**

> **[2026-12-18 面板入口修订]** 通知中心/控制中心**不通过点击 TopBar 调用**（iPadOS/Android 形式）：从屏幕顶部边缘左半单指向下滑 → 通知中心，右半下滑 → 控制中心；面板内左右滑互切。TopBar 时钟/状态簇只作展示（原点击打开回调已移除）。触发由 evdev 顶部 6% 起手、800ms 内下移 10% 的滑动手势实现。

> **[2026-12-18 跟手拖拽修订]** 顶边下拉为**连续跟手**：手指移动时面板/遮罩从顶部按 progress 露出（layer-shell bottom margin 实时调整），松手才确认；拖回起点松手不打开；松手时 ≥4% 屏高则约 144ms 展开，否则收回。打开状态下从面板/遮罩**任意位置向上拖**即跟手上移（不要求底部起点）；上拖 >10% 屏高松手才关闭，否则弹回全开；中途向下拖回则不关闭。
>
> **[2026-12-18 补充]** 轻点遮罩**不关闭**（已移除遮罩 GestureClick）；只通过上滑松手、关闭按钮或 Esc 关闭。
>
> **[2026-12-18 10:46 功能修复]** 面板内按钮/滑杆不再挂父级拖拽（`GtkGestureDrag` 只在遮罩上），避免“清空全部”等点击被吞；上滑关闭仍从遮罩任意位置开始。新增桌面模式**鼠标/触控板入口**：按住顶栏向下拖（起点左半→通知中心，右半→控制中心，跟手、回拖取消、松手确认）；触屏仍由 evdev 顶部 6% 手势处理。
>
> **[2026-12-18 11:15 鼠标便利入口]** 桌面模式（Mouse/Touchpad/Pen）可直接**点击时钟 → 通知中心**、**点击右侧状态簇 → 控制中心**；鼠标在顶栏向下拖仍保留。触屏点击不触发，只保留顶边下拉与面板内手势。

![四边 Dock 变体、手势热区与模态框设计稿](mockups/05-dock-variants-and-gestures.svg)

#### 1. `SmartDockSurface` 横纵自适应规则
- 根据 `config.dock.position` 动态切换主容器 `gtk4::Box` 的 `Orientation`：
  - `Bottom` / `Top` → `Orientation::Horizontal`（顶部停靠时自动设 `margin_top = topbar_height + 6` 避开顶栏）。
  - `Left` / `Right` → `Orientation::Vertical`，内部文字标签自动收起为纯图标 + Tooltip / 长按气泡，工作区指示器同步变为纵向胶囊条，与 `niri` 上下工作区方向完美一致。
- **手势绑定**：每个运行中窗口按钮同时挂载 `GtkGestureClick`（左键点击、右键菜单）和 `GtkGestureLongPress`（触屏按住 `450ms` 触发震动/微缩放反馈并弹出 `WindowActionPopover`）。

#### 2. `StartMenuSurface` 全屏 + 动态留白（继承两种应用形态）
- **全屏层 + 动态留给系统 chrome**：`Layer::Overlay`、四边锚定，按当前形态与 Dock 位置动态设置 layer-shell 四边 `margin`，让顶栏 / Dock 不被遮挡且保持可点击：
  - 材质：内容区为 **Acrylic**（亮 `rgba(249,249,249,0.85)` / 暗 `rgba(44,44,44,0.82)` + 顶部轻微高光），**不是 Smoke 暗化遮罩**（Smoke 仅用于模态弹窗背景）。
  - 顶栏仅在平板形态可见 → `margin_top = config.topbar.tablet_height`；桌面形态顶栏隐藏 → `0`。
  - Dock 仅在桌面形态可见 → 在其停靠边留 `DOCK_HEIGHT (56)`；平板形态隐藏 → `0`。
  - `FormFactorChanged` / 配置热更新时实时重算。
- **两种应用展现形态**（`dock.start_menu_layout` 切换）：
  - `Column`：居中单列 A–Z 分组（宽 400 桌面 / 440 平板）；
  - `Fullscreen`：全屏图标网格（桌面 7 列 / 平板 5 列），按 A–Z 排序。
- **搜索**：打开**不自动聚焦**；但未聚焦时直接键入可打印字符会**立即聚焦搜索框并输入**（type-to-search）；关闭再打开**清空**；**查询为空时不弹出任何下拉**；查询非空时在搜索框下方展开下拉，先列**搜索历史**中匹配的记录（最多 3 条，点击填入），再列**联想**匹配应用（最多 6 条，点击直接启动）；历史落盘 `~/.local/share/papapad/search_history.txt`，最多 8 条；`Enter` 启动首个匹配。
- **左下角常驻**：竖排三个 papapad 应用（设置 / 日历 / 应用中心），纯图标、无背景底色、悬停 tooltip、点击直达。

#### 3. `WifiAuthModal` 与 `SessionConfirmModal`
- 统一采用居中模态布局（宽度 `400px`），映射时将 `BackdropCatcherSurface` 加上 `.modal-dim` 类（`rgba(15, 23, 42, 0.42)` 半透明暗化遮罩），明确视觉焦点。
- **软键盘避让**：在 `FormFactor::Tablet` 下弹出 `WifiAuthModal` 时，窗口垂直锚点自动上移 `140px`（`margin_bottom = 260`），确保底部 `wvkbd-mobintl` 滑出后绝不遮挡密码框与「连接」按钮。

#### 4. 其余界面组件的状态与交互规格

上面未展开的组件在这里补齐最低要求。**每个面都必须实现空态、加载/等待态、失败态与取消路径**，不能只做静态成功态。

**`IslandCardSurface`（灵动岛展开卡片）**
- 尺寸：宽度 `min(420px, 输出逻辑宽度 - 48px)`；`Layer::Overlay`、顶部居中、`margin_top = 40px`、`KeyboardMode::None`；打开时先映射 backdrop，点外部或 Esc 关闭（Esc 走 `OverlayCoordinator` 的键盘焦点策略）。
- 状态：媒体页（封面 `44×44`、曲名/歌手单行省略、上一首/播放暂停/下一首按钮热区 `≥44×44`）；通知长文页（标题 + 可滚动正文 + 动作按钮，无动作只显示正文）；内容过期/被撤回 → 立即收起回 Idle，不能继续显示旧内容。

**`WindowActionPopover`（Dock 窗口快捷气泡）**
- 位置：锚在触发它的 Dock 项外侧 `6px`；Dock 在底边时向上弹，左右/顶部停靠时朝屏幕内侧弹。宽度 `min(260px, 屏宽 - 24px)`；`Layer::Overlay`、`KeyboardMode::None`、带 backdrop。
- 行：`满宽/半宽`（切换 `50% ↔ 100%`）、`居中`、`暂存最小化`、`移至新工作区`、`关闭`（danger 色）。每行最小高度 `44px`（桌面 `32px`）。
- 状态：点击后该行立即 pending 并禁用；收到 `NiriStateChanged` 或 `CommandFailed` 后收起或显示内联错误。目标窗口期间关闭 → 自动收起气泡，不报错。

**`WifiAuthModal`（Wi-Fi 密码弹窗）**
- `400px` 宽、内容自适应、居中、`KeyboardMode::Exclusive`；backdrop 加 `.modal-dim`。
- 内容：SSID 标题、密码 `GtkPasswordEntry`（可切换显示）、取消 / 连接按钮。空密码时「连接」禁用；连接中两按钮禁用并显示进度；失败在输入框下方显示 `WifiConnectResult.error` 的内联错误且不清空输入；成功后关闭，并让控制中心 Wi-Fi 抽屉显示已连接条目。
- 键盘/触控：`Enter` 提交、`Esc` 取消；平板模式聚焦输入框后弹 VKBD 并整体上移；按钮与图标热区 `≥44px`。

**`SessionConfirmModal`（会话二次确认）**
- `400px` 宽、居中、`KeyboardMode::Exclusive`；标题/正文按 `PowerAction` 区分（锁屏 / 休眠 / 重启 / 关机），确认按钮动词化，重启/关机用 danger 样式。
- 默认焦点在「取消」防误触；`Esc` 取消；确认后进入 pending、禁用按钮并显示进行中文案；收到 `CommandFailed` 恢复按钮并显示内联错误，不关闭弹窗。

**`EdgeSwipeIndicator`（边缘跟手指示条）**
- 仅 `EdgeSwipeProgress.ratio ∈ [0.05, 1.0]` 时可见；贴停靠边居中，长度随 ratio 从 `0 → 56px` 增长，胶囊形，`Layer::Overlay`、`KeyboardMode::None`、不接收输入（输入区除外）。`GestureTriggered(EdgeSwipeDock)` 接管或 ratio 回 0 / 手势取消即隐藏，不留残影。

**`SmartDockSurface` 状态清单**
- Dock 项至少区分：`pinned_not_running`（无运行点）、`running_unfocused`（中性运行点）、`focused`（accent 指示条）、`column_group`（右上 `×N` 角标，点击循环聚焦列内窗口）、`minimized`（60% 不透明度 + 折角徽标，位于末尾暂存段）、`launching`（临时微光/转圈，收到 `NiriStateChanged` 或 2s 超时结束）、`empty_workspace`（窗口区淡色空态占位，Dock 本身不折叠）。
- 溢出：窗口数超过可用宽度时窗口区横向滚动（触屏拖动/滚轮），pinned 区不滚动；竖排 Dock 同理。

**`StartMenuSurface` 状态清单**
- 打开**不**自动聚焦搜索框；关闭后清空搜索文本与历史下拉。
- 空查询显示应用网格/列表（默认视图不重复展示左下角三个 papapad 应用）；输入变化即时过滤，无结果显示「无匹配应用」空态；`Enter` 启动首个匹配并关闭、`Esc` 关闭。
- 搜索历史：**打字后**才在联想下拉中展示（仅匹配当前查询的记录，最多 3 条，点击填入）；历史落盘 `~/.local/share/papapad/search_history.txt`（最多 8 条）；查询为空时不弹出下拉。
- 联想：查询非空时在搜索框下方展开匹配应用下拉（最多 6 条，含图标与名称），点击直接启动并记录历史；未聚焦时直接键入字母会立即聚焦搜索框并输入。
- 动态留白：切片随 `FormFactor` 与 Dock 位置/可见性实时重算；左下角三应用纯图标无底色 + tooltip。
- 两侧共同：启动失败以气泡/内联提示展示 `CommandFailed`；`launching` 态在收到 Niri 窗口出现或 2s 超时后结束。

**`ControlCenterSurface` / `NotifyCenterSurface` 状态补充**
- Wi-Fi / 蓝牙磁贴：`off` / `on` / `busy`（切换中禁用）/ `unavailable`（服务缺失）；子抽屉有空态（「未找到网络」/「暂无配对设备」）；`WifiConnectResult.error` 显示在对应列表项或弹窗内；蓝牙设备连接中有行内进度，失败恢复原状态。
- 滑块：本地拖动跟手，最终显示以 `AudioChanged` / `BrightnessChanged` 为准；`CommandFailed` 时回弹并提示。
- 系统状态卡片：`AppState.degraded` 非空时显示在控制中心 header 之下，逐行列出模块与原因；为空时整卡隐藏。
- 通知中心：空态「暂无通知」；DND chip 激活要有明确高亮；**打开通知中心即把 `unread_count` 清零**（历史保留）；清空全部为幂等操作。

**`PolkitAuthAgent`（组件 28 · 独立进程 `papapad --polkit-agent`）**
- 完整设计与设计稿见 [docs/polkit-agent.md](polkit-agent.md) 与 `docs/mockups/13..17-polkit-agent-*`。
- 双 Layer Shell surface：全屏 Smoke 遮罩 `papapad-polkit-backdrop`（`Layer::Top`、`KeyboardMode::None`、点击不取消）+ 紧凑卡片 `papapad-polkit-dialog`（`Layer::Overlay`、`KeyboardMode::Exclusive` 仅显示时启用、无锚点居中 / 平板顶部锚定 `margin_top = 64px` 叠加 `32px` 阴影留白避开 `wvkbd`）。
- 材质与圆角：固定 Fluent 2 **Acrylic** + `backdrop-filter: blur(24px)`（祖先不得设 `opacity < 1`）；卡片宽 `400px`、圆角 `12px`，账户行/徽章 `8px`，输入框/下拉/按钮 `4px`，角色胶囊 `999px`；输入框获焦仅底部 `2px` Accent 焦点线，错误态底边切换 `semantic-critical`（`.is-error`）。
- 动态主题：监听 `$XDG_RUNTIME_DIR/papapad/surface-state.json` 父目录；`theme.accent` 变更仅热替换独立 CSS provider，不重建窗口/控件、不丢输入与焦点。
- 交互与状态：单可用身份静态展示、多可用身份自动切换 `GtkDropDown` 选择器；标准英文 `Password:` 提示本地化为「密码」，自定义 PAM 提示（OTP/PIN）原样保留；惰性连接 `/run/polkit/agent-helper.socket`（用户提交前绝不连接 helper，避免取消/超时误计 `pam_faillock`）；`details` 过滤 `polkit.*` 保留键并清洗截断；支持 `QueueUpdated` 实时刷新剩余请求数、`SIGTERM`/`SIGINT` 优雅注销与平板 `wvkbd` 显式显隐/点击重唤。

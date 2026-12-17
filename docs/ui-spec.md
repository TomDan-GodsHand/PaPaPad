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

所有尺寸差异均通过根节点挂载的 `.mode-desktop` / `.mode-tablet` 类在 `style/main.css` 中声明，Rust 代码无需硬编码像素分支：

| 度量维度 | `.mode-desktop`（键鼠精确操作） | `.mode-tablet`（手指单手触控） |
|---|---|---|
| **最小可点击热区** | `28 × 28 px` | **`44 × 44 px`**（核心应用图标 `60 × 60 px`） |
| **顶部状态栏高度** | `30 px` (`exclusive_zone = 30`) | **`34 px`** (`exclusive_zone = 34`) |
| **Dock 容器厚度 / 图标尺寸** | 厚度 `52 px` · 图标容器 `38 × 38 px` | 厚度 **`58 px`** · 图标容器 **`44 × 44 px`** |
| **面板内边距 / 卡片间距** | `padding: 14px` · `gap: 8px` | `padding: 18px` · `gap: 12px` |
| **滑块轨道高度（亮度/音量）** | `32 px` | **`42 px`**（手指盲拖不脱轨粗胶囊滑块） |
| **正文字号 / 标题字号** | `12.5px` / `14.5px` | `13.5px` / `16px` |

---

## 二、中性磨砂玻璃视觉系统与 GTK4 CSS 避坑规范

### 1. 设计 Token 与色彩语义表

严禁在 Rust 源码中写任何 `#RRGGBB` 或 `rgba(...)`，统一维护在 `style/main.css`：

| Token 变量名 | 亮色主题 (`.theme-light`) | 暗色主题 (`.theme-dark`) | 应用范围 |
|---|---|---|---|
| `--surface-glass` | `rgba(248, 250, 252, 0.80)` | `rgba(22, 25, 32, 0.80)` | 常驻顶栏、常驻 Dock 底色 |
| `--surface-glass-strong` | `rgba(248, 250, 252, 0.92)` | `rgba(22, 25, 32, 0.92)` | 悬浮下拉面板、启动器、模态框底色 |
| `--card-glass` | `rgba(255, 255, 255, 0.68)` | `rgba(38, 42, 52, 0.72)` | 内部磁贴、通知卡片、列表项、未激活按钮 |
| `--card-hover` | `rgba(255, 255, 255, 0.92)` | `rgba(51, 57, 70, 0.88)` | 悬停与按下态高亮背景 |
| `--border-hairline` | `rgba(15, 23, 42, 0.10)` | `rgba(255, 255, 255, 0.12)` | `1px` 玻璃边缘高光描边 |
| `--text-primary` | `#0F172A` | `#F8FAFC` | 主文本、时钟、活动标题 |
| `--text-secondary` | `#475569` | `#94A3B8` | 副标题、时间戳、辅助状态 |
| `--accent-active` | `#3B82F6` | `#60A5FA` | 激活磁贴、焦点指示条、进度填充、主操作按钮 |
| `--semantic-success` | `#10B981` | `#34D399` | 充电中、连接成功 |
| `--semantic-warning` | `#F59E0B` | `#FBBF24` | 电量 `≤ 25%`、重启提示 |
| `--semantic-danger` | `#E11D48` | `#FB7185` | 电量 `≤ 12%`、关闭窗口、关机确认 |

### 2. GTK4 CSS 关键工程约束（避坑必读）

1. **窗口透明底色初始化**：所有 Layer Shell `ApplicationWindow` 必须在 CSS 中设置 `window.papapad-surface { background-color: transparent; }`，由内部根容器 `box.surface-frame` 绘制圆角和半透明玻璃背景，否则圆角外会出现实心直角黑底/白底。
2. **关于 Wayland 背景模糊（Mica 质感实现）**：GTK4 自身的 CSS 引擎**不支持**浏览器中的 `backdrop-filter: blur()` 跨窗口模糊底层其它应用。`PaPaPad` 通过 **高饱和微透底色（`80%–92%` alpha）+ 顶部 `1px` 内侧高光描边（`inset 0 1px 0 rgba(255,255,255,0.22)`）+ 柔和外投影（`0 10px 28px rgba(0,0,0,0.20)`）** 实现纯净利落的原生 Mica 磨砂质感，且 GPU 合成开销为零；若后续 `niri` 开启 Layer Surface 背景模糊支持，可无缝叠加。
3. **圆角阶梯**：胶囊元素 `999px` · 悬浮面板 `20–22px` · 悬浮 Dock `18px` · 内部磁贴与卡片 `12–15px` · 键盘按键 `6–8px`。

---

## 三、全量界面设计稿总览

### 1. 桌面模式全景设计稿（`FormFactor::Desktop` · 亮色磨砂主题）

![桌面模式全景设计稿](mockups/01-desktop-mode.svg)

- **核心视觉特征**：
  - 顶栏 `30px` 紧凑常驻，中央灵动岛展示后台 MPRIS 音乐律动胶囊。
  - `niri` 工作区默认 `proportion 0.5` 双列并排，保留应用原生 CSD 标题栏（方便鼠标拖拽、最大化与点关闭）。
  - 底部 `SmartDock` 常驻并预留 `exclusive_zone = 58px`；同列上下堆叠的两个窗口（Firefox + Nautilus）在 Dock 中自动聚合为带 **`×2`** 角标的列项；已暂存窗口（Papers）在右侧虚线槽位半透明显示。
  - 开始菜单贴近开始按钮弹出，自动聚焦搜索框，全程支持拼音首字母过滤与方向键回车启动。

---

### 2. 平板模式横/竖屏全景设计稿（`FormFactor::Tablet` · 暗色磨砂主题）

![平板模式横竖屏设计稿](mockups/02-tablet-mode.svg)

- **核心视觉特征**：
  - 切入平板模式瞬间，灵动岛弹出 `📱 已切换至平板模式` 胶囊，`niri` 热重载启用 `prefer-no-csd` + `proportion 1.0` 满宽沉浸画布。
  - Dock 默认缩回屏幕外（`exclusive_zone = 0`），从停靠边向内滑呼出为 `Layer::Overlay` 悬浮条，右侧附带平板专属 **`📌 固定`** 锁定键。
  - 开始菜单变形为屏幕中央 `540 × 356 px` 的 `5×3` 大图标网格抽屉，默认不抢焦点避免软键盘遮挡图标。
  - 竖屏旋转（`90°`）后点击任意输入框，底部 `340px` 软键盘 `<10ms` 瞬时滑出，`niri` 视口自动上缩避让，同时 `fcitx5` 中文候选框原生浮动在光标旁。

---

## 四、逐组件 GTK4 Widget 树与交互详单

### 组件 1 & 2：`TopBarSurface` 与 `DynamicIsland`（含 `IslandCardSurface`）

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
- **灵动岛宽度自适应**：通过 `GtkStack` 的 `hhomogeneous = false` 配合 CSS `transition: min-width 180ms cubic-bezier(0.2, 0.8, 0.2, 1)` 实现不同状态胶囊的平滑伸缩。
- **滚轮快捷调节（Desktop 彩蛋）**：鼠标悬停在顶栏右侧状态簇上下滚动滚轮调节主音量；按住 `Shift` 滚轮调节屏幕背光亮度。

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

![四边 Dock 变体、手势热区与模态框设计稿](mockups/05-dock-variants-and-gestures.svg)

#### 1. `SmartDockSurface` 横纵自适应规则
- 根据 `config.dock.position` 动态切换主容器 `gtk4::Box` 的 `Orientation`：
  - `Bottom` / `Top` → `Orientation::Horizontal`（顶部停靠时自动设 `margin_top = topbar_height + 6` 避开顶栏）。
  - `Left` / `Right` → `Orientation::Vertical`，内部文字标签自动收起为纯图标 + Tooltip / 长按气泡，工作区指示器同步变为纵向胶囊条，与 `niri` 上下工作区方向完美一致。
- **手势绑定**：每个运行中窗口按钮同时挂载 `GtkGestureClick`（左键点击、右键菜单）和 `GtkGestureLongPress`（触屏按住 `450ms` 触发震动/微缩放反馈并弹出 `WindowActionPopover`）。

#### 2. `StartMenuSurface` 双态栈变形
内部使用 `gtk4::Stack` 承载两套针对性交互视图，随 `FormFactor` 自动切换：
- **`page "desktop"`（`344 × 380 px`）**：贴近开始按钮所在角弹出；顶部 `GtkSearchEntry` 打开即自动 `grab_focus()`；支持 `↑ / ↓ / Tab` 选应用、`Enter` 启动并立即关闭面板、`Esc` 退出。
- **`page "tablet"`（`540 × 400 px`）**：屏幕居中弹出；顶部搜索框**不自动获焦**，右侧并列分类筛选胶囊（`常用` / `全部` / `办公与创作` / `系统工具`）；主体为 `5 列` 大间距图标网格（`GtkFlowBox` + `GtkScrolledWindow` 支持手指上下惯性滑动）。

#### 3. `WifiAuthModal` 与 `SessionConfirmModal`
- 统一采用居中模态布局（宽度 `400px`），映射时将 `BackdropCatcherSurface` 加上 `.modal-dim` 类（`rgba(15, 23, 42, 0.42)` 半透明暗化遮罩），明确视觉焦点。
- **软键盘避让**：在 `FormFactor::Tablet` 下弹出 `WifiAuthModal` 时，窗口垂直锚点自动上移 `140px`（`margin_bottom = 260`），确保底部 `wvkbd-mobintl` 滑出后绝不遮挡密码框与「连接」按钮。

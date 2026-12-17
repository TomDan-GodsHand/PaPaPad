# PaPaPad 组件清单、组件架构与组件间交互设计（Component Architecture）

> 本文档完整回答三个核心工程问题：**PaPaPad 一共需要哪些组件？每个组件的内部架构与职责边界是什么？组件之间如何通过类型化事件总线协同工作？**
>
> 关联文档：[产品总体规格](design.md) · [系统底层与运行时底座](system-foundation.md) · [组件界面设计规范](ui-spec.md)

---

## 一、全量组件全景与分级清单（Component Inventory）

`PaPaPad` 单进程内共划分 **26 个高内聚组件**，分为 **四大子系统**：常驻与核心外壳表面（6 个）、系统辅助浮层与模态框（5 个）、状态内核与基础设施（4 个）、后台异步引擎与系统适配器（11 个）。

```mermaid
flowchart TB
    subgraph SURFACES["A. 核心外壳表面 (GTK4 Layer Shell Windows)"]
        S1["1. TopBarSurface\n顶部极细状态栏 + 胶囊态灵动岛"]
        S2["2. IslandCardSurface\n灵动岛展开态交互卡片"]
        S3["3. SmartDockSurface\n四边可停靠 · 懂 niri 列序的智能 Dock"]
        S4["4. StartMenuSurface\n双态应用启动器 (搜索框 / 平板大网格)"]
        S5["5. ControlCenterSurface\n快捷控制中心 + 二级网络/蓝牙抽屉"]
        S6["6. NotifyCenterSurface\n通知中心 + 月视图迷你日历"]
    end

    subgraph OVERLAYS["B. 系统辅助浮层与协调器 (Overlays & Modals)"]
        O1["7. BackdropCatcherSurface\n全屏透明点击捕获层 (实现点空白处收起)"]
        O2["8. WindowActionPopover\nDock 窗口快捷操作气泡"]
        O3["9. WifiAuthModal\n平板友好型 Wi-Fi 密码连接弹窗"]
        O4["10. SessionConfirmModal\n锁屏/休眠/重启/关机二次确认遮罩"]
        O5["11. EdgeSwipeIndicator\n平板边缘滑入阻尼视觉引导条"]
    end

    subgraph CORE["C. 状态内核与基础设施 (Core Runtime)"]
        C1["12. AppStore & Dispatcher\n全局 AppState + DirtyFlags 增量分发"]
        C2["13. OverlayCoordinator\n浮层互斥、焦点切换与 Esc 栈管理"]
        C3["14. Config & StatePersistence\nconfig.toml 热监听 + state.json 持久化"]
        C4["15. Theme & AppRegistry\nCSS 热重载 + .desktop 拼音/模糊索引"]
    end

    subgraph BACKEND["D. 后台异步引擎与适配器 (Tokio Engines & Adapters)"]
        B1["16. FormFactorEngine\n双态硬件融合判定 + papapad-mode.kdl"]
        B2["17. NiriAdapter\nniri-ipc 双通道 + 列序重建 + 暂存最小化"]
        B3["18. TouchGestureEngine\nevdev 五指捏合 + 旋转校正边缘滑入"]
        B4["19. VkbdBridge\nfcitx5 焦点监听 + wvkbd 常驻热信号控制"]
        B5["20. OrientationEngine\niio-sensor-proxy 防抖自动旋转"]
        B6["21. NetworkAdapter\nNetworkManager Wi-Fi 扫描与连接"]
        B7["22. BluetoothAdapter\nBlueZ 开关与已配对设备管理"]
        B8["23. PowerBatteryAdapter\nUPower 电量 + PPD 三档性能模式"]
        B9["24. AudioMprisAdapter\nWirePlumber 音量 + MPRIS2 媒体控制"]
        B10["25. BrightnessAdapter\nintel_backlight + logind 免提权调光"]
        B11["26. NotificationDaemon\norg.freedesktop.Notifications 服务端"]
    end

    SURFACES <--> CORE
    OVERLAYS <--> CORE
    CORE <-->|"async_channel<AppEvent>\nmpsc::Sender<AppCommand>"| BACKEND
```

### 全组件职责与落地阶段速查表

| 编号 | 组件名称 | 代码模块路径 | 核心职责 | 落地阶段 |
|---|---|---|---|---|
| **01** | `TopBarSurface` | `src/ui/topbar.rs` | 顶栏时间、右侧状态簇（双态/Wi-Fi/蓝牙/电量）、中央胶囊态灵动岛（OSD/音波/横幅） | Phase 1 |
| **02** | `IslandCardSurface` | `src/ui/island_card.rs` | 点击灵动岛展开的独立 `Overlay` 卡片（MPRIS 完整播放控制、长通知操作按钮） | Phase 1 |
| **03** | `SmartDockSurface` | `src/ui/dock.rs` | 四边停靠、双态显隐、开始/工作区/Overview、固定应用与 `niri` 列序运行窗口条带、图钉锁定 | Phase 2 |
| **04** | `StartMenuSurface` | `src/ui/start_menu.rs` | Desktop 贴边紧凑模糊搜索启动器；Tablet 居中 `5×4` 大图标分类抽屉 | Phase 2 |
| **05** | `ControlCenterSurface` | `src/ui/control_center.rs` | 亮度/音量双滑块、8 大快捷状态磁贴、Wi-Fi/蓝牙内联二级列表、截图入口、底部会话栏 | Phase 3 |
| **06** | `NotifyCenterSurface` | `src/ui/notify_center.rs` | 通知历史分组列表、单条移除/全部清空、勿扰开关、当月迷你日历 | Phase 4 |
| **07** | `BackdropCatcherSurface` | `src/ui/backdrop.rs` | 垫在活动浮层下方的透明全屏 `Overlay` 层，解决 Wayland 下“点击外部应用空白处自动收起面板” | Phase 2 |
| **08** | `WindowActionPopover` | `src/ui/window_menu.rs` | 长按或右键 Dock 窗口图标弹出：满宽/半宽、居中、最小化(暂存)、移至新工作区、关闭 | Phase 2 |
| **09** | `WifiAuthModal` | `src/ui/wifi_modal.rs` | 连接加密新 Wi-Fi 时的密码输入模态框（平板模式下自动唤起软键盘） | Phase 3 |
| **10** | `SessionConfirmModal` | `src/ui/session_modal.rs` | 关机/重启/休眠的大按钮防误触二次确认全屏磨砂遮罩 | Phase 3 |
| **11** | `EdgeSwipeIndicator` | `src/ui/edge_hint.rs` | 平板边缘滑入过程中的胶囊跟随动效指示器 | Phase 4 |
| **12** | `AppStore & Dispatcher` | `src/core/store.rs` | 持有全局 `AppState`，消费 `AppEvent` 计算状态变更位掩码（`DirtyFlags`），定向刷新 UI 组件 | Phase 0 |
| **13** | `OverlayCoordinator` | `src/core/overlay.rs` | 管理所有弹出式面板的互斥打开、焦点接管（`KeyboardMode`）与 `BackdropCatcher` 联动 | Phase 2 |
| **14** | `Config & Persistence` | `src/core/config.rs` | `~/.config/papapad/config.toml` 热重载；`~/.local/share/papapad/state.json` 保存应用频次与固定项 | Phase 0 |
| **15** | `Theme & AppRegistry` | `src/core/theme.rs`, `apps.rs` | `style/main.css` 热替换与错误回滚；扫描 XDG `.desktop` 并构建名称/拼音/关键词索引 | Phase 0 / 2 |
| **16** | `FormFactorEngine` | `src/backend/mode.rs` | 融合 `SW_TABLET_MODE`、`udev` 键盘与手动策略，生成 `papapad-mode.kdl` 并通知全局 | Phase 1 |
| **17** | `NiriAdapter` | `src/backend/niri.rs` | 维护 `niri` 工作区/窗口/列布局镜像，执行窗口聚焦、列宽切换、暂存最小化、输出旋转与截图 | Phase 1 / 2 |
| **18** | `TouchGestureEngine` | `src/backend/gesture.rs` | 非抢占读取多点触控帧，识别五指捏合进 Overview、停靠边向内滑出 Dock、顶栏左右角下拉 | Phase 3 |
| **19** | `VkbdBridge` | `src/backend/vkbd.rs` | 监听 `fcitx5` 输入上下文焦点，在平板模式下通过 `SIGUSR1/SIGUSR2` 瞬时显隐 `wvkbd-mobintl` | Phase 3 |
| **20** | `OrientationEngine` | `src/backend/sensor.rs` | 订阅 `iio-sensor-proxy`，平板且未锁旋转时 `400ms` 防抖旋转 `eDP-1` | Phase 1 |
| **21** | `NetworkAdapter` | `src/backend/network.rs` | `NetworkManager` D-Bus：Wi-Fi 开关、当前 SSID 与信号格数、热点扫描与密码连接 | Phase 1 / 3 |
| **22** | `BluetoothAdapter` | `src/backend/bluetooth.rs` | `BlueZ` D-Bus：蓝牙开关、已连接设备统计、已配对设备一键连断 | Phase 1 / 3 |
| **23** | `PowerBatteryAdapter` | `src/backend/battery.rs` | `UPower` 电量/充放电剩余时间/低电告警 + `power-profiles-daemon` 三档切换 | Phase 1 / 3 |
| **24** | `AudioMprisAdapter` | `src/backend/audio.rs` | `WirePlumber` 默认输出音量/静音实时订阅与调节 + `MPRIS2` 媒体元数据与播放控制 | Phase 1 |
| **25** | `BrightnessAdapter` | `src/backend/brightness.rs` | `intel_backlight` 亮度监听与 `logind.SetBrightness` 免提权平滑调光 | Phase 1 |
| **26** | `NotificationDaemon` | `src/backend/notifications.rs` | 实现 `org.freedesktop.Notifications` 服务端，管理横幅生命周期、动作回调与历史队列 | Phase 4 |

---

## 二、组件架构设计（Component Architecture）

### 1. Wayland Layer Shell 窗口拓扑矩阵

**关键架构原则**：Wayland `LayerSurface` 的透明像素若未裁剪 `input_region`，依然会吞掉鼠标和手指点击！因此 `PaPaPad` **绝不使用单个全屏透明窗口画所有组件**，而是将每个常驻栏和弹出面板拆分为**尺寸紧凑贴合内容边界**的独立 `gtk4::ApplicationWindow`：

| 窗口组件 | Wayland `Layer` | `Anchor`（锚定边） | `ExclusiveZone` | `KeyboardMode` | `Namespace` | 显隐方式 |
|---|---|---|---|---|---|---|
| `TopBarSurface` | `Layer::Top` | `Top + Left + Right` | Desktop: `30`<br>Tablet: `34` | `None` | `papapad-topbar` | 全程常驻可见 |
| `SmartDockSurface` *(Desktop)* | `Layer::Top` | 依配置：`Bottom` / `Left` / `Right` / `Top` | `58`（含外边距安全区） | `None` | `papapad-dock` | 常驻可见 |
| `SmartDockSurface` *(Tablet)* | `Layer::Overlay` | 同停靠边 | `0`（不挤压满屏窗口；图钉锁定时切回 `Layer::Top` + `64`） | `None` | `papapad-dock` | 默认 `set_visible(false)`；边缘手势呼出 |
| `BackdropCatcherSurface` | `Layer::Overlay` | `Top + Bottom + Left + Right` | `-1`（铺满全屏） | `None` | `papapad-backdrop` | 仅当任一浮层打开时映射，垫在浮层下方 |
| `IslandCardSurface` | `Layer::Overlay` | `Top`（水平居中，`margin_top = 40`） | `0` | `None` | `papapad-island` | 点击灵动岛时弹出 |
| `StartMenuSurface` *(Desktop)* | `Layer::Overlay` | 贴近 Dock 开始按钮所在角 | `0` | `OnDemand`（支持直接打字与方向键） | `papapad-launcher` | 按需显隐 |
| `StartMenuSurface` *(Tablet)* | `Layer::Overlay` | 居中锚定（不设四边拉伸） | `0` | `OnDemand`（仅点搜索框时聚焦） | `papapad-launcher` | 按需显隐 |
| `ControlCenterSurface` | `Layer::Overlay` | `Top + Right` (`margin = 8, 12`) | `0` | `None` | `papapad-control` | 按需显隐 |
| `NotifyCenterSurface` | `Layer::Overlay` | `Top + Left` (`margin = 8, 12`) | `0` | `None` | `papapad-notify` | 按需显隐 |
| `WifiAuthModal` / `SessionConfirmModal` | `Layer::Overlay` | 居中（配合加深磨砂 `Backdrop`） | `-1` | `Exclusive`（`Esc` 取消，`Enter` 确认） | `papapad-modal` | 模态显隐 |

> [!IMPORTANT]
> **为什么需要 `BackdropCatcherSurface`？**
> 在 X11 或普通应用内部，`GtkPopover` 可以轻松捕获窗口内点击关闭；但在 Wayland Layer Shell 下，当控制中心（`ControlCenterSurface`）打开时，如果用户手指点在底下的 Firefox 网页上，Wayland 合成器直接把点击发给 Firefox，`PaPaPad` 根本收不到事件，导致控制中心无法自动收起！
> 通过在打开任意浮层前先映射一层全透明 `BackdropCatcherSurface`（同一 `Layer::Overlay` 中先 `present()` backdrop、再 `present()` 浮层面板，确保浮层 Z 轴在 backdrop 之上），用户点击面板外任意空白处都会命中 `BackdropCatcherSurface` 的 `GtkGestureClick`，立即关闭活动浮层并隐藏 backdrop 本身。

### 2. 单向数据流与 `DirtyFlags` 增量刷新架构

为了保持 **空闲 CPU 占用 ≈ 0%、内存占用 < 35MB**，UI 主线程采用 **集中式不可变快照 / 脏位订阅模型**，避免无关事件触发全量 DOM/Widget 重建：

```rust
bitflags::bitflags! {
    pub struct DirtyFlags: u32 {
        const FORM_FACTOR   = 1 << 0; // 双态切换 (.mode-desktop / .mode-tablet)
        const THEME         = 1 << 1; // 亮/暗主题切换 (.theme-light / .theme-dark)
        const CLOCK         = 1 << 2; // 顶栏分钟级时间与日历跨天更新
        const ISLAND        = 1 << 3; // 灵动岛状态机或进度变更
        const NIRI_WINDOWS  = 1 << 4; // 工作区、窗口列顺序、焦点或 Overview 变化
        const NETWORK       = 1 << 5; // Wi-Fi 状态、信号强度或扫描列表变化
        const BLUETOOTH     = 1 << 6; // 蓝牙开关或设备列表变化
        const POWER         = 1 << 7; // 电量百分比、充电状态或电源档位变化
        const AUDIO_MPRIS   = 1 << 8; // 音量、静音或媒体曲目状态变化
        const BRIGHTNESS    = 1 << 9; // 背光百分比变化
        const ORIENTATION   = 1 << 10; // 屏幕旋转方向或旋转锁变化
        const NOTIFICATIONS = 1 << 11; // 新通知到达、撤回或勿扰开关变化
        const APPS          = 1 << 12; // .desktop 应用列表或使用频次更新
        const OVERLAY       = 1 << 13; // 当前打开的浮层互斥状态变化
    }
}

pub trait SurfaceView {
    /// 声明本组件关心的脏位掩码，未命中的事件直接跳过零开销
    fn subscribed_flags(&self) -> DirtyFlags;
    /// 根据最新 AppState 增量更新内部 GTK4 控件属性与 CSS class
    fn sync(&mut self, state: &AppState, dirty: DirtyFlags);
}
```

### 3. 核心状态树 `AppState` 结构蓝图

```rust
pub struct AppState {
    // 1. 全局形态与外观
    pub mode_policy: ModePolicy,           // Auto | ForceDesktop | ForceTablet
    pub form_factor: FormFactor,           // Desktop | Tablet
    pub theme_scheme: ThemeScheme,         // Auto | Light | Dark
    pub effective_dark: bool,              // 当前实际生效是否为暗色
    pub active_overlay: ActiveOverlay,     // None | IslandCard | StartMenu | ControlCenter | NotifyCenter | WindowMenu(u64) | WifiAuth | SessionConfirm(PowerAction)

    // 2. 屏幕与重力旋转
    pub orientation: ScreenOrientation,    // Normal | Rotate90 | Rotate180 | Rotate270
    pub rotation_locked: bool,

    // 3. niri 窗口与工作区空间模型
    pub workspaces: Vec<WorkspaceInfo>,
    pub active_workspace_id: Option<u64>,
    pub columns: Vec<NiriColumnGroup>,     // 按当前工作区 col_idx 从左到右严格排序
    pub minimized_windows: Vec<WindowInfo>,// 位于 papapad-minimized 暂存工作区的窗口
    pub overview_open: bool,
    pub dock_position: DockPosition,       // Bottom | Left | Right | Top
    pub tablet_dock_pinned: bool,          // 平板模式下是否临时按下图钉常驻

    // 4. 灵动岛多源状态机
    pub island: IslandState,

    // 5. 硬件与系统守护状态
    pub brightness_pct: u8,                // 1..=100
    pub audio: AudioState,                 // volume_pct (0..=150), muted, sink_name
    pub mpris: Option<MprisTrackState>,    // player_name, title, artist, art_url, playing
    pub wifi: WifiState,                   // enabled, connected_ssid, signal_pct, available_aps
    pub bluetooth: BluetoothState,         // powered, discovering, connected_devices, paired_devices
    pub battery: BatteryState,             // pct, charging, time_remaining_mins, power_profile
    pub vkbd_visible: bool,

    // 6. 通知与应用库
    pub dnd_enabled: bool,
    pub notifications: VecDeque<NotificationItem>, // 上限 100 条
    pub unread_count: usize,
    pub apps: Vec<DesktopAppEntry>,
}
```

### 4. 标准工程目录树（细化落地方案）

```text
PaPaPad/
├── AGENTS.md
├── Cargo.toml
├── config/
│   └── config.example.toml
├── style/
│   └── main.css                    # 完整设计系统 Token + 双态/亮暗样式表（热重载）
├── docs/
│   ├── design.md                   # 总体产品规格与实施路线索引
│   ├── system-foundation.md        # 系统底层与运行时底座设计
│   ├── component-architecture.md   # 本文档：组件清单、架构与交互协议
│   ├── ui-spec.md                  # 组件界面规范与尺寸/交互详单
│   ├── install.md                  # Surface Pro 7+ 实测安装指南
│   └── mockups/                    # SVG 高清设计稿与可交互 HTML 原型
└── src/
    ├── main.rs                     # 进程入口：初始化日志、Tokio 线程、GTK4 Application
    ├── protocol.rs                 # AppEvent (后台->UI) 与 AppCommand (UI->后台) 全集定义
    ├── core/
    │   ├── mod.rs
    │   ├── state.rs                # AppState、FormFactor、DirtyFlags 数据模型
    │   ├── store.rs                # 单向 Reducer 与 SurfaceView 订阅分发器
    │   ├── overlay.rs              # OverlayCoordinator 浮层互斥与焦点管理
    │   ├── config.rs               # config.toml 解析/热监听 + state.json 持久化
    │   ├── theme.rs                # CssProvider 热重载、语法错误回滚、Portal 暗色同步
    │   └── apps.rs                 # XDG .desktop 扫描、图标解析、拼音/模糊搜索
    ├── backend/
    │   ├── mod.rs                  # 统一启动并监管全部 Tokio 后台子任务
    │   ├── mode.rs                 # 双态硬件融合防抖 + papapad-mode.kdl 原子生成
    │   ├── niri.rs                 # niri-ipc 事件流与动作派发 + 暂存最小化
    │   ├── gesture.rs              # evdev 多点触控手势识别（含旋转坐标归一化）
    │   ├── vkbd.rs                 # fcitx5 焦点监听 + wvkbd-mobintl 信号热控
    │   ├── sensor.rs               # iio-sensor-proxy 自动旋转控制
    │   ├── network.rs              # NetworkManager D-Bus 适配器
    │   ├── bluetooth.rs            # BlueZ D-Bus 适配器
    │   ├── battery.rs              # UPower + power-profiles-daemon 适配器
    │   ├── audio.rs                # WirePlumber 音量/静音 + MPRIS2 媒体控制
    │   ├── brightness.rs           # intel_backlight + logind 亮度控制
    │   └── notifications.rs        # org.freedesktop.Notifications D-Bus 服务端
    └── ui/
        ├── mod.rs                  # 窗口挂载与全局类名同步 (.mode-* / .theme-*)
        ├── backdrop.rs             # BackdropCatcherSurface
        ├── topbar.rs               # TopBarSurface + 内嵌胶囊态 DynamicIslandWidget
        ├── island_card.rs          # IslandCardSurface (展开态媒体/通知卡片)
        ├── dock.rs                 # SmartDockSurface (横/纵自适应布局)
        ├── window_menu.rs          # WindowActionPopover
        ├── start_menu.rs           # StartMenuSurface (双态变形布局)
        ├── control_center.rs       # ControlCenterSurface (含内联 Wi-Fi/蓝牙抽屉)
        ├── notify_center.rs        # NotifyCenterSurface (含月历组件)
        ├── wifi_modal.rs           # WifiAuthModal
        ├── session_modal.rs        # SessionConfirmModal
        └── widgets/                # 可复用自定义 GTK4 组件（磨砂磁贴、平滑进度胶囊、音波动画）
```

---

## 三、组件间通信协议规范（`protocol.rs`）

后台 `Tokio` 线程与前台 `GTK4` 主线程之间**零共享可变锁（无 `Arc<Mutex<AppState>>` 跨线程争抢）**，100% 通过两条有界异步通道通信：

- `async_channel::Sender<AppEvent>`（容量 `256`，后台 → UI）
- `tokio::sync::mpsc::Sender<AppCommand>`（容量 `128`，UI → 后台）

### 1. `AppEvent`（后台推送至 UI 主线程）

```rust
pub enum AppEvent {
    // 形态、配置与主题
    HardwareFormFactorChanged(FormFactor),
    ConfigReloaded(AppConfig),
    CssReloadStatus { ok: bool, error_msg: Option<String> },
    SystemColorSchemeChanged { prefer_dark: bool },

    // niri 合成器空间快照
    NiriStateChanged {
        workspaces: Vec<WorkspaceInfo>,
        active_workspace_id: Option<u64>,
        windows: Vec<NiriWindowRaw>,
        overview_open: bool,
    },
    ScreenshotCompleted { saved_path: Option<String> },

    // 触控手势与屏幕方向
    GestureTriggered(TouchGesture), // FiveFingerPinchIn | EdgeSwipeDock | TopRightPullDown | TopLeftPullDown
    EdgeSwipeProgress { ratio: f32 }, // 0.0..=1.0 驱动边缘滑入跟手动画
    AccelerometerChanged(ScreenOrientation),

    // 虚拟键盘
    TextInputFocusChanged { focused: bool },
    VkbdVisibilityChanged { visible: bool },

    // 系统状态与媒体
    BrightnessChanged { pct: u8, trigger_osd: bool },
    AudioChanged { volume_pct: u8, muted: bool, sink_name: String, trigger_osd: bool },
    MprisUpdated(Option<MprisTrackState>),
    WifiUpdated(WifiState),
    WifiConnectResult { ssid: String, ok: bool, error: Option<String> },
    BluetoothUpdated(BluetoothState),
    BatteryUpdated(BatteryState),

    // 通知与异常降级
    NotificationReceived(NotificationItem),
    NotificationClosedByRemote { id: u32 },
    SubsystemDegraded { module: &'static str, reason: String },
}
```

### 2. `AppCommand`（UI 主线程派发至后台执行）

```rust
pub enum AppCommand {
    // 双态与方向控制
    ApplyFormFactorToSystem(FormFactor), // 写 papapad-mode.kdl + 热重载 niri + 调整重力与虚拟键盘策略
    SetScreenOrientation(ScreenOrientation),
    SetSensorClaimed(bool),

    // niri 窗口与工作区操作
    FocusWindow(u64),
    FocusWorkspace(u64),
    ToggleWindowColumnWidth { window_id: u64, current_full: bool }, // 0.5 <-> 1.0
    CenterWindowColumn(u64),
    MinimizeWindowToScratchpad(u64),
    RestoreWindowFromScratchpad(u64),
    MoveWindowToNewWorkspace(u64),
    CloseWindow(u64),
    ToggleOverview,
    TakeScreenshot { interactive_region: bool },

    // 应用启动与虚拟键盘
    LaunchDesktopApp { desktop_id: String, exec_cmd: Vec<String> },
    SetVkbdVisible { visible: bool, orientation: ScreenOrientation },

    // 硬件与守护进程调节
    SetBrightness(u8),
    SetVolume { pct: u8 },
    ToggleMute,
    MprisControl(MprisAction), // PlayPause | Next | Previous
    SetWifiEnabled(bool),
    ScanWifi,
    ConnectWifi { ssid: String, password: Option<String> },
    SetBluetoothPowered(bool),
    SetBluetoothDeviceConnected { path: String, connect: bool },
    SetPowerProfile(PowerProfile), // PowerSaver | Balanced | Performance

    // 通知回调与会话电源
    InvokeNotificationAction { id: u32, action_key: String },
    EmitNotificationClosed { id: u32, reason: u32 },
    SwitchThemePortal { dark: bool },
    ExecutePowerAction(PowerAction), // Lock | Suspend | Reboot | PowerOff
}
```

---

## 四、六大核心跨组件交互链路与状态机

### 链路 1：全局双态切换全链路级联时序（拔下/反折 Type Cover）

当用户拔掉 Surface Type Cover 或将其翻折到机身背面时，全系统在 **`350ms` 内**完成从硬件感知到窗口规则、UI 尺寸、Dock 隐藏和重力感应开启的完整切换：

```mermaid
sequenceDiagram
    participant HW as udev / evdev
    participant Mode as FormFactorEngine
    participant Store as AppStore (UI 主线程)
    participant Niri as NiriAdapter & niri
    participant Sensor as OrientationEngine
    participant Vkbd as VkbdBridge
    participant UI as TopBar / Island / SmartDock

    HW->>Mode: SW_TABLET_MODE=1 / Type Cover Removed
    Note over Mode: 300ms 防抖窗口确认无外接蓝牙键盘
    Mode->>Store: AppEvent::HardwareFormFactorChanged(Tablet)
    Store->>Store: 若 ModePolicy::Auto，更新 form_factor = Tablet
    Store->>UI: 根节点切换 class: .mode-desktop -> .mode-tablet
    Store->>UI: TopBar 高度 30->34px；SmartDock 转入 Layer::Overlay 并平滑滑出隐藏
    Store->>UI: 灵动岛触发 TransientOsd("已切换至平板模式", 1.8s)
    Store->>Niri: AppCommand::ApplyFormFactorToSystem(Tablet)
    Niri->>Niri: 原子覆写 papapad-mode.kdl (prefer-no-csd + width 1.0) 并热重载
    Store->>Sensor: AppCommand::SetSensorClaimed(!rotation_locked)
    Store->>Vkbd: 允许下次输入框获焦时 SIGUSR1 唤醒软键盘
```

---

### 链路 2：中央灵动岛（Dynamic Island）多源优先级状态机

灵动岛同时承载 **低电量告警、音量/亮度/双态 OSD、新通知横幅、MPRIS 音乐胶囊、后台录屏状态**。为彻底杜绝多个事件同时到达时界面闪烁或互相覆盖，`IslandState` 采用**带自动超时回退的 6 级抢占状态机**：

```mermaid
stateDiagram-v2
    [*] --> Idle: 默认极简药丸 / 隐藏

    Idle --> PersistentActivity: 音乐播放中 (MPRIS) / 录屏中
    PersistentActivity --> Idle: 播放停止

    Idle --> TransientOsd: 音量 / 亮度 / 双态切换 / 旋转锁变更
    PersistentActivity --> TransientOsd: 抢占显示进度胶囊
    TransientOsd --> TransientOsd: 连续按键重置 1.5s 倒计时
    TransientOsd --> PersistentActivity: 1.5s 到期 (若有后台媒体)
    TransientOsd --> Idle: 1.5s 到期 (无后台媒体)

    Idle --> IncomingToast: 新通知到达 (且未开勿扰)
    PersistentActivity --> IncomingToast: 抢占 4.0s 展示通知摘要
    IncomingToast --> ExpandedCard: 用户点击横幅
    IncomingToast --> PersistentActivity: 4.0s 到期或上滑忽略
    IncomingToast --> Idle: 4.0s 到期 (无后台媒体)

    PersistentActivity --> ExpandedCard: 用户点击媒体胶囊
    ExpandedCard --> PersistentActivity: 点击外部 BackdropCatcher 收起
    ExpandedCard --> Idle: 媒体已关闭且点击外部收起
```

**优先级裁决规则（从高到低）**：
1. **`P1 · CriticalAlert`**（电量 `≤ 10%` 未插电告警）：红色呼吸描边胶囊，需点击确认或插上电源解除。
2. **`P2 · ExpandedCard`**（用户主动点开的 `IslandCardSurface` 媒体/通知卡片）：用户正在交互时，音量键调节仅在卡片顶部微提示，不强行关掉用户打开的卡片。
3. **`P3 · TransientOsd`**（音量 / 亮度 / 形态切换 / 旋转锁）：`1.5s` 自动收缩；连续调节时平滑插值进度条并刷新 `1.5s` 定时器。
4. **`P4 · IncomingToast`**（桌面新通知预览）：`4.0s` 自动归档至通知中心；若勿扰模式（`dnd_enabled = true`）开启，直接静默入库不弹窗。
5. **`P5 · PersistentActivity`**（MPRIS 音乐封面+律动音波）：常驻小胶囊（宽 `160–210px`），不自动消失。
6. **`P6 · Idle`**：收缩为 `64×8px` 极细呼吸指示条（或按 `config.toml` 完全透明隐藏）。

---

### 链路 3：`SmartDock` 列序同步与 `papapad-minimized` 暂存最小化闭环

`SmartDock` 的窗口区分为三段：**固定应用区（Pinned）** + **分割线** + **当前工作区 `niri` 列序窗口区** + **暂存最小化区（Minimized）**：

1. **列序映射与同列叠层**：
   - 当用户在 `niri` 中按 `Win + Ctrl + ←/→` 交换两列窗口时，`niri-ipc` 推送 `WindowLayoutsChanged`。
   - `NiriAdapter` 重新按 `col_idx` 排序，Dock 上的应用图标立即以完全一致的左右顺序重排——**眼睛看屏幕左边是哪个窗口，Dock 左边就一定是哪个图标**。
   - 若用户按 `Win + ,` 将两个窗口合并进同一列上下分屏，Dock 中该列渲染为一个带 **`×2` 叠层胶囊角标** 的组合项；点击循环聚焦列内子窗口，长按弹出包含列内两个窗口的子菜单。
2. **点击状态分支**：
   - 点击 **未运行的固定应用** → `LaunchDesktopApp` 启动并在图标下方亮起启动微光点。
   - 点击 **运行中但未聚焦的窗口** → `FocusWindow(id)`，`niri` 平滑滚动视口将该列移入画面中央。
   - 点击 **当前已聚焦的窗口** → 默认调用 `ToggleWindowColumnWidth`（在 `50%` 与 `100%` 列宽间一键切换，平板外接鼠标或触屏单手切分屏极其实用；也可在 `config.toml` 改为“最小化到暂存区”）。
   - 长按（触屏 `450ms`）或右键点击窗口图标 → 弹出 `WindowActionPopover`（**满宽/半宽 · 居中列 · 暂存最小化 · 移至新工作区 · 关闭**）。
3. **暂存最小化与一键恢复**：
   - 点击「暂存最小化」→ `NiriAdapter` 将窗口移入 `papapad-minimized` 命名工作区，图标移至 Dock 末尾暂存段并降低不透明度为 `60%`（右下角带最小化折角徽标）；再次点击立即移回当前工作区并恢复焦点。

---

### 链路 4：平板触控手势与 `OverlayCoordinator` 互斥协调

```mermaid
flowchart TD
    G["TouchGestureEngine 识别手势"] --> B1{"手势类型?"}

    B1 -- "五指向内捏合" --> C1["OverlayCoordinator: 关闭所有已打开 PaPaPad 浮层"]
    C1 --> C2["发送 AppCommand::ToggleOverview -> niri 进入/退出全局总览"]

    B1 -- "停靠边缘向内滑\n(仅 Tablet 模式)" --> D1["关闭 StartMenu / ControlCenter / NotifyCenter"]
    D1 --> D2["映射 BackdropCatcher + SmartDockSurface 滑入动画"]
    D2 --> D3{"用户后续操作?"}
    D3 -- "点击应用 / 切换窗口 / 点空白处" --> D4["若未点亮图钉，执行指令并自动滑出隐藏 Dock"]
    D3 -- "点击 Dock 上的图钉按钮" --> D5["切换为 Layer::Top + exclusive_zone=64 临时常驻"]

    B1 -- "顶栏右上角下滑" --> E1["OverlayCoordinator: 互斥切换打开 ControlCenterSurface"]
    B1 -- "顶栏左上角下滑" --> F1["OverlayCoordinator: 互斥切换打开 NotifyCenterSurface"]
```

---

### 链路 5：`fcitx5` 焦点桥接与虚拟键盘防冲突机制

1. **普通应用内输入**（如平板模式下手指点击 Firefox 地址栏或 Ghostty 终端）：
   - 应用通过 Wayland `zwp_text_input_v3` 激活 `fcitx5` 输入上下文 → `VkbdBridge` 经 Session D-Bus 收到 `TextInputFocusChanged { focused: true }`。
   - `AppStore` 检查：`form_factor == FormFactor::Tablet` 且 `config.vkbd.auto_popup_in_tablet == true` → 派发 `SetVkbdVisible { visible: true, orientation }` → 向预热的 `wvkbd-mobintl` 发送 `SIGUSR1`。
   - `wvkbd-mobintl` 以 `Layer::Overlay` + 底部 `exclusive_zone`（`280px` 横屏 / `340px` 竖屏）滑出，`niri` 自动缩减应用窗口视口高度使输入框不被遮挡，同时按键经虚拟键盘送入 `fcitx5` 正常呼出中文拼音候选框！
2. **`PaPaPad` 自身浮层内输入**（如平板模式下打开 `StartMenu` 点搜索框，或弹出 `WifiAuthModal` 输 Wi-Fi 密码）：
   - `StartMenuSurface`（平板态）打开时默认**不主动聚焦**搜索框（避免用户只想手指点大图标却突然弹出一半屏幕的键盘）；只有当手指明确点击搜索输入框时，GTK4 `GtkText` 获得焦点激活 `fcitx5`，`wvkbd-mobintl` 自动弹出，且 `StartMenuSurface` / `WifiAuthModal` 锚点自动上移避让底部虚拟键盘高度。
3. **手动兜底开关**：
   - 遇到个别老旧 XWayland 应用未规范上报 `text-input` 焦点时，用户可随时点击控制中心的「虚拟键盘」磁贴强制手动唤起或收起 `wvkbd-mobintl`。

---

### 链路 6：原生通知守护与灵动岛/通知中心闭环

1. 任意桌面应用（`notify-send`、浏览器下载完成、电量低警告、截图完成）调用 Session D-Bus `org.freedesktop.Notifications.Notify(...)`。
2. `NotificationDaemon` 分配递增 `id: u32`，解析应用图标、标题、正文、紧急度（`Low` / `Normal` / `Critical`）与动作按钮列表（`actions`），推送 `AppEvent::NotificationReceived(item)`。
3. `AppStore` 写入 `notifications` 历史队列（超过 `100` 条自动淘汰最旧非置顶项）并递增 `unread_count`：
   - 若 `dnd_enabled == false`（或紧急度为 `Critical`）：驱动灵动岛进入 `IncomingToast` 横幅态展示 `4.0s`；
   - 若 `dnd_enabled == true` 且非 `Critical`：顶栏左侧时间旁仅点亮一枚克制的蓝色未读圆点，绝不弹窗打扰。
4. 用户在灵动岛横幅或 `NotifyCenterSurface` 中点击某条通知正文或动作按钮 → 派发 `AppCommand::InvokeNotificationAction` 回发 D-Bus `ActionInvoked(id, key)` 信号，若通知携带 `desktop-entry` 则同步在 `niri` 中查找并聚焦对应应用窗口。

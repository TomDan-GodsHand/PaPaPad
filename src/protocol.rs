//! 跨线程协议：后台 tokio → GTK 主线程用 `AppEvent`，GTK → 后台用 `AppCommand`。
//!
//! 完整词表见 docs/component-architecture.md §三；这里是 Phase 0 / Phase 1 使用的子集。

use crate::core::config::{StartMenuLayout, SurfaceMaterial};
use crate::core::state::{
    AppEntry, BatteryState, BluetoothState, FormFactor, ModePolicy, MprisAction, MprisTrackState,
    NiriState, NotificationEntry, ScreenOrientation, ThemeScheme, TrayItem, TrayMenuEntry,
    WifiState,
};

/// 底边横滑导航动作（由手势引擎发出，经主线程门控后转发给 niri）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchNavAction {
    FocusColumnLeft,
    FocusColumnRight,
}

/// fcitx5 双向桥推送的输入法焦点、当前语言标签与候选词状态。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct FcitxPanelState {
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub im_name: String,
    #[serde(default)]
    pub im_label: String,
    #[serde(default)]
    pub preedit: String,
    #[serde(default)]
    pub candidates: Vec<String>,
    #[serde(default)]
    pub cursor: i32,
    #[serde(default)]
    pub has_prev: bool,
    #[serde(default)]
    pub has_next: bool,
}

/// 后台发往 GTK 主线程的事件。
#[derive(Debug, Clone)]
pub enum AppEvent {
    // ── Phase 0：启动、心跳与样式热重载 ────────────────────────────────
    BackendReady {
        pid: u32,
    },
    Uptime {
        seconds: u64,
    },
    StatusReport {
        uptime_secs: u64,
    },
    StyleFileChanged,

    // ── Phase 1：双态、系统状态与方向 ──────────────────────────────────
    FormFactorChanged {
        form_factor: FormFactor,
        policy: ModePolicy,
    },
    BatteryUpdated(BatteryState),
    WifiUpdated(WifiState),
    BluetoothUpdated(BluetoothState),
    AudioChanged {
        volume_pct: u8,
        muted: bool,
        trigger_osd: bool,
    },
    BrightnessChanged {
        pct: u8,
        trigger_osd: bool,
    },
    AutoBrightnessChanged {
        enabled: bool,
        has_sensor: bool,
        lux: Option<f64>,
    },
    MprisUpdated(Option<MprisTrackState>),
    OrientationChanged {
        orientation: ScreenOrientation,
        rotation_locked: bool,
        sensor_claimed: bool,
    },
    /// awww 当前背景的明暗对比结果（true = 深色背景，顶栏用浅色文字）。
    WallpaperContrastChanged {
        light_text: bool,
    },
    /// niri 工作区/窗口镜像的完整快照。
    NiriStateChanged(NiriState),
    /// `.desktop` 扫描后的应用列表。
    AppsUpdated(Vec<AppEntry>),
    PinnedAppsChanged(Vec<String>),
    StartMenuLayoutChanged(StartMenuLayout),
    /// fcitx5 焦点桥转发的输入框焦点状态（Spike V2 / Phase 3 VKBD 来源）。
    TextInputFocusChanged {
        focused: bool,
    },
    /// fcitx5 实时输入法标签、preedit 与候选词更新（供原生软键盘显示）。
    FcitxStateChanged(FcitxPanelState),
    /// 后台 VkbdBridge 计算出的软键盘显隐状态。
    VkbdVisibilityChanged {
        visible: bool,
    },
    NotificationPosted(NotificationEntry),
    NotificationClosed {
        id: u32,
    },
    NotificationsCleared,
    DndChanged {
        enabled: bool,
    },
    TrayItemsChanged(Vec<TrayItem>),
    TrayMenuLoaded {
        key: String,
        bus_name: String,
        menu_path: String,
        items: Vec<TrayMenuEntry>,
    },
    FiveFingerPinch,
    DockEdgeSwipe,
    TouchNavigation(TouchNavAction),
    /// 显示器重新上电或系统从睡眠恢复：UI 层据此做表面自愈（如重新 present Dock）。
    DisplayResumed,
    TopEdgeDrag {
        progress: f64,
        left: bool,
    },
    TopEdgeDragEnd {
        open: bool,
        left: bool,
    },
    PowerMenuRequested,
    ToggleStartMenu,
    ShutdownSplash {
        action: &'static str,
    },
    ThemeChanged {
        scheme: ThemeScheme,
    },
    SurfaceMaterialChanged(SurfaceMaterial),
    AccentColorChanged(String),
    ShowBatteryPercentageChanged(bool),
    TrayHiddenIdsChanged(Vec<String>),
    TrayOrderChanged(Vec<String>),
    ClockFormatChanged(String),
    ConfigUpdated(Box<crate::core::config::Config>),

    // ── 降级与命令失败 ─────────────────────────────────────────────────
    SubsystemDegraded {
        module: &'static str,
        reason: String,
    },
    SubsystemRecovered {
        module: &'static str,
    },
    CommandFailed {
        command: &'static str,
        message: String,
    },
}

/// GTK 主线程发往后台的命令。
#[allow(dead_code)] // 部分变体由后续 Phase 的界面（滑块/控制中心）发出
#[derive(Debug, Clone)]
pub enum AppCommand {
    // Phase 0 · 探活与手动请求样式重载
    RequestStatus,
    ReloadStyle,

    // Phase 1 · 双态、方向与硬件调节
    SetModePolicy(ModePolicy),
    SetRotationLock { locked: bool },
    SetBrightness(u8),
    SetAutoBrightness { enabled: bool },
    SetVolume { pct: u8 },
    AdjustVolume { delta: i32 },
    ToggleMute,
    MprisControl(MprisAction),
    FocusWindow { id: u64 },
    CloseWindow { id: Option<u64> },
    MaximizeWindow { id: u64 },
    FullscreenWindow { id: u64 },
    FocusWorkspace { index: u8 },
    FocusColumnLeft,
    FocusColumnRight,
    MoveWindowToWorkspaceUp { id: u64 },
    MoveWindowToWorkspaceDown { id: u64 },
    ReorderWindowsInWorkspace {
        window_ids: Vec<u64>,
        target_column: usize,
        target_tile: Option<usize>,
    },
    MoveWindowsToWorkspace {
        window_ids: Vec<u64>,
        target_workspace_id: Option<u64>,
        target_column: Option<usize>,
    },
    ToggleOverview,
    LaunchApp { desktop_id: String },
    TogglePinApp { desktop_id: String },
    SetPinnedApps(Vec<String>),
    SetStartMenuLayout(StartMenuLayout),
    CloseNotification { id: u32 },
    InvokeNotificationAction { id: u32 },
    ClearNotifications,
    SetDnd { enabled: bool },
    SetWifiEnabled { enabled: bool },
    SetBluetoothEnabled { enabled: bool },
    SetPowerProfile { profile: String },
    ToggleVkbd,
    /// 用户点击软键盘上的收起键主动隐藏（带短暂宽限期防回弹）。
    VkbdHide,
    /// 通过 uinput 虚拟键盘发送按键事件（经 niri → fcitx5 原生管线）。
    VkbdKey {
        code: u16,
        shift: bool,
        ctrl: bool,
    },
    /// 通过 fcitx5 双向桥切换中/英输入法。
    VkbdToggleIm,
    /// 通过 fcitx5 双向桥点选候选词。
    VkbdSelectCandidate(usize),
    /// 通过 fcitx5 双向桥翻页候选词。
    VkbdPageCandidates { next: bool },
    /// 认证/密码框在平板模式需要输入：显式请求/收回软键盘（不依赖 fcitx 焦点桥）。
    SetAuthKeyboardVisible(bool),
    LockSession,
    Suspend,
    Hibernate,
    Logout,
    Reboot,
    PowerOff,
    SetThemeScheme(ThemeScheme),
    SetSurfaceMaterial(SurfaceMaterial),
    SetAccentColor(String),
    SetShowBatteryPercentage(bool),
    SetTrayHiddenIds(Vec<String>),
    SetTrayOrder(Vec<String>),
    SetClockFormat(String),
    ApplyConfig(Box<crate::core::config::Config>),
    TrayActivate {
        bus_name: String,
        object_path: String,
        x: i32,
        y: i32,
    },
    TrayContextMenu {
        bus_name: String,
        object_path: String,
        x: i32,
        y: i32,
    },
    RequestTrayMenu {
        key: String,
        bus_name: String,
        menu_path: String,
    },
    TrayMenuClick {
        bus_name: String,
        menu_path: String,
        item_id: i32,
    },
}

//! 全局状态与脏位定义。
//!
//! 线程模型见 docs/component-architecture.md：
//! - 后台 tokio 线程 → GTK 主线程：`async_channel::Sender<AppEvent>`
//! - GTK 主线程 → 后台 tokio 线程：`tokio::sync::mpsc::Sender<AppCommand>`

use std::collections::BTreeMap;

use bitflags::bitflags;
use serde::{Deserialize, Serialize};

/// 全局形态变量：桌面 / 平板，整个 Shell 共享同一份取值。
/// 后台 `FormFactorEngine` 是唯一 owner；GTK 侧只镜像用于渲染。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(dead_code)] // Tablet 由 Phase 1 的 FormFactorEngine 在运行时构造
pub enum FormFactor {
    #[default]
    Desktop,
    Tablet,
}

impl FormFactor {
    pub fn label(self) -> &'static str {
        match self {
            Self::Desktop => "桌面",
            Self::Tablet => "平板",
        }
    }

    /// 每个 Layer Shell surface 根容器挂载的形态类名。
    pub fn css_class(self) -> &'static str {
        match self {
            Self::Desktop => "mode-desktop",
            Self::Tablet => "mode-tablet",
        }
    }
}

/// 形态策略：自动识别或手动锁定。配置取值：`auto` / `desktop` / `tablet`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ModePolicy {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "desktop")]
    ForceDesktop,
    #[serde(rename = "tablet")]
    ForceTablet,
}

impl ModePolicy {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::ForceDesktop => "锁定桌面",
            Self::ForceTablet => "锁定平板",
        }
    }
}

/// 主题策略：自动 / 亮色 / 暗色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemeScheme {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "light")]
    Light,
    #[serde(rename = "dark")]
    Dark,
}

impl ThemeScheme {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::Light => "亮色",
            Self::Dark => "暗色",
        }
    }
}

/// 屏幕当前逻辑方向（由 OrientationEngine 持有并广播）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScreenOrientation {
    #[default]
    Normal,
    Rotate90,
    Rotate180,
    Rotate270,
}

impl ScreenOrientation {
    /// 把 iio-sensor-proxy 的 AccelerometerOrientation 字符串转成逻辑方向。
    pub fn from_iio(raw: &str) -> Option<Self> {
        match raw {
            "normal" => Some(Self::Normal),
            "bottom-up" => Some(Self::Rotate180),
            "left-up" => Some(Self::Rotate90),
            "right-up" => Some(Self::Rotate270),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatteryState {
    pub pct: u8,
    pub charging: bool,
    pub status: String,
    pub power_profile: String,
}

impl Default for BatteryState {
    fn default() -> Self {
        Self {
            pct: 0,
            charging: false,
            status: "Unknown".into(),
            power_profile: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WifiState {
    pub enabled: bool,
    pub connected_ssid: Option<String>,
    pub signal_pct: u8,
    pub wired_connected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BluetoothState {
    pub powered: bool,
    pub connected_devices: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AudioState {
    pub volume_pct: u8,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MprisTrackState {
    pub player_name: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
}

#[allow(dead_code)] // Phase 3 的控制中心/灵动岛卡片会构造这些动作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MprisAction {
    PlayPause,
    Next,
    Previous,
}

/// niri 当前工作区（Dock 指示用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NiriWorkspace {
    pub id: u64,
    pub idx: u8,
    pub name: Option<String>,
    pub is_focused: bool,
}

/// niri 窗口的最小镜像（Dock 用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NiriWindow {
    pub id: u64,
    pub title: String,
    pub app_id: String,
    pub workspace_id: Option<u64>,
    pub is_focused: bool,
    pub is_maximized: bool,
    pub pos_in_layout: Option<(usize, usize)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NiriState {
    pub workspaces: Vec<NiriWorkspace>,
    pub windows: Vec<NiriWindow>,
}

/// `.desktop` 扫描结果（开始菜单用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    pub desktop_id: String,
    pub name: String,
    pub exec: String,
    pub icon: Option<String>,
    pub startup_wm_class: Option<String>,
}

/// 一条桌面通知（Phase 4 原生通知服务 / 通知中心共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationEntry {
    pub id: u32,
    pub app_name: String,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub time: String,
    pub desktop_entry: Option<String>,
    pub has_default_action: bool,
}

/// 一条系统托盘项（org.kde.StatusNotifierItem 镜像）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayItem {
    pub key: String,
    pub bus_name: String,
    pub object_path: String,
    pub id: String,
    pub title: String,
    pub status: String,
    pub icon_name: String,
    pub icon_theme_path: String,
    /// 已从网络字节序 ARGB32 转换为 RGBA8 的图标像素数据。
    pub icon_pixmap: Option<(i32, i32, Vec<u8>)>,
    pub menu_path: Option<String>,
}

/// 一条 `com.canonical.dbusmenu` 菜单项（支持递归子菜单）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuEntry {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub is_separator: bool,
    pub toggle_type: String,
    pub toggle_state: i32,
    pub children: Vec<TrayMenuEntry>,
}

bitflags! {
    /// UI 侧按需同步的脏位。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct DirtyFlags: u32 {
        const FORM_FACTOR = 1 << 0;
        const THEME = 1 << 1;
        const CLOCK = 1 << 2;
        const NIRI_WINDOWS = 1 << 4;
        const NETWORK = 1 << 5;
        const BLUETOOTH = 1 << 6;
        const POWER = 1 << 7;
        const AUDIO_MPRIS = 1 << 8;
        const BRIGHTNESS = 1 << 9;
        const ORIENTATION = 1 << 10;
        const NOTIFICATIONS = 1 << 11;
        const APPS = 1 << 12;
        const OVERLAY = 1 << 13;
        const RUNTIME = 1 << 14;
        const TRAY = 1 << 15;
    }
}

/// GTK 主线程持有的状态快照。
#[derive(Debug, Clone)]
pub struct AppState {
    pub mode_policy: ModePolicy,
    pub form_factor: FormFactor,
    #[allow(dead_code)] // 主题切换（Phase 3 控制中心）会读取；Phase 1 依据 config 初始化主题类
    pub theme_scheme: ThemeScheme,
    pub backend_ready: bool,
    pub uptime_secs: u64,
    pub battery: BatteryState,
    pub wifi: WifiState,
    pub bluetooth: BluetoothState,
    pub audio: AudioState,
    pub brightness_pct: u8,
    pub auto_brightness: bool,
    pub has_ambient_light_sensor: bool,
    pub ambient_lux: Option<f64>,
    pub mpris: Option<MprisTrackState>,
    pub orientation: ScreenOrientation,
    pub rotation_locked: bool,
    pub degraded: BTreeMap<String, String>,
    /// 顶栏文字是否应使用浅色（true = 白字，适合深色背景）。
    pub use_light_text: bool,
    pub niri: NiriState,
    pub apps: Vec<AppEntry>,
    pub notifications: Vec<NotificationEntry>,
    pub dnd: bool,
    pub tray_items: Vec<TrayItem>,
}

impl AppState {
    pub fn new(mode_policy: ModePolicy, theme_scheme: ThemeScheme) -> Self {
        Self {
            mode_policy,
            form_factor: FormFactor::Desktop,
            theme_scheme,
            backend_ready: false,
            uptime_secs: 0,
            battery: BatteryState::default(),
            wifi: WifiState::default(),
            bluetooth: BluetoothState::default(),
            audio: AudioState::default(),
            brightness_pct: 0,
            auto_brightness: false,
            has_ambient_light_sensor: false,
            ambient_lux: None,
            mpris: None,
            orientation: ScreenOrientation::Normal,
            rotation_locked: false,
            degraded: BTreeMap::new(),
            use_light_text: true,
            niri: NiriState::default(),
            apps: Vec::new(),
            notifications: Vec::new(),
            dnd: false,
            tray_items: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_factor_labels_and_css_classes() {
        assert_eq!(FormFactor::Desktop.label(), "桌面");
        assert_eq!(FormFactor::Tablet.label(), "平板");
        assert_eq!(FormFactor::Desktop.css_class(), "mode-desktop");
        assert_eq!(FormFactor::Tablet.css_class(), "mode-tablet");
    }

    #[test]
    fn initial_state_defaults_to_desktop() {
        let state = AppState::new(ModePolicy::Auto, ThemeScheme::Auto);
        assert_eq!(state.form_factor, FormFactor::Desktop);
        assert!(!state.backend_ready);
        assert_eq!(state.uptime_secs, 0);
        assert!(state.mpris.is_none());
        assert!(state.degraded.is_empty());
        assert!(state.use_light_text);
        assert_eq!(state.orientation, ScreenOrientation::Normal);
    }

    #[test]
    fn dirty_flags_are_distinct() {
        let combined = DirtyFlags::FORM_FACTOR | DirtyFlags::THEME | DirtyFlags::RUNTIME;
        assert!(combined.contains(DirtyFlags::FORM_FACTOR));
        assert!(!combined.contains(DirtyFlags::CLOCK));
    }

    #[test]
    fn iio_orientation_mapping() {
        assert_eq!(
            ScreenOrientation::from_iio("normal"),
            Some(ScreenOrientation::Normal)
        );
        assert_eq!(
            ScreenOrientation::from_iio("bottom-up"),
            Some(ScreenOrientation::Rotate180)
        );
        assert_eq!(
            ScreenOrientation::from_iio("left-up"),
            Some(ScreenOrientation::Rotate90)
        );
        assert_eq!(
            ScreenOrientation::from_iio("right-up"),
            Some(ScreenOrientation::Rotate270)
        );
        assert_eq!(ScreenOrientation::from_iio("undefined"), None);
    }
}

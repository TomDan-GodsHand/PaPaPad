//! `~/.config/papapad/config.toml` 的读取、默认值与路径解析。
//!
//! Phase 0 读取全部字段；[mode]、[dock]、[vkbd]、[wallpaper] 等
//! 供后续 Phase 直接使用（见 docs/design.md §五.3）。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::core::state::{ModePolicy, ThemeScheme};

/// 全部配置；缺省字段自动取 `Default`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    pub mode: ModeConfig,
    pub theme: ThemeConfig,
    pub topbar: TopbarConfig,
    pub dock: DockConfig,
    pub gestures: GesturesConfig,
    pub vkbd: VkbdConfig,
    pub idle: IdleConfig,
    pub wallpaper: WallpaperConfig,
}

impl Config {
    pub fn load_from(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("读取配置失败：{}", path.display()))?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self> {
        toml::from_str(text).context("解析 TOML 配置失败")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModeConfig {
    pub policy: ModePolicy,
    pub desktop_restore_landscape: bool,
}

impl Default for ModeConfig {
    fn default() -> Self {
        Self {
            policy: ModePolicy::Auto,
            desktop_restore_landscape: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    pub scheme: ThemeScheme,
    pub material: SurfaceMaterial,
    pub accent: String,
    pub css_hot_reload: bool,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            scheme: ThemeScheme::Auto,
            material: SurfaceMaterial::LiquidGlass,
            accent: "#EB762A".into(),
            css_hot_reload: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceMaterial {
    #[default]
    LiquidGlass,
    Mica,
}

impl SurfaceMaterial {
    pub fn css_class(self) -> &'static str {
        match self {
            Self::LiquidGlass => "material-glass",
            Self::Mica => "material-mica",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TopbarConfig {
    pub desktop_height: u32,
    pub tablet_height: u32,
    pub dynamic_island: bool,
    pub island_idle_hidden: bool,
    pub show_battery_percentage: bool,
    pub tray_hidden_ids: Vec<String>,
}

impl Default for TopbarConfig {
    fn default() -> Self {
        Self {
            desktop_height: 30,
            tablet_height: 34,
            dynamic_island: true,
            island_idle_hidden: false,
            show_battery_percentage: true,
            tray_hidden_ids: vec!["nm-applet".into(), "blueman".into()],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockConfig {
    pub position: DockPosition,
    pub window_scope: WindowScope,
    pub start_menu_layout: StartMenuLayout,
    pub pinned_apps: Vec<String>,
    pub tablet_edge_threshold_px: u32,
}

impl Default for DockConfig {
    fn default() -> Self {
        Self {
            position: DockPosition::Bottom,
            window_scope: WindowScope::CurrentWorkspace,
            start_menu_layout: StartMenuLayout::Column,
            pinned_apps: vec![
                "firefox.desktop".into(),
                "com.mitchellh.ghostty.desktop".into(),
                "org.gnome.Nautilus.desktop".into(),
                "com.github.flxzt.rnote.desktop".into(),
            ],
            tablet_edge_threshold_px: 16,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartMenuLayout {
    #[default]
    Column,
    Fullscreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockPosition {
    #[default]
    Bottom,
    Left,
    Right,
    Top,
}

impl DockPosition {
    pub fn label(self) -> &'static str {
        match self {
            Self::Bottom => "底部",
            Self::Left => "左侧",
            Self::Right => "右侧",
            Self::Top => "顶部",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowScope {
    #[default]
    CurrentWorkspace,
    AllWorkspaces,
}

impl WindowScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::CurrentWorkspace => "当前工作区",
            Self::AllWorkspaces => "全部工作区",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GesturesConfig {
    pub enable_five_finger_overview: bool,
    pub enable_edge_swipe_dock: bool,
}

impl Default for GesturesConfig {
    fn default() -> Self {
        Self {
            enable_five_finger_overview: true,
            enable_edge_swipe_dock: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VkbdConfig {
    pub auto_popup_in_tablet: bool,
    pub landscape_height: u32,
    pub portrait_height: u32,
}

impl Default for VkbdConfig {
    fn default() -> Self {
        Self {
            auto_popup_in_tablet: true,
            landscape_height: 280,
            portrait_height: 340,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IdleConfig {
    pub lock_after_secs: u64,
    pub display_off_after_secs: u64,
    /// 空闲后进入 Modern Standby（Linux s2idle suspend）的秒数；0 = 关闭。
    pub sleep_after_secs: u64,
    /// 进入 Modern Standby 后，再经过多少秒转 hibernate（Windows 的 Hibernate after 语义）；
    /// 0 = 不自动转休眠。需要系统已配置可恢复的 swap/resume，并同步 systemd HibernateDelaySec。
    pub hibernate_after_secs: u64,
}

impl Default for IdleConfig {
    fn default() -> Self {
        Self {
            lock_after_secs: 300,
            display_off_after_secs: 480,
            sleep_after_secs: 900,
            hibernate_after_secs: 1800,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WallpaperConfig {
    pub enabled: bool,
    pub light: String,
    pub dark: String,
    pub transition: String,
}

impl Default for WallpaperConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            light: String::new(),
            dark: String::new(),
            transition: "fade".into(),
        }
    }
}

/// `$XDG_CONFIG_HOME/papapad`，未设置时退回 `~/.config/papapad`。
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("papapad");
        }
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".config").join("papapad")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

/// 默认样式入口：编译时仓库里的 `style/main.css`，可用 `PAPAPAD_STYLE` 或 `PAPAPAD_STYLE_DIR` 覆盖。
pub fn style_path() -> PathBuf {
    if let Some(custom) = std::env::var_os("PAPAPAD_STYLE") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    if let Some(dir) = std::env::var_os("PAPAPAD_STYLE_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("main.css");
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("style")
        .join("main.css")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_config_matches_defaults() {
        let parsed = Config::parse(include_str!("../../config/config.example.toml"))
            .expect("config.example.toml 必须是合法 TOML");
        assert_eq!(parsed, Config::default());
    }

    #[test]
    fn partial_config_inherits_defaults() {
        let parsed = Config::parse("[dock]\nposition = \"left\"\n").unwrap();
        assert_eq!(parsed.dock.position, DockPosition::Left);
        assert_eq!(parsed.dock.tablet_edge_threshold_px, 16);
        assert_eq!(parsed.theme.scheme, ThemeScheme::Auto);
        assert_eq!(parsed.vkbd.portrait_height, 340);
        assert_eq!(parsed.wallpaper.transition, "fade");
    }

    #[test]
    fn design_policy_values_are_accepted() {
        for (text, expected) in [
            ("auto", ModePolicy::Auto),
            ("desktop", ModePolicy::ForceDesktop),
            ("tablet", ModePolicy::ForceTablet),
        ] {
            let parsed = Config::parse(&format!("[mode]\npolicy = \"{text}\"\n")).unwrap();
            assert_eq!(parsed.mode.policy, expected);
        }
    }

    #[test]
    fn invalid_policy_is_rejected() {
        assert!(Config::parse("[mode]\npolicy = \"detached\"\n").is_err());
    }

    #[test]
    fn new_phase_fields_parse() {
        let parsed = Config::parse(
            "[topbar]\nisland_idle_hidden = true\n[wallpaper]\nenabled = true\nlight = \"/tmp/l.png\"\n",
        )
        .unwrap();
        assert!(parsed.topbar.island_idle_hidden);
        assert!(parsed.wallpaper.enabled);
        assert_eq!(parsed.wallpaper.light, "/tmp/l.png");
        assert_eq!(parsed.wallpaper.dark, "");
    }
}

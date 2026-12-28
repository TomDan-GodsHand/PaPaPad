//! `~/.config/papapad/config.toml` 的读取、默认值与路径解析。
//!
//! Phase 0 读取全部字段；[mode]、[dock]、[vkbd]、[wallpaper] 等
//! 供后续 Phase 直接使用（见 docs/design.md §五.3）。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer, Serialize};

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
    pub brightness: BrightnessConfig,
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
            material: SurfaceMaterial::Mica,
            accent: "#0078D4".into(),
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

pub const DEFAULT_CLOCK_FORMAT: &str = "M月d日 EEE HH:mm";

pub const CLOCK_FORMAT_PRESETS: &[(&str, &str)] = &[
    ("默认（12月22日 周二 12:28）", "M月d日 EEE HH:mm"),
    ("极简时间（12:28）", "HH:mm"),
    ("带秒时间（12:28:36）", "HH:mm:ss"),
    ("短日期 + 时间（12/22 12:28）", "MM/dd HH:mm"),
    ("完整日期 + 时间（2026-12-22 12:28）", "yyyy-MM-dd HH:mm"),
    ("紧凑年月日（261222 12:28）", "yyMMdd HH:mm"),
];

pub fn format_clock<Tz: chrono::TimeZone>(pattern: &str, now: &chrono::DateTime<Tz>) -> String {
    use chrono::{Datelike, Timelike};
    let effective = if pattern.trim().is_empty() {
        DEFAULT_CLOCK_FORMAT
    } else {
        pattern
    };
    let weekday = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"]
        [now.weekday().num_days_from_monday() as usize];
    let hour24 = now.hour();
    let hour12 = match hour24 % 12 {
        0 => 12,
        h => h,
    };
    let ampm = if hour24 < 12 { "上午" } else { "下午" };
    let mut out = String::with_capacity(effective.len() + 12);
    let mut rest = effective;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("yyyy") {
            out.push_str(&format!("{:04}", now.year()));
            rest = after;
        } else if let Some(after) = rest.strip_prefix("yy") {
            out.push_str(&format!("{:02}", now.year().rem_euclid(100)));
            rest = after;
        } else if let Some(after) = rest.strip_prefix("MM") {
            out.push_str(&format!("{:02}", now.month()));
            rest = after;
        } else if let Some(after) = rest.strip_prefix('M') {
            out.push_str(&now.month().to_string());
            rest = after;
        } else if let Some(after) = rest.strip_prefix("dd") {
            out.push_str(&format!("{:02}", now.day()));
            rest = after;
        } else if let Some(after) = rest.strip_prefix('d') {
            out.push_str(&now.day().to_string());
            rest = after;
        } else if let Some(after) = rest.strip_prefix("EEE") {
            out.push_str(weekday);
            rest = after;
        } else if let Some(after) = rest.strip_prefix('E') {
            out.push_str(weekday);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("HH") {
            out.push_str(&format!("{hour24:02}"));
            rest = after;
        } else if let Some(after) = rest.strip_prefix('H') {
            out.push_str(&hour24.to_string());
            rest = after;
        } else if let Some(after) = rest.strip_prefix("hh") {
            out.push_str(&format!("{hour12:02}"));
            rest = after;
        } else if let Some(after) = rest.strip_prefix('h') {
            out.push_str(&hour12.to_string());
            rest = after;
        } else if let Some(after) = rest.strip_prefix("mm") {
            out.push_str(&format!("{:02}", now.minute()));
            rest = after;
        } else if let Some(after) = rest.strip_prefix("ss") {
            out.push_str(&format!("{:02}", now.second()));
            rest = after;
        } else if let Some(after) = rest.strip_prefix('a') {
            out.push_str(ampm);
            rest = after;
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TopbarConfig {
    pub desktop_height: u32,
    pub tablet_height: u32,
    pub show_battery_percentage: bool,
    pub tray_hidden_ids: Vec<String>,
    pub tray_order: Vec<String>,
    pub clock_format: String,
}

impl Default for TopbarConfig {
    fn default() -> Self {
        Self {
            desktop_height: 30,
            tablet_height: 34,
            show_battery_percentage: true,
            tray_hidden_ids: vec!["nm-applet".into(), "blueman".into()],
            tray_order: Vec::new(),
            clock_format: DEFAULT_CLOCK_FORMAT.into(),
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
    pub enable_bottom_edge_window_swipe: bool,
    pub natural_direction: bool,
}

impl Default for GesturesConfig {
    fn default() -> Self {
        Self {
            enable_five_finger_overview: true,
            enable_edge_swipe_dock: true,
            enable_bottom_edge_window_swipe: true,
            natural_direction: true,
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
pub struct BrightnessConfig {
    pub auto_enabled: bool,
    pub min_pct: u8,
    pub max_pct: u8,
    pub hysteresis_pct: u8,
    pub step_interval_ms: u64,
}

impl Default for BrightnessConfig {
    fn default() -> Self {
        Self {
            auto_enabled: true,
            min_pct: 12,
            max_pct: 100,
            hysteresis_pct: 3,
            step_interval_ms: 40,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IdleProfile {
    pub lock_after_secs: u64,
    pub display_off_after_secs: u64,
    /// 空闲后进入 Modern Standby（Linux s2idle suspend）的秒数；0 = 关闭。
    pub sleep_after_secs: u64,
    /// 进入 Modern Standby 后，再经过多少秒转 hibernate（Windows 的 Hibernate after 语义）；
    /// 0 = 不自动转休眠。需要系统已配置可恢复的 swap/resume，并同步 systemd HibernateDelaySec。
    pub hibernate_after_secs: u64,
}

impl Default for IdleProfile {
    fn default() -> Self {
        Self {
            lock_after_secs: 300,
            display_off_after_secs: 480,
            // 通电默认只锁屏息屏，不自动睡眠/休眠，方便长时间运行任务。
            sleep_after_secs: 0,
            hibernate_after_secs: 0,
        }
    }
}

impl IdleProfile {
    /// 不通电时的保续航默认值：更快锁屏/息屏/睡眠，睡眠后按 Hibernate after 转休眠。
    fn battery_default() -> Self {
        Self {
            lock_after_secs: 180,
            display_off_after_secs: 300,
            sleep_after_secs: 600,
            hibernate_after_secs: 1800,
        }
    }

    /// 归一化为合法时间链：息屏 ≥ 锁定；睡眠为 0 或 ≥ 息屏；未启用睡眠时休眠为 0。
    pub fn normalized(&self) -> Self {
        let lock = self.lock_after_secs.max(1);
        let off = self.display_off_after_secs.max(lock);
        let sleep = if self.sleep_after_secs > 0 {
            self.sleep_after_secs.max(off)
        } else {
            0
        };
        let hibernate = if sleep > 0 {
            self.hibernate_after_secs
        } else {
            0
        };
        Self {
            lock_after_secs: lock,
            display_off_after_secs: off,
            sleep_after_secs: sleep,
            hibernate_after_secs: hibernate,
        }
    }
}

/// 空闲锁屏与电源超时：通电（`ac`）与不通电（`battery`）各一套策略。
///
/// 兼容旧版扁平字段 `[idle] lock_after_secs = ...`：未出现新字段时，旧值同时
/// 迁移到 `ac` 和 `battery`（缺失字段按旧默认值 300/480/900/1800 补齐），
/// 因此升级后行为保持不变；新配置请使用 `[idle.ac]` / `[idle.battery]`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IdleConfig {
    pub ac: IdleProfile,
    pub battery: IdleProfile,
}

impl Default for IdleConfig {
    fn default() -> Self {
        Self {
            ac: IdleProfile::default(),
            battery: IdleProfile::battery_default(),
        }
    }
}

impl IdleConfig {
    /// 当前供电状态下生效的空闲策略。
    pub fn profile(&self, external_power: bool) -> &IdleProfile {
        if external_power {
            &self.ac
        } else {
            &self.battery
        }
    }
}

/// 旧版扁平 `[idle]` 的缺省值（升级迁移时保持原语义）。
fn legacy_idle_profile() -> IdleProfile {
    IdleProfile {
        lock_after_secs: 300,
        display_off_after_secs: 480,
        sleep_after_secs: 900,
        hibernate_after_secs: 1800,
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct IdleProfileDe {
    lock_after_secs: Option<u64>,
    display_off_after_secs: Option<u64>,
    sleep_after_secs: Option<u64>,
    hibernate_after_secs: Option<u64>,
}

impl IdleProfileDe {
    /// 缺失字段按给定 base 补齐（ac 用通电默认，battery 用电池默认）。
    fn resolve(&self, base: &IdleProfile) -> IdleProfile {
        IdleProfile {
            lock_after_secs: self.lock_after_secs.unwrap_or(base.lock_after_secs),
            display_off_after_secs: self
                .display_off_after_secs
                .unwrap_or(base.display_off_after_secs),
            sleep_after_secs: self.sleep_after_secs.unwrap_or(base.sleep_after_secs),
            hibernate_after_secs: self
                .hibernate_after_secs
                .unwrap_or(base.hibernate_after_secs),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct IdleConfigDe {
    ac: Option<IdleProfileDe>,
    battery: Option<IdleProfileDe>,
    lock_after_secs: Option<u64>,
    display_off_after_secs: Option<u64>,
    sleep_after_secs: Option<u64>,
    hibernate_after_secs: Option<u64>,
}

impl<'de> Deserialize<'de> for IdleConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let de = IdleConfigDe::deserialize(deserializer)?;
        let has_flat = de.lock_after_secs.is_some()
            || de.display_off_after_secs.is_some()
            || de.sleep_after_secs.is_some()
            || de.hibernate_after_secs.is_some();
        let legacy = has_flat.then(|| {
            let fallback = legacy_idle_profile();
            IdleProfile {
                lock_after_secs: de.lock_after_secs.unwrap_or(fallback.lock_after_secs),
                display_off_after_secs: de
                    .display_off_after_secs
                    .unwrap_or(fallback.display_off_after_secs),
                sleep_after_secs: de.sleep_after_secs.unwrap_or(fallback.sleep_after_secs),
                hibernate_after_secs: de
                    .hibernate_after_secs
                    .unwrap_or(fallback.hibernate_after_secs),
            }
        });
        let ac = de
            .ac
            .map(|profile| profile.resolve(&IdleProfile::default()))
            .or_else(|| legacy.clone())
            .unwrap_or_default()
            .normalized();
        let battery = de
            .battery
            .map(|profile| profile.resolve(&IdleProfile::battery_default()))
            .or(legacy)
            .unwrap_or_else(IdleProfile::battery_default)
            .normalized();
        Ok(Self { ac, battery })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WallpaperConfig {
    pub enabled: bool,
    pub light: String,
    pub dark: String,
    pub transition: String,
    pub resize: String,
}

impl Default for WallpaperConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            light: String::new(),
            dark: String::new(),
            transition: "fade".into(),
            resize: "crop".into(),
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
            "[topbar]\nshow_battery_percentage = false\n[wallpaper]\nenabled = true\nlight = \"/tmp/l.png\"\n",
        )
        .unwrap();
        assert!(!parsed.topbar.show_battery_percentage);
        assert!(parsed.wallpaper.enabled);
        assert_eq!(parsed.wallpaper.light, "/tmp/l.png");
        assert_eq!(parsed.wallpaper.dark, "");
    }

    #[test]
    fn format_clock_supports_presets_and_custom_patterns() {
        use chrono::TimeZone;
        let dt = chrono::FixedOffset::east_opt(8 * 3600)
            .unwrap()
            .with_ymd_and_hms(2026, 12, 22, 14, 5, 9)
            .unwrap();
        assert_eq!(format_clock("", &dt), "12月22日 周二 14:05");
        assert_eq!(format_clock("HH:mm", &dt), "14:05");
        assert_eq!(format_clock("HH:mm:ss", &dt), "14:05:09");
        assert_eq!(format_clock("yyyy-MM-dd HH:mm", &dt), "2026-12-22 14:05");
        assert_eq!(format_clock("yyMMdd HH:mm", &dt), "261222 14:05");
        assert_eq!(format_clock("a hh:mm EEE", &dt), "下午 02:05 周二");
    }

    #[test]
    fn brightness_config_parses_and_inherits_defaults() {
        let parsed = Config::parse("[brightness]\nauto_enabled = false\nmin_pct = 20\n").unwrap();
        assert!(!parsed.brightness.auto_enabled);
        assert_eq!(parsed.brightness.min_pct, 20);
        assert_eq!(parsed.brightness.max_pct, 100);
        assert_eq!(parsed.brightness.hysteresis_pct, 3);
        assert_eq!(parsed.brightness.step_interval_ms, 40);
    }

    #[test]
    fn idle_defaults_split_ac_and_battery() {
        let cfg = IdleConfig::default();
        assert_eq!(
            cfg.ac,
            IdleProfile {
                lock_after_secs: 300,
                display_off_after_secs: 480,
                sleep_after_secs: 0,
                hibernate_after_secs: 0,
            }
        );
        assert_eq!(
            cfg.battery,
            IdleProfile {
                lock_after_secs: 180,
                display_off_after_secs: 300,
                sleep_after_secs: 600,
                hibernate_after_secs: 1800,
            }
        );
        assert_eq!(cfg.profile(true), &cfg.ac);
        assert_eq!(cfg.profile(false), &cfg.battery);
    }

    #[test]
    fn legacy_flat_idle_fields_migrate_to_both_profiles() {
        let parsed =
            Config::parse("[idle]\nlock_after_secs = 111\nsleep_after_secs = 0\n").unwrap();
        // 旧配置缺失字段按旧默认值补齐，并同时迁移到通电/电池两套策略。
        for profile in [&parsed.idle.ac, &parsed.idle.battery] {
            assert_eq!(profile.lock_after_secs, 111);
            assert_eq!(profile.display_off_after_secs, 480);
            assert_eq!(profile.sleep_after_secs, 0);
            // 未启用睡眠时归一化掉休眠延迟。
            assert_eq!(profile.hibernate_after_secs, 0);
        }
    }

    #[test]
    fn idle_ac_and_battery_profiles_parse_independently() {
        let parsed = Config::parse(
            "[idle.ac]\nlock_after_secs = 60\ndisplay_off_after_secs = 120\nsleep_after_secs = 0\nhibernate_after_secs = 600\n\
             [idle.battery]\nlock_after_secs = 30\nsleep_after_secs = 300\n",
        )
        .unwrap();
        assert_eq!(
            parsed.idle.ac,
            IdleProfile {
                lock_after_secs: 60,
                display_off_after_secs: 120,
                sleep_after_secs: 0,
                hibernate_after_secs: 0,
            }
        );
        assert_eq!(
            parsed.idle.battery,
            IdleProfile {
                lock_after_secs: 30,
                display_off_after_secs: 300,
                sleep_after_secs: 300,
                hibernate_after_secs: 1800,
            }
        );
    }

    #[test]
    fn idle_profile_normalization_enforces_ordering() {
        let normalized = IdleProfile {
            lock_after_secs: 300,
            display_off_after_secs: 100,
            sleep_after_secs: 200,
            hibernate_after_secs: 600,
        }
        .normalized();
        assert_eq!(
            normalized,
            IdleProfile {
                lock_after_secs: 300,
                display_off_after_secs: 300,
                sleep_after_secs: 300,
                hibernate_after_secs: 600,
            }
        );
        let no_sleep = IdleProfile {
            lock_after_secs: 1,
            display_off_after_secs: 2,
            sleep_after_secs: 0,
            hibernate_after_secs: 999,
        }
        .normalized();
        assert_eq!(no_sleep.hibernate_after_secs, 0);
    }

    #[test]
    fn idle_config_serialization_roundtrips() {
        let text = toml::to_string_pretty(&Config::default()).unwrap();
        let reparsed = Config::parse(&text).unwrap();
        assert_eq!(reparsed, Config::default());
        assert!(text.contains("[idle.ac]"));
        assert!(text.contains("[idle.battery]"));
    }

    #[test]
    fn gestures_config_defaults_and_partial_toml() {
        let defaults = GesturesConfig::default();
        assert!(defaults.enable_five_finger_overview);
        assert!(defaults.enable_edge_swipe_dock);
        assert!(defaults.enable_bottom_edge_window_swipe);
        assert!(defaults.natural_direction);

        let partial = r#"
[gestures]
enable_five_finger_overview = false
"#;
        let parsed = Config::parse(partial).expect("partial gestures config should parse");
        assert!(!parsed.gestures.enable_five_finger_overview);
        assert!(parsed.gestures.enable_edge_swipe_dock);
        assert!(parsed.gestures.enable_bottom_edge_window_swipe);
        assert!(parsed.gestures.natural_direction);
    }
}

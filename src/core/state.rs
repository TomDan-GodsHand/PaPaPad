//! 全局状态与脏位定义。
//!
//! 线程模型见 docs/component-architecture.md：
//! - 后台 tokio 线程 → GTK 主线程：`async_channel::Sender<AppEvent>`
//! - GTK 主线程 → 后台 tokio 线程：`tokio::sync::mpsc::Sender<AppCommand>`

use bitflags::bitflags;
use serde::{Deserialize, Serialize};

/// 全局形态变量：桌面 / 平板，整个 Shell 共享同一份取值。
/// 后台 `FormFactorEngine` 是唯一 owner；GTK 侧只镜像用于渲染。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(dead_code)] // Phase 0 只镜像桌面；Tablet 由 Phase 1 的 FormFactorEngine 构造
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
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::Light => "亮色",
            Self::Dark => "暗色",
        }
    }
}

bitflags! {
    /// UI 侧按需同步的脏位。Phase 0 只用 `RUNTIME` / `FORM_FACTOR` / `THEME`，
    /// 其余位为后续 Phase 预留，保持与 component-architecture 的命名一致。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct DirtyFlags: u32 {
        const FORM_FACTOR = 1 << 0;
        const THEME = 1 << 1;
        const CLOCK = 1 << 2;
        const ISLAND = 1 << 3;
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
    }
}

/// GTK 主线程持有的状态快照。
#[derive(Debug, Clone)]
pub struct AppState {
    pub mode_policy: ModePolicy,
    pub form_factor: FormFactor,
    pub theme_scheme: ThemeScheme,
    pub backend_ready: bool,
    pub uptime_secs: u64,
}

impl AppState {
    pub fn new(mode_policy: ModePolicy, theme_scheme: ThemeScheme) -> Self {
        Self {
            mode_policy,
            form_factor: FormFactor::Desktop,
            theme_scheme,
            backend_ready: false,
            uptime_secs: 0,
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
    }

    #[test]
    fn dirty_flags_are_distinct() {
        let combined = DirtyFlags::FORM_FACTOR | DirtyFlags::THEME | DirtyFlags::RUNTIME;
        assert!(combined.contains(DirtyFlags::FORM_FACTOR));
        assert!(!combined.contains(DirtyFlags::CLOCK));
    }
}

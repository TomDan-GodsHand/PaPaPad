//! CSS 加载与热重载，以及图层根容器使用的主题类解析。
//!
//! - 主线程：持有当前 `CssProvider`；重载时先加载候选 provider，确认没有解析错误后才替换。
//! - 监听线程：`notify` 监听样式文件所在目录，把变化通过 `AppEvent::StyleFileChanged` 发给主线程。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::{Context, Result};
use async_channel::Sender;
use gtk4 as gtk;
use gtk4::prelude::*;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tracing::{info, warn};

use crate::core::state::ThemeScheme;
use crate::protocol::AppEvent;

const CSS_PRIORITY: u32 = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1;

/// 样式管理器（只在 GTK 主线程使用）。
pub struct ThemeManager {
    path: PathBuf,
    provider: gtk::CssProvider,
    reloads: u64,
}

impl ThemeManager {
    /// 加载初始样式并挂到默认显示上。
    pub fn new(display: &gtk::gdk::Display, path: PathBuf) -> Self {
        let provider = gtk::CssProvider::new();
        if let Err(error) = load_into(&provider, &path) {
            warn!(path = %path.display(), %error, "初始样式加载失败，等待重载");
        } else {
            info!(path = %path.display(), "初始样式已加载");
        }
        gtk::style_context_add_provider_for_display(display, &provider, CSS_PRIORITY);
        Self {
            path,
            provider,
            reloads: 0,
        }
    }

    /// 重新读取 CSS；解析出错时保留旧 provider，不让界面掉回无样式状态。
    pub fn reload(&mut self, display: &gtk::gdk::Display) -> std::result::Result<u64, String> {
        let candidate = gtk::CssProvider::new();
        if let Err(error) = load_into(&candidate, &self.path) {
            warn!(path = %self.path.display(), %error, "CSS 解析失败，保留上一版样式");
            return Err(error);
        }
        gtk::style_context_add_provider_for_display(display, &candidate, CSS_PRIORITY);
        gtk::style_context_remove_provider_for_display(display, &self.provider);
        self.provider = candidate;
        self.reloads += 1;
        info!(path = %self.path.display(), reloads = self.reloads, "CSS 热重载完成");
        Ok(self.reloads)
    }
}

/// 加载 CSS 到 provider；解析错误通过 `parsing-error` 信号同步上报。
fn load_into(provider: &gtk::CssProvider, path: &Path) -> std::result::Result<(), String> {
    if !path.exists() {
        return Err(format!("样式文件不存在：{}", path.display()));
    }
    let last_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let error_slot = Rc::clone(&last_error);
    provider.connect_parsing_error(move |_provider, _section, error| {
        let message = error.to_string();
        warn!(%message, "style/main.css 解析错误");
        *error_slot.borrow_mut() = Some(message);
    });
    provider.load_from_path(path);
    match last_error.borrow_mut().take() {
        Some(message) => Err(message),
        None => Ok(()),
    }
}

/// 监听样式文件所在目录；返回的 watcher 必须一直存活，否则监听会停止。
pub fn watch_style(path: &Path, events: Sender<AppEvent>) -> Result<RecommendedWatcher> {
    let directory = path
        .parent()
        .with_context(|| format!("样式路径没有父目录：{}", path.display()))?
        .to_path_buf();
    let file_name = path.file_name().map(|name| name.to_os_string());

    let mut watcher =
        notify::recommended_watcher(move |result: notify::Result<notify::Event>| match result {
            Ok(event) => {
                if matches!(event.kind, EventKind::Access(_)) {
                    return;
                }
                let touches_style = match &file_name {
                    Some(name) => event
                        .paths
                        .iter()
                        .any(|changed| changed.file_name() == Some(name.as_os_str())),
                    None => true,
                };
                if touches_style && events.try_send(AppEvent::StyleFileChanged).is_err() {
                    warn!("样式变化事件发送失败：UI 事件循环可能已退出");
                }
            }
            Err(error) => warn!(%error, "样式文件监听出错"),
        })
        .context("创建文件监听器失败")?;

    watcher
        .watch(&directory, RecursiveMode::NonRecursive)
        .with_context(|| format!("监听目录失败：{}", directory.display()))?;
    Ok(watcher)
}

/// 解析 `#RRGGBB` 主题强调色并生成 GTK4 `@define-color` 动态覆盖样式。
/// - 无效色值时自动回退 Fluent 2 默认蓝 `#0078D4`。
/// - 暗色主题自动生成提亮版本（如 `#0078D4` -> `#60CDFF` 观感），确保在深色底板上的对比度。
/// - 自动计算亮/暗强调色上对应的前景色（`#1C1C1C` 或 `#FFFFFF`）。
pub fn build_accent_css(hex: &str) -> String {
    let (r, g, b) = parse_hex_rgb(hex).unwrap_or((0x00, 0x78, 0xD4));
    let (dr, dg, db) = lift_for_dark_mode(r, g, b);
    let fg_light = contrast_fg(r, g, b);
    let fg_dark = contrast_fg(dr, dg, db);
    format!(
        "@define-color papapad_accent #{r:02X}{g:02X}{b:02X};\n\
         @define-color papapad_accent_light #{r:02X}{g:02X}{b:02X};\n\
         @define-color papapad_accent_dark #{dr:02X}{dg:02X}{db:02X};\n\
         @define-color papapad_accent_fg_light {fg_light};\n\
         @define-color papapad_accent_fg_dark {fg_dark};\n\
         @define-color papapad_accent_hover rgba({r}, {g}, {b}, 0.85);\n\
         @define-color papapad_accent_hover_light rgba({r}, {g}, {b}, 0.85);\n\
         @define-color papapad_accent_hover_dark rgba({dr}, {dg}, {db}, 0.85);\n\
         @define-color papapad_accent_soft rgba({r}, {g}, {b}, 0.14);\n\
         @define-color papapad_accent_soft_light rgba({r}, {g}, {b}, 0.12);\n\
         @define-color papapad_accent_soft_dark rgba({dr}, {dg}, {db}, 0.16);\n\
         @define-color papapad_accent_tint rgba({r}, {g}, {b}, 0.08);\n\
         @define-color papapad_accent_tint_light rgba({r}, {g}, {b}, 0.08);\n\
         @define-color papapad_accent_tint_dark rgba({dr}, {dg}, {db}, 0.10);\n\
         @define-color papapad_accent_glow rgba({r}, {g}, {b}, 0.34);\n\
         @define-color papapad_button_light rgba({r}, {g}, {b}, 0.12);\n\
         @define-color papapad_button_dark rgba({dr}, {dg}, {db}, 0.18);\n\
         @define-color papapad_button_hover_light rgba({r}, {g}, {b}, 0.20);\n\
         @define-color papapad_button_hover_dark rgba({dr}, {dg}, {db}, 0.28);\n"
    )
}

fn contrast_fg(r: u8, g: u8, b: u8) -> &'static str {
    let luminance = 0.299 * (r as f32) + 0.587 * (g as f32) + 0.114 * (b as f32);
    if luminance > 160.0 {
        "#1C1C1C"
    } else {
        "#FFFFFF"
    }
}

fn lift_for_dark_mode(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    // Fluent 2 默认蓝特例：精确映射为 WinUI 3 官方暗色强调色 #60CDFF。
    if (r, g, b) == (0x00, 0x78, 0xD4) {
        return (0x60, 0xCD, 0xFF);
    }
    let luminance = 0.299 * (r as f32) + 0.587 * (g as f32) + 0.114 * (b as f32);
    if luminance >= 165.0 {
        return (r, g, b);
    }
    let (h, s, _l) = rgb_to_hsl(r, g, b);
    hsl_to_rgb(h, (s * 1.05).clamp(0.0, 1.0), 0.70)
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) / 2.0;
    if (max - min).abs() < f32::EPSILON {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if (max - rf).abs() < f32::EPSILON {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < f32::EPSILON {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    (h / 6.0, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    if s <= f32::EPSILON {
        let v = (l * 255.0).round().clamp(0.0, 255.0) as u8;
        return (v, v, v);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue_to_rgb = |mut t: f32| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 1.0 / 2.0 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    let r = (hue_to_rgb(h + 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8;
    let g = (hue_to_rgb(h) * 255.0).round().clamp(0.0, 255.0) as u8;
    let b = (hue_to_rgb(h - 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8;
    (r, g, b)
}

fn parse_hex_rgb(input: &str) -> Option<(u8, u8, u8)> {
    let s = input.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fluent_default_blue_maps_exact_dark_accent() {
        let css = build_accent_css("#0078D4");
        assert!(css.contains("@define-color papapad_accent_light #0078D4;"));
        assert!(css.contains("@define-color papapad_accent_dark #60CDFF;"));
        assert!(css.contains("@define-color papapad_accent_fg_light #FFFFFF;"));
        assert!(css.contains("@define-color papapad_accent_fg_dark #1C1C1C;"));
    }

    #[test]
    fn invalid_hex_falls_back_to_fluent_blue() {
        let css = build_accent_css("not-a-color");
        assert!(css.contains("@define-color papapad_accent #0078D4;"));
        assert!(css.contains("@define-color papapad_accent_dark #60CDFF;"));
    }

    #[test]
    fn custom_accent_generates_lifted_dark_variant() {
        let css = build_accent_css("#EB762A");
        assert!(css.contains("@define-color papapad_accent_light #EB762A;"));
        assert!(css.contains("@define-color papapad_accent_dark #"));
        assert!(css.contains("@define-color papapad_accent_soft_dark rgba("));
    }
}

/// 按配置选择主题类；`Auto` 读取 GTK 的暗色偏好。
pub fn resolve_theme_class(scheme: ThemeScheme) -> &'static str {
    let dark = match scheme {
        ThemeScheme::Light => false,
        ThemeScheme::Dark => true,
        ThemeScheme::Auto => system_prefers_dark(),
    };
    if dark { "theme-dark" } else { "theme-light" }
}

fn system_prefers_dark() -> bool {
    if !gtk::is_initialized() {
        return false;
    }
    let Some(settings) = gtk::Settings::default() else {
        return false;
    };
    if settings
        .find_property("gtk-application-prefer-dark-theme")
        .is_none()
    {
        return false;
    }
    settings.property::<bool>("gtk-application-prefer-dark-theme")
}

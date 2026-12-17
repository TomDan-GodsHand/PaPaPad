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

//! Phase 0 的预览 surface：证明 GTK 主线程、tokio 后台与 CSS 热重载三者已接通。
//! 真正的 Topbar / Dock / ControlCenter 等界面从 Phase 1 起逐步替换这里。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use async_channel::Receiver;
use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::{info, warn};

use crate::core::config::Config;
use crate::core::state::{AppState, DirtyFlags};
use crate::core::store::AppStore;
use crate::core::theme::{ThemeManager, resolve_theme_class};
use crate::protocol::{AppCommand, AppEvent};

/// 创建并显示 Phase 0 预览窗口；重复激活时只把已有窗口带到前台。
pub fn present(
    app: &gtk::Application,
    config: &Config,
    style_path: PathBuf,
    events: Receiver<AppEvent>,
    commands: Sender<AppCommand>,
) {
    if let Some(window) = app.active_window() {
        window.present();
        return;
    }
    let Some(display) = gtk::gdk::Display::default() else {
        warn!("未能取得默认显示，无法创建界面");
        return;
    };

    let state = AppState::new(config.mode.policy, config.theme.scheme);
    let window = gtk::ApplicationWindow::new(app);
    window.set_title(Some("PaPaPad"));
    window.set_default_size(450, -1);
    window.set_resizable(false);
    window.add_css_class("papapad-surface");
    window.add_css_class("papapad-preview");
    window.add_css_class(resolve_theme_class(config.theme.scheme));
    window.add_css_class(state.form_factor.css_class());

    let layer_shell = gtk4_layer_shell::is_supported();
    if layer_shell {
        window.init_layer_shell();
        window.set_namespace(Some("papapad-preview"));
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_decorated(false);
        info!("Wayland layer-shell 已启用（namespace=papapad-preview）");
    } else {
        warn!("当前显示服务器不支持 wlr-layer-shell，回退为普通窗口");
    }

    let theme = ThemeManager::new(&display, style_path.clone());

    // ── 界面 ────────────────────────────────────────────────────────────
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.add_css_class("stage");

    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("glass-card");

    let eyebrow = gtk::Label::new(Some("PAPAPAD · PHASE 0"));
    eyebrow.add_css_class("eyebrow");
    eyebrow.set_xalign(0.0);

    let title = gtk::Label::new(Some("帕帕平板"));
    title.add_css_class("title");
    title.set_xalign(0.0);

    let subtitle = gtk::Label::new(Some("原生平板桌面外壳 · 工程骨架已就绪"));
    subtitle.add_css_class("subtitle");
    subtitle.set_xalign(0.0);
    subtitle.set_wrap(true);

    let divider = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    divider.add_css_class("divider");

    let status_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    status_row.add_css_class("status-row");
    let status_dot = gtk::Label::new(Some("●"));
    status_dot.add_css_class("status-dot");
    let status_label = gtk::Label::new(Some("正在连接后台事件总线…"));
    status_label.add_css_class("status-text");
    status_label.set_xalign(0.0);
    status_label.set_hexpand(true);
    status_row.append(&status_dot);
    status_row.append(&status_label);

    let meta_label = gtk::Label::new(Some(&meta_text(&state)));
    meta_label.add_css_class("meta");
    meta_label.set_xalign(0.0);

    let probe_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    probe_row.add_css_class("probe-row");
    let detail_label = gtk::Label::new(Some("点击「探活」验证 AppCommand → AppEvent 往返"));
    detail_label.add_css_class("detail");
    detail_label.set_xalign(0.0);
    detail_label.set_hexpand(true);
    detail_label.set_wrap(true);
    let probe_button = gtk::Button::with_label("探活");
    probe_button.add_css_class("ghost-button");
    probe_button.set_valign(gtk::Align::Center);
    probe_row.append(&detail_label);
    probe_row.append(&probe_button);

    let style_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    style_row.add_css_class("style-row");
    let style_label = gtk::Label::new(Some(if config.theme.css_hot_reload {
        "样式：main.css · 保存后自动热重载"
    } else {
        "样式：main.css · 热重载已关闭"
    }));
    style_label.add_css_class("style-note");
    style_label.set_xalign(0.0);
    style_label.set_hexpand(true);
    let reload_button = gtk::Button::with_label("重载样式");
    reload_button.add_css_class("ghost-button");
    reload_button.add_css_class("ghost-button-small");
    reload_button.set_valign(gtk::Align::Center);
    style_row.append(&style_label);
    style_row.append(&reload_button);

    card.append(&eyebrow);
    card.append(&title);
    card.append(&subtitle);
    card.append(&divider);
    card.append(&status_row);
    card.append(&meta_label);
    card.append(&probe_row);
    card.append(&style_row);
    root.append(&card);
    window.set_child(Some(&root));

    let preview = Rc::new(Preview {
        store: RefCell::new(AppStore::new(state)),
        theme: RefCell::new(theme),
        commands: commands.clone(),
        status_dot,
        status_label,
        meta_label,
        detail_label,
        style_label,
    });

    // 后台事件 → GTK 主线程：在 GLib 主循环里异步接收，不阻塞 UI。
    let preview_for_events = Rc::clone(&preview);
    let _event_loop = gtk::glib::spawn_future_local(async move {
        while let Ok(event) = events.recv().await {
            preview_for_events.handle_event(event);
        }
        info!("事件通道关闭，界面事件循环结束");
    });

    let commands_for_probe = commands.clone();
    probe_button.connect_clicked(move |_| {
        match commands_for_probe.try_send(AppCommand::RequestStatus) {
            Ok(()) => info!("已发送 AppCommand::RequestStatus"),
            Err(error) => warn!(%error, "发送 AppCommand::RequestStatus 失败"),
        }
    });

    let commands_for_reload = commands.clone();
    reload_button.connect_clicked(move |_| {
        match commands_for_reload.try_send(AppCommand::ReloadStyle) {
            Ok(()) => info!("已发送 AppCommand::ReloadStyle"),
            Err(error) => warn!(%error, "发送 AppCommand::ReloadStyle 失败"),
        }
    });

    drop(preview);

    window.present();
    info!(
        layer_shell,
        style = %style_path.display(),
        "PaPaPad Phase 0 预览窗口已显示"
    );
}

struct Preview {
    store: RefCell<AppStore>,
    theme: RefCell<ThemeManager>,
    commands: Sender<AppCommand>,
    status_dot: gtk::Label,
    status_label: gtk::Label,
    meta_label: gtk::Label,
    detail_label: gtk::Label,
    style_label: gtk::Label,
}

impl Preview {
    fn handle_event(&self, event: AppEvent) {
        let dirty = self.store.borrow_mut().apply_event(&event);
        match &event {
            AppEvent::BackendReady { pid } => {
                self.status_dot.add_css_class("online");
                let state = self.store.borrow();
                self.status_label
                    .set_text(&format!("后台事件总线已连接 · tokio pid {pid}"));
                self.meta_label.set_text(&meta_text(state.state()));
                // 启动自检：立即走一次 UI → 后台 → UI 往返，不等用户点按钮。
                if let Err(error) = self.commands.try_send(AppCommand::RequestStatus) {
                    warn!(%error, "启动自检发送 RequestStatus 失败");
                }
            }
            AppEvent::Uptime { .. } => {
                let store = self.store.borrow();
                if store.state().backend_ready {
                    self.status_label.set_text(&format!(
                        "后台事件总线已连接 · 已运行 {} 秒",
                        store.state().uptime_secs
                    ));
                }
            }
            AppEvent::StatusReport { .. } => {
                let uptime_secs = self.store.borrow().state().uptime_secs;
                self.detail_label.set_text(&format!(
                    "往返成功：RequestStatus → StatusReport（后台 {uptime_secs} 秒）"
                ));
            }
            AppEvent::StyleFileChanged => {
                let Some(display) = gtk::gdk::Display::default() else {
                    warn!("没有默认显示，无法重载样式");
                    return;
                };
                let result = self.theme.borrow_mut().reload(&display);
                match result {
                    Ok(reloads) => self
                        .style_label
                        .set_text(&format!("main.css 已热重载 · 第 {reloads} 次")),
                    Err(_error) => self
                        .style_label
                        .set_text("main.css 解析失败，已保留上一版样式"),
                }
            }
        }
        if dirty.contains(DirtyFlags::RUNTIME) {
            let state = self.store.borrow();
            self.meta_label.set_text(&meta_text(state.state()));
        }
    }
}

fn meta_text(state: &AppState) -> String {
    format!(
        "形态：{} · 策略：{} · 主题：{}",
        state.form_factor.label(),
        state.mode_policy.label(),
        state.theme_scheme.label(),
    )
}

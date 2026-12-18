//! 关机/重启过渡画面（应用内全屏 Overlay）：在 niri 退出前先显示，
//! 之后 fb0 上的关机图/内核清屏发生也不会看到纯黑空窗。

use std::cell::Cell;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tracing::info;

pub struct ShutdownSplashUi {
    window: gtk::ApplicationWindow,
    subtitle: gtk::Label,
    shown: Cell<bool>,
}

impl ShutdownSplashUi {
    pub fn new(app: &gtk::Application, theme_class: &str) -> Self {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad 正在关机"));
        window.set_decorated(false);
        window.add_css_class("papapad-surface");
        window.add_css_class("shutdown-splash-window");
        window.add_css_class(theme_class);
        window.set_visible(false);
        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-shutdown-splash"));
            window.set_layer(Layer::Overlay);
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
        }

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("shutdown-splash-root");
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.set_halign(gtk::Align::Fill);
        root.set_valign(gtk::Align::Fill);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 26);
        content.set_halign(gtk::Align::Center);
        content.set_valign(gtk::Align::Center);
        content.set_hexpand(true);
        content.set_vexpand(true);

        let mark = gtk::Label::new(Some("P"));
        mark.add_css_class("shutdown-splash-mark");
        mark.set_halign(gtk::Align::Center);
        let brand = gtk::Label::new(Some("PaPaPad"));
        brand.add_css_class("shutdown-splash-brand");
        let subtitle = gtk::Label::new(Some("自研桌面外壳 · 正在关机"));
        subtitle.add_css_class("shutdown-splash-subtitle");

        content.append(&mark);
        content.append(&brand);
        content.append(&subtitle);
        root.append(&content);
        window.set_child(Some(&root));

        Self {
            window,
            subtitle,
            shown: Cell::new(false),
        }
    }

    pub fn show(&self, action: &str) {
        self.subtitle.set_text(if action == "reboot" {
            "自研桌面外壳 · 正在重启"
        } else {
            "自研桌面外壳 · 正在关机"
        });
        resize_to_monitor(&self.window);
        self.window.present();
        if !self.shown.replace(true) {
            info!(action, "关机过渡画面已显示");
        }
    }

    pub fn set_theme_class(&self, class: &str) {
        self.window.remove_css_class("theme-light");
        self.window.remove_css_class("theme-dark");
        self.window.add_css_class(class);
    }
}

fn resize_to_monitor(window: &gtk::ApplicationWindow) {
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let Some(monitor) = display
        .monitors()
        .item(0)
        .and_downcast::<gtk::gdk::Monitor>()
    else {
        return;
    };
    let geometry = monitor.geometry();
    window.set_default_size(geometry.width(), geometry.height());
}

//! Spike V4：已映射 layer surface 的运行时 KeyboardMode 切换。
//!
//! 运行方式（niri 会话内）：
//!   cargo build --example spike_kbmode
//!   niri msg action spawn -- /tmp/spike-kbmode-launch.sh
//! 时间线：0s None → 1.5s OnDemand（聚焦输入框）→ 5s Exclusive → 8s None。
//! 用 `niri msg --json layers` 观察 `keyboard_interactivity` 是否随运行时切换。
//! 在 OnDemand/Exclusive 阶段点击输入框并打字/Esc 可进一步验证真实键盘输入与焦点恢复。

use std::time::Duration;

use gtk4 as gtk;
use gtk4::EventControllerKey;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

fn install_spike_css() {
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(
        ".spike-kb { background-color: #f8fafc; border-radius: 18px; padding: 18px; color: #0f172a; } \
         .spike-kb label { color: #0f172a; font-size: 14px; }",
    );
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn main() {
    let app = gtk::Application::new(
        Some("io.github.tomdan.papapad.spike-kbmode"),
        gtk::gio::ApplicationFlags::empty(),
    );
    app.connect_activate(|app| {
        if app.active_window().is_some() {
            return;
        }
        install_spike_css();

        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("papapad spike kbmode"));
        window.set_default_size(560, 150);
        window.set_decorated(false);
        window.set_resizable(false);
        window.init_layer_shell();
        window.set_namespace(Some("papapad-spike-kbmode"));
        window.set_layer(Layer::Overlay);
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Left, true);
        window.set_margin(Edge::Top, 170);
        window.set_margin(Edge::Left, 420);
        window.set_exclusive_zone(0);
        window.set_keyboard_mode(KeyboardMode::None);

        let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
        body.add_css_class("spike-kb");
        let label = gtk::Label::new(Some("state=None（初始映射）"));
        label.set_xalign(0.0);
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some("点击这里输入；观察键盘焦点与 Esc"));
        entry.connect_changed(|entry| {
            println!("SPIKE_V4_ENTRY_CHANGED text={}", entry.text());
        });
        body.append(&label);
        body.append(&entry);
        window.set_child(Some(&body));

        let key_controller = EventControllerKey::new();
        key_controller.connect_key_pressed(|_, keyval, _keycode, _state| {
            let name = keyval.name();
            println!("SPIKE_V4_KEY_PRESSED {name:?}");
            gtk::glib::Propagation::Proceed
        });
        window.add_controller(key_controller);

        window.present();
        println!("SPIKE_V4_START state=None");

        let window_a = window.clone();
        let label_a = label.clone();
        let entry_a = entry.clone();
        gtk::glib::timeout_add_local_once(Duration::from_millis(1500), move || {
            window_a.set_keyboard_mode(KeyboardMode::OnDemand);
            entry_a.grab_focus();
            label_a.set_text("state=OnDemand（已聚焦输入框；请点击输入框打字并测试 Esc）");
            println!("SPIKE_V4_SWITCH state=OnDemand");
        });

        let window_b = window.clone();
        let label_b = label.clone();
        gtk::glib::timeout_add_local_once(Duration::from_millis(5000), move || {
            window_b.set_keyboard_mode(KeyboardMode::Exclusive);
            label_b.set_text("state=Exclusive（强制键盘交互）");
            println!("SPIKE_V4_SWITCH state=Exclusive");
        });

        let window_c = window.clone();
        let label_c = label.clone();
        gtk::glib::timeout_add_local_once(Duration::from_millis(8000), move || {
            window_c.set_keyboard_mode(KeyboardMode::None);
            label_c.set_text("state=None（已恢复，输入框仍在）");
            println!("SPIKE_V4_SWITCH state=None");
        });
    });
    let _ = app.run();
}

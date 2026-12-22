//! Spike V3：同 layer（Overlay）下的 Backdrop + Panel 叠放与点击路由。
//!
//! 运行方式（niri 会话内）：
//!   cargo build --example spike_layer
//!   niri msg action spawn -- /tmp/spike-layer-launch.sh
//! 预期日志：先 `SPIKE_V3_BACKDROP_PRESENTED`，后 `SPIKE_V3_PANEL_PRESENTED`；
//! 点击面板外空白 → `SPIKE_V3_BACKDROP_CLICKED`；点击面板按钮 → `SPIKE_V3_PANEL_BUTTON_CLICKED`。

use std::time::Duration;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

fn install_spike_css() {
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(
        ".spike-backdrop-frame { background-color: rgba(15, 23, 42, 0.55); } \
         .spike-panel { background-color: #f8fafc; border-radius: 18px; padding: 22px; color: #0f172a; } \
         .spike-panel label { color: #0f172a; font-size: 14px; } \
         .spike-panel button { padding: 8px 16px; }",
    );
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn main() {
    let app = gtk::Application::new(
        Some("io.github.tomdan.papapad.spike-layer"),
        gtk::gio::ApplicationFlags::empty(),
    );
    app.connect_activate(|app| {
        if app.active_window().is_some() {
            return;
        }
        install_spike_css();

        // 1) 先映射全屏透明/半透明 backdrop（同 Layer::Overlay）。
        let backdrop = gtk::ApplicationWindow::new(app);
        backdrop.set_title(Some("papapad spike backdrop"));
        backdrop.set_decorated(false);
        backdrop.set_resizable(false);
        backdrop.init_layer_shell();
        backdrop.set_namespace(Some("papapad-spike-backdrop"));
        backdrop.set_layer(Layer::Overlay);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            backdrop.set_anchor(edge, true);
        }
        backdrop.set_exclusive_zone(-1);
        backdrop.set_keyboard_mode(KeyboardMode::None);

        let backdrop_root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        backdrop_root.set_hexpand(true);
        backdrop_root.set_vexpand(true);
        backdrop_root.add_css_class("spike-backdrop-frame");
        let click = gtk::GestureClick::new();
        click.connect_released(|_, _, x, y| {
            println!("SPIKE_V3_BACKDROP_CLICKED x={x:.0} y={y:.0}");
        });
        backdrop_root.add_controller(click);
        backdrop.set_child(Some(&backdrop_root));
        backdrop.present();
        println!("SPIKE_V3_BACKDROP_PRESENTED");

        // 2) 500ms 后再映射面板（同 Layer::Overlay），验证它是否总在 backdrop 之上。
        let app_for_panel = app.clone();
        gtk::glib::timeout_add_local_once(Duration::from_millis(500), move || {
            let panel = gtk::ApplicationWindow::new(&app_for_panel);
            panel.set_title(Some("papapad spike panel"));
            panel.set_default_size(460, 190);
            panel.set_decorated(false);
            panel.set_resizable(false);
            panel.init_layer_shell();
            panel.set_namespace(Some("papapad-spike-panel"));
            panel.set_layer(Layer::Overlay);
            panel.set_anchor(Edge::Top, true);
            panel.set_anchor(Edge::Left, true);
            panel.set_margin(Edge::Top, 250);
            panel.set_margin(Edge::Left, 480);
            panel.set_exclusive_zone(0);
            panel.set_keyboard_mode(KeyboardMode::None);

            let body = gtk::Box::new(gtk::Orientation::Vertical, 14);
            body.add_css_class("spike-panel");
            let label = gtk::Label::new(Some(
                "V3 · 同层 Overlay 叠放测试\n背景变暗层（spike-backdrop）应先映射，面板应在其上方。\n点击面板外空白 → 观察 BACKDROP_CLICKED；点击按钮 → 观察 PANEL_BUTTON_CLICKED。",
            ));
            label.set_wrap(true);
            label.set_xalign(0.0);
            let button = gtk::Button::with_label("面板按钮（点击验证）");
            button.connect_clicked(|_| println!("SPIKE_V3_PANEL_BUTTON_CLICKED"));
            body.append(&label);
            body.append(&button);
            panel.set_child(Some(&body));
            panel.present();
            println!("SPIKE_V3_PANEL_PRESENTED");
        });
    });
    let _ = app.run();
}

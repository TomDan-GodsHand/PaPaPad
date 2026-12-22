//! 灵动岛展开卡片（MVP）：点击灵动岛弹出媒体卡片，上一首 / 播放暂停 / 下一首；
//! 点击遮罩空白处或媒体消失时关闭。独立 layer-shell Overlay（namespace=papapad-island-card）。

use std::cell::Cell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::{info, warn};

use crate::core::state::{FormFactor, MprisAction, MprisTrackState};
use crate::protocol::AppCommand;

pub struct IslandCardUi {
    window: gtk::ApplicationWindow,
    title: gtk::Label,
    artist: gtk::Label,
    play_button: gtk::Button,
    open: Cell<bool>,
    has_track: Cell<bool>,
    commands: Sender<AppCommand>,
}

impl IslandCardUi {
    pub fn new(
        app: &gtk::Application,
        commands: Sender<AppCommand>,
        theme_class: &str,
    ) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad 灵动岛卡片"));
        window.set_decorated(false);
        window.add_css_class("papapad-surface");
        window.add_css_class("island-card-window");
        window.add_css_class("mode-desktop");
        window.add_css_class(theme_class);
        window.set_visible(false);

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-island-card"));
            window.set_layer(Layer::Overlay);
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
        }

        let root = gtk::Overlay::new();
        root.add_css_class("island-card-root");
        root.set_hexpand(true);
        root.set_vexpand(true);

        let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
        backdrop.add_css_class("island-card-backdrop");
        backdrop.set_hexpand(true);
        backdrop.set_vexpand(true);

        let panel = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        panel.add_css_class("island-card-panel");
        panel.set_halign(gtk::Align::Center);
        panel.set_valign(gtk::Align::Start);
        panel.set_margin_top(44);

        let cover = gtk::Label::new(Some("♪"));
        cover.add_css_class("island-card-cover");
        cover.set_valign(gtk::Align::Center);

        let meta = gtk::Box::new(gtk::Orientation::Vertical, 4);
        meta.set_valign(gtk::Align::Center);
        meta.set_hexpand(true);
        let title = gtk::Label::new(Some("没有正在播放的媒体"));
        title.add_css_class("island-card-title");
        title.set_xalign(0.0);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_max_width_chars(24);
        let artist = gtk::Label::new(Some(""));
        artist.add_css_class("island-card-artist");
        artist.set_xalign(0.0);
        artist.set_ellipsize(gtk::pango::EllipsizeMode::End);
        artist.set_max_width_chars(24);
        meta.append(&title);
        meta.append(&artist);

        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        controls.set_valign(gtk::Align::Center);
        controls.add_css_class("island-card-controls");
        let prev = control_button("⏮", "上一首");
        let play = control_button("⏯", "播放/暂停");
        let next = control_button("⏭", "下一首");
        for (button, action, label) in [
            (&prev, MprisAction::Previous, "上一首"),
            (&play, MprisAction::PlayPause, "播放/暂停"),
            (&next, MprisAction::Next, "下一首"),
        ] {
            let commands = commands.clone();
            button.connect_clicked(move |_| {
                if let Err(error) = commands.try_send(AppCommand::MprisControl(action)) {
                    warn!(%error, label, "发送 MprisControl 失败");
                }
            });
            controls.append(button);
        }

        panel.append(&cover);
        panel.append(&meta);
        panel.append(&controls);
        root.set_child(Some(&backdrop));
        root.add_overlay(&panel);
        window.set_child(Some(&root));

        let ui = Rc::new(Self {
            window,
            title,
            artist,
            play_button: play,
            open: Cell::new(false),
            has_track: Cell::new(false),
            commands,
        });
        let _ = &ui.commands;

        let weak = Rc::downgrade(&ui);
        let backdrop_click = gtk::GestureClick::new();
        backdrop_click.connect_released(move |_, _, _, _| {
            if let Some(ui) = weak.upgrade() {
                ui.close();
            }
        });
        backdrop.add_controller(backdrop_click);

        ui
    }

    /// 收到 MprisUpdated / 初始化时更新卡片。媒体被撤回/过期则立即收起。
    pub fn set_track(&self, track: Option<&MprisTrackState>) {
        match track {
            Some(track) if !track.title.trim().is_empty() || !track.artist.trim().is_empty() => {
                self.has_track.set(true);
                self.title.set_text(if track.title.trim().is_empty() {
                    "未知媒体"
                } else {
                    &track.title
                });
                self.artist.set_text(if track.artist.trim().is_empty() {
                    &track.player_name
                } else {
                    &track.artist
                });
                self.play_button
                    .set_label(if track.playing { "⏸" } else { "▶" });
            }
            _ => {
                self.has_track.set(false);
                self.title.set_text("没有正在播放的媒体");
                self.artist.set_text("");
                self.play_button.set_label("⏯");
                self.close();
            }
        }
    }

    pub fn toggle(self: &Rc<Self>) {
        if self.open.get() {
            self.close();
        } else if self.has_track.get() {
            self.open();
        }
    }

    pub fn open(&self) {
        if self.open.get() || !self.has_track.get() {
            return;
        }
        self.open.set(true);
        resize_to_monitor(&self.window);
        self.window.present();
        info!("灵动岛媒体卡片打开");
    }

    pub fn close(&self) {
        if self.open.replace(false) {
            self.window.set_visible(false);
            info!("灵动岛媒体卡片关闭");
        }
    }

    pub fn set_theme_class(&self, class: &str) {
        self.window.remove_css_class("theme-light");
        self.window.remove_css_class("theme-dark");
        self.window.add_css_class(class);
    }

    pub fn set_material_class(&self, class: &str) {
        self.window.remove_css_class("material-glass");
        self.window.remove_css_class("material-mica");
        self.window.add_css_class(class);
    }

    pub fn set_form(&self, form: FormFactor) {
        self.window.remove_css_class("mode-desktop");
        self.window.remove_css_class("mode-tablet");
        self.window.add_css_class(form.css_class());
    }
}

fn control_button(label: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.set_tooltip_text(Some(tooltip));
    button.add_css_class("island-card-control");
    button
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

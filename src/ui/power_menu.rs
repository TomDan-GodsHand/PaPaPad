//! 电源菜单：长按电源键 + 音量键 3 秒唤起；遮罩 + 四个按钮（重启 / 休眠 / 关机 / 注销）。
//! 注销通过退出 niri 会话实现，greetd 会重新启动自研 greeter。

use std::cell::Cell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::{info, warn};

use crate::core::state::FormFactor;
use crate::protocol::AppCommand;

pub struct PowerMenuUi {
    window: gtk::ApplicationWindow,
    open: Rc<Cell<bool>>,
    commands: Sender<AppCommand>,
}

impl PowerMenuUi {
    pub fn new(
        app: &gtk::Application,
        commands: Sender<AppCommand>,
        theme_class: &str,
    ) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad 电源菜单"));
        window.set_decorated(false);
        window.add_css_class("papapad-surface");
        window.add_css_class("power-menu-window");
        window.add_css_class("mode-desktop");
        window.add_css_class(theme_class);

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-power-menu"));
            window.set_layer(Layer::Overlay);
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::Exclusive);
        }

        let root = gtk::Overlay::new();
        root.add_css_class("power-menu-root");
        root.set_hexpand(true);
        root.set_vexpand(true);

        let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
        backdrop.add_css_class("power-menu-backdrop");
        backdrop.set_hexpand(true);
        backdrop.set_vexpand(true);

        let panel = gtk::Box::new(gtk::Orientation::Vertical, 10);
        panel.add_css_class("power-menu-panel");
        panel.set_halign(gtk::Align::Center);
        panel.set_valign(gtk::Align::Center);

        let title = gtk::Label::new(Some("电源"));
        title.add_css_class("power-menu-title");
        let hint = gtk::Label::new(Some("长按电源键 + 音量键 3 秒唤起"));
        hint.add_css_class("power-menu-hint");
        let grid = gtk::Grid::new();
        grid.add_css_class("power-menu-grid");
        grid.set_column_spacing(12);
        grid.set_row_spacing(12);
        grid.set_column_homogeneous(true);

        let entries = [
            ("power-menu-button-restart", "重启", AppCommand::Reboot),
            ("power-menu-button-hibernate", "休眠", AppCommand::Hibernate),
            ("power-menu-button-poweroff", "关机", AppCommand::PowerOff),
            ("power-menu-button-logout", "注销", AppCommand::Logout),
        ];
        let window_for_buttons = window.clone();
        let open_flag = Rc::new(Cell::new(false));
        for (index, (class, label, command)) in entries.into_iter().enumerate() {
            let button = gtk::Button::with_label(label);
            button.add_css_class("power-menu-button");
            button.add_css_class(class);
            button.set_hexpand(true);
            let commands = commands.clone();
            let win_ref = window_for_buttons.clone();
            let open_ref = Rc::clone(&open_flag);
            button.connect_clicked(move |_| {
                info!(label, "电源菜单按钮被点击");
                if matches!(command, AppCommand::Hibernate | AppCommand::Logout) {
                    if open_ref.replace(false) {
                        win_ref.set_visible(false);
                        win_ref.set_keyboard_mode(KeyboardMode::None);
                    }
                }
                if let Err(error) = commands.try_send(command.clone()) {
                    warn!(%error, label, "电源菜单命令发送失败");
                }
            });
            grid.attach(&button, (index % 2) as i32, (index / 2) as i32, 1, 1);
        }

        panel.append(&title);
        panel.append(&hint);
        panel.append(&grid);
        root.set_child(Some(&backdrop));
        root.add_overlay(&panel);
        window.set_child(Some(&root));
        window.set_visible(false);

        let ui = Rc::new(Self {
            window,
            open: open_flag,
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

        let key_controller = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&ui);
        key_controller.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gtk::gdk::Key::Escape {
                if let Some(ui) = weak.upgrade() {
                    ui.close();
                    return gtk::glib::Propagation::Stop;
                }
            }
            gtk::glib::Propagation::Proceed
        });
        ui.window.add_controller(key_controller);

        ui
    }

    pub fn open(&self) {
        if self.open.get() {
            return;
        }
        self.open.set(true);
        resize_to_monitor(&self.window);
        self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        self.window.present();
        info!("电源菜单打开");
    }

    pub fn close(&self) {
        if self.open.replace(false) {
            self.window.set_visible(false);
            self.window.set_keyboard_mode(KeyboardMode::None);
            info!("电源菜单关闭");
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

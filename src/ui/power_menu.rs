//! 电源菜单（Fluent 2 方案 D · 主次分层卡）：长按电源键 + 音量键 3 秒或桌面菜单唤起。
//! 全屏 Smoke 遮罩 + 居中 Acrylic 卡片（极轻标题行 + 「关机」主卡 + 三等分次级条：重启 / 休眠 / 注销）。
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
use crate::ui::metrics::{
    POWER_MENU_CLOSE_ICON_SIZE, POWER_MENU_HEADER_SPACING, POWER_MENU_HERO_CHEVRON_SIZE,
    POWER_MENU_HERO_ICON_SIZE_DESKTOP, POWER_MENU_HERO_ICON_SIZE_TABLET, POWER_MENU_HERO_SPACING,
    POWER_MENU_STRIP_SPACING_DESKTOP, POWER_MENU_STRIP_SPACING_TABLET,
    POWER_MENU_SUB_ICON_SIZE_DESKTOP, POWER_MENU_SUB_ICON_SIZE_TABLET, POWER_MENU_SUB_SPACING,
};

struct SecondaryEntry {
    class: &'static str,
    icon: &'static str,
    label: &'static str,
    command: AppCommand,
}

pub struct PowerMenuUi {
    window: gtk::ApplicationWindow,
    strip: gtk::Box,
    hero_icon: gtk::Image,
    sub_icons: Vec<gtk::Image>,
    close_button: gtk::Button,
    open: Rc<Cell<bool>>,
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
        window.set_accessible_role(gtk::AccessibleRole::Dialog);
        window.update_property(&[
            gtk::accessible::Property::Label("PaPaPad 电源菜单"),
            gtk::accessible::Property::Modal(true),
        ]);

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-power-menu"));
            window.set_layer(Layer::Overlay);
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
        }

        let root = gtk::Overlay::new();
        root.add_css_class("power-menu-root");
        root.set_hexpand(true);
        root.set_vexpand(true);

        let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
        backdrop.add_css_class("power-menu-backdrop");
        backdrop.set_hexpand(true);
        backdrop.set_vexpand(true);

        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        panel.add_css_class("power-menu-panel");
        panel.set_halign(gtk::Align::Center);
        panel.set_valign(gtk::Align::Center);

        // 1. 极轻标题行：左侧「电源」+ 右侧 Subtle 关闭按钮
        let header = gtk::Box::new(gtk::Orientation::Horizontal, POWER_MENU_HEADER_SPACING);
        header.add_css_class("power-menu-header");
        header.set_valign(gtk::Align::Center);

        let title = gtk::Label::new(Some("电源"));
        title.add_css_class("power-menu-title");
        title.set_hexpand(true);
        title.set_xalign(0.0);
        title.set_valign(gtk::Align::Center);

        let close_button = gtk::Button::new();
        close_button.add_css_class("power-menu-close");
        close_button.set_tooltip_text(Some("关闭"));
        close_button.set_valign(gtk::Align::Center);
        let close_icon = gtk::Image::from_icon_name("window-close-symbolic");
        close_icon.set_pixel_size(POWER_MENU_CLOSE_ICON_SIZE);
        close_button.set_child(Some(&close_icon));

        header.append(&title);
        header.append(&close_button);

        // 2. 上半「关机」主卡
        let hero_button = gtk::Button::new();
        hero_button.add_css_class("power-menu-hero");
        hero_button.set_hexpand(true);

        let hero_content = gtk::Box::new(gtk::Orientation::Horizontal, POWER_MENU_HERO_SPACING);
        hero_content.set_valign(gtk::Align::Center);

        let hero_icon_wrap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        hero_icon_wrap.add_css_class("power-menu-hero-icon");
        hero_icon_wrap.set_halign(gtk::Align::Center);
        hero_icon_wrap.set_valign(gtk::Align::Center);
        let hero_icon = gtk::Image::from_icon_name("system-shutdown-symbolic");
        hero_icon.set_pixel_size(POWER_MENU_HERO_ICON_SIZE_DESKTOP);
        hero_icon.set_halign(gtk::Align::Center);
        hero_icon.set_valign(gtk::Align::Center);
        hero_icon.set_hexpand(true);
        hero_icon_wrap.append(&hero_icon);

        let hero_label = gtk::Label::new(Some("关机"));
        hero_label.add_css_class("power-menu-hero-label");
        hero_label.set_hexpand(true);
        hero_label.set_xalign(0.0);
        hero_label.set_valign(gtk::Align::Center);

        let hero_chevron = gtk::Image::from_icon_name("go-next-symbolic");
        hero_chevron.add_css_class("power-menu-hero-chevron");
        hero_chevron.set_pixel_size(POWER_MENU_HERO_CHEVRON_SIZE);
        hero_chevron.set_valign(gtk::Align::Center);

        hero_content.append(&hero_icon_wrap);
        hero_content.append(&hero_label);
        hero_content.append(&hero_chevron);
        hero_button.set_child(Some(&hero_content));

        {
            let commands = commands.clone();
            hero_button.connect_clicked(move |_| {
                info!(label = "关机", "电源菜单按钮被点击");
                if let Err(error) = commands.try_send(AppCommand::PowerOff) {
                    warn!(%error, label = "关机", "电源菜单命令发送失败");
                }
            });
        }

        // 3. 下半三等分次级条：重启 / 休眠 / 注销
        let strip = gtk::Box::new(gtk::Orientation::Horizontal, POWER_MENU_STRIP_SPACING_DESKTOP);
        strip.add_css_class("power-menu-strip");
        strip.set_homogeneous(true);

        let entries = [
            SecondaryEntry {
                class: "power-menu-sub-restart",
                icon: "system-reboot-symbolic",
                label: "重启",
                command: AppCommand::Reboot,
            },
            SecondaryEntry {
                class: "power-menu-sub-hibernate",
                icon: "weather-clear-night-symbolic",
                label: "休眠",
                command: AppCommand::Hibernate,
            },
            SecondaryEntry {
                class: "power-menu-sub-logout",
                icon: "system-log-out-symbolic",
                label: "注销",
                command: AppCommand::Logout,
            },
        ];

        let open_flag = Rc::new(Cell::new(false));
        let window_for_buttons = window.clone();
        let mut sub_icons = Vec::with_capacity(entries.len());

        for entry in entries {
            let button = gtk::Button::new();
            button.add_css_class("power-menu-sub");
            button.add_css_class(entry.class);
            button.set_hexpand(true);

            let content = gtk::Box::new(gtk::Orientation::Vertical, POWER_MENU_SUB_SPACING);
            content.set_halign(gtk::Align::Center);
            content.set_valign(gtk::Align::Center);

            let icon = gtk::Image::from_icon_name(entry.icon);
            icon.add_css_class("power-menu-sub-icon");
            icon.set_pixel_size(POWER_MENU_SUB_ICON_SIZE_DESKTOP);
            icon.set_halign(gtk::Align::Center);
            icon.set_valign(gtk::Align::Center);
            sub_icons.push(icon.clone());

            let label = gtk::Label::new(Some(entry.label));
            label.add_css_class("power-menu-sub-label");
            label.set_halign(gtk::Align::Center);

            content.append(&icon);
            content.append(&label);
            button.set_child(Some(&content));

            let commands = commands.clone();
            let win_ref = window_for_buttons.clone();
            let open_ref = Rc::clone(&open_flag);
            let name = entry.label;
            let command = entry.command;
            button.connect_clicked(move |_| {
                info!(label = name, "电源菜单按钮被点击");
                if matches!(command, AppCommand::Hibernate | AppCommand::Logout)
                    && open_ref.replace(false)
                {
                    win_ref.set_visible(false);
                    win_ref.set_keyboard_mode(KeyboardMode::None);
                }
                if let Err(error) = commands.try_send(command.clone()) {
                    warn!(%error, label = name, "电源菜单命令发送失败");
                }
            });

            strip.append(&button);
        }

        panel.append(&header);
        panel.append(&hero_button);
        panel.append(&strip);

        root.set_child(Some(&backdrop));
        root.add_overlay(&panel);
        window.set_child(Some(&root));
        window.set_visible(false);

        let ui = Rc::new(Self {
            window,
            strip,
            hero_icon,
            sub_icons,
            close_button,
            open: open_flag,
        });

        let weak = Rc::downgrade(&ui);
        ui.close_button.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.close();
            }
        });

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
        self.close_button.grab_focus();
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

        let (strip_spacing, hero_icon_size, sub_icon_size) = match form {
            FormFactor::Desktop => (
                POWER_MENU_STRIP_SPACING_DESKTOP,
                POWER_MENU_HERO_ICON_SIZE_DESKTOP,
                POWER_MENU_SUB_ICON_SIZE_DESKTOP,
            ),
            FormFactor::Tablet => (
                POWER_MENU_STRIP_SPACING_TABLET,
                POWER_MENU_HERO_ICON_SIZE_TABLET,
                POWER_MENU_SUB_ICON_SIZE_TABLET,
            ),
        };
        self.strip.set_spacing(strip_spacing);
        self.hero_icon.set_pixel_size(hero_icon_size);
        for icon in &self.sub_icons {
            icon.set_pixel_size(sub_icon_size);
        }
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

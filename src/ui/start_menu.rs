//! 开始菜单最简原型：始终全屏；桌面模式列更密（6 列），平板模式 4 列。
//! 搜索框 + 应用按钮；点击启动应用。视觉细节后续统一打磨。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::{info, warn};

use crate::core::state::{AppEntry, FormFactor};
use crate::protocol::AppCommand;

pub struct StartMenuUi {
    window: gtk::ApplicationWindow,
    search: gtk::SearchEntry,
    flow: gtk::FlowBox,
    apps: RefCell<Vec<AppEntry>>,
    open: Cell<bool>,
    form: Cell<FormFactor>,
    commands: Sender<AppCommand>,
}

impl StartMenuUi {
    pub fn new(
        app: &gtk::Application,
        commands: Sender<AppCommand>,
        theme_class: &str,
    ) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad 开始菜单"));
        window.set_decorated(false);
        window.add_css_class("papapad-surface");
        window.add_css_class("start-menu-window");
        window.add_css_class("mode-desktop");
        window.add_css_class(theme_class);

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-start-menu"));
            window.set_layer(Layer::Overlay);
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(-1);
            // 搜索框要给 wvkbd 打字时必须持有键盘焦点：niri 26.04 中触摸另一个
            // 非 OnDemand 的 layer surface（wvkbd）会清掉本层 OnDemand 焦点，
            // 导致 fcitx FocusOut、VKBD 自动隐藏。因此打开期间使用 Exclusive。
            window.set_keyboard_mode(KeyboardMode::Exclusive);
        }

        let root = gtk::Overlay::new();
        root.add_css_class("start-menu-root");
        root.set_hexpand(true);
        root.set_vexpand(true);

        // Backdrop 铺满屏幕；面板作为 Overlay 的上层子控件。点击面板外空白 → 关闭菜单。
        let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
        backdrop.add_css_class("start-menu-backdrop");
        backdrop.set_hexpand(true);
        backdrop.set_vexpand(true);

        let panel = gtk::Box::new(gtk::Orientation::Vertical, 14);
        panel.add_css_class("start-menu-panel");
        panel.set_halign(gtk::Align::Center);
        panel.set_valign(gtk::Align::Center);
        panel.set_size_request(840, -1);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let search = gtk::SearchEntry::new();
        search.add_css_class("start-search");
        search.set_placeholder_text(Some("搜索应用…"));
        search.set_hexpand(true);
        let close = gtk::Button::with_label("关闭");
        close.add_css_class("start-close");
        header.append(&search);
        header.append(&close);

        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scrolled.set_min_content_height(460);
        scrolled.set_max_content_height(620);
        scrolled.set_propagate_natural_height(true);
        scrolled.add_css_class("start-scroll");
        let flow = gtk::FlowBox::new();
        flow.add_css_class("start-apps-flow");
        flow.set_selection_mode(gtk::SelectionMode::None);
        flow.set_homogeneous(true);
        flow.set_column_spacing(10);
        flow.set_row_spacing(10);
        flow.set_valign(gtk::Align::Start);
        flow.set_hexpand(true);
        scrolled.set_child(Some(&flow));

        panel.append(&header);
        panel.append(&scrolled);
        root.set_child(Some(&backdrop));
        root.add_overlay(&panel);
        window.set_child(Some(&root));

        let ui = Rc::new(Self {
            window,
            search,
            flow,
            apps: RefCell::new(Vec::new()),
            open: Cell::new(false),
            form: Cell::new(FormFactor::Desktop),
            commands,
        });

        let weak = Rc::downgrade(&ui);
        ui.search.connect_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.rebuild();
            }
        });

        let weak = Rc::downgrade(&ui);
        close.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.close();
            }
        });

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

    pub fn toggle(self: &Rc<Self>) {
        if self.open.get() {
            self.close();
        } else {
            self.open.set(true);
            resize_to_monitor(&self.window);
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
            self.window.present();
            self.search.grab_focus();
            self.rebuild();
            info!("开始菜单打开");
        }
    }

    pub fn close(&self) {
        if self.open.replace(false) {
            self.window.set_visible(false);
            self.window.set_keyboard_mode(KeyboardMode::None);
            info!("开始菜单关闭");
        }
    }

    pub fn set_theme_class(&self, class: &str) {
        self.window.remove_css_class("theme-light");
        self.window.remove_css_class("theme-dark");
        self.window.add_css_class(class);
    }

    pub fn update_apps(self: &Rc<Self>, apps: &[AppEntry]) {
        *self.apps.borrow_mut() = apps.to_vec();
        self.rebuild();
    }

    pub fn set_form(self: &Rc<Self>, form: FormFactor) {
        self.form.set(form);
        self.window.remove_css_class("mode-desktop");
        self.window.remove_css_class("mode-tablet");
        self.window.add_css_class(form.css_class());
        self.rebuild();
    }

    fn rebuild(self: &Rc<Self>) {
        while let Some(child) = self.flow.first_child() {
            self.flow.remove(&child);
        }
        let query = self.search.text().to_string().to_lowercase();
        let columns = match self.form.get() {
            FormFactor::Desktop => 6,
            FormFactor::Tablet => 4,
        };
        self.flow.set_max_children_per_line(columns);
        self.flow.set_min_children_per_line(columns);

        for app in self.apps.borrow().iter() {
            if !query.is_empty() && !app.name.to_lowercase().contains(&query) {
                continue;
            }
            let button = gtk::Button::new();
            button.add_css_class("start-app-button");
            button.set_tooltip_text(Some(&app.desktop_id));
            let label = gtk::Label::new(Some(&app.name));
            label.set_wrap(true);
            label.set_max_width_chars(18);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            button.set_child(Some(&label));
            let commands = self.commands.clone();
            let desktop_id = app.desktop_id.clone();
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Err(error) = commands.try_send(AppCommand::LaunchApp {
                    desktop_id: desktop_id.clone(),
                }) {
                    warn!(%error, desktop_id = %desktop_id, "发送 LaunchApp 失败");
                }
                if let Some(ui) = weak.upgrade() {
                    ui.close();
                }
            });
            self.flow.insert(&button, -1);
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

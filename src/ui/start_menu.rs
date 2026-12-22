//! PaPaPad 开始菜单：支持两种无框极简布局（设置项实时热切换）：
//! - `Column`：无背景框居中单列，按 A–Z 字母分组，隐藏右侧滚动条
//! - `Fullscreen`：全屏铺满 Launchpad 图标网格，按 A–Z 排序，隐藏右侧滚动条
//!
//! 极简交互：无「已固定」筛选栏，左下角悬浮齿轮设置按钮；
//! 左键/轻触启动应用，右键 / 平板长按弹出上下文菜单（防松手误触）。

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::{info, warn};

use crate::core::config::StartMenuLayout;
use crate::core::state::{AppEntry, FormFactor};
use crate::protocol::AppCommand;
use crate::ui::dock::papapad_builtin_icon;

pub struct StartMenuUi {
    window: gtk::ApplicationWindow,
    container: gtk::Box,
    header: gtk::Box,
    search: gtk::SearchEntry,
    content_box: gtk::Box,
    apps: RefCell<Vec<AppEntry>>,
    pinned: RefCell<Vec<String>>,
    layout: Cell<StartMenuLayout>,
    open: Cell<bool>,
    form: Cell<FormFactor>,
    commands: Sender<AppCommand>,
}

impl StartMenuUi {
    pub fn new(
        app: &gtk::Application,
        commands: Sender<AppCommand>,
        initial_pinned: Vec<String>,
        initial_layout: StartMenuLayout,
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
            window.set_keyboard_mode(KeyboardMode::Exclusive);
        }

        let root = gtk::Overlay::new();
        root.add_css_class("start-menu-root");
        root.set_hexpand(true);
        root.set_vexpand(true);

        // 全屏通透背景层（无外框盒子），点击空白处关闭
        let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
        backdrop.add_css_class("start-menu-backdrop");
        backdrop.set_hexpand(true);
        backdrop.set_vexpand(true);

        let container = gtk::Box::new(gtk::Orientation::Vertical, 14);
        container.add_css_class("start-menu-container");
        container.set_halign(gtk::Align::Fill);
        container.set_hexpand(true);
        container.set_valign(gtk::Align::Fill);
        container.set_vexpand(true);
        container.set_margin_top(38);
        container.set_margin_bottom(28);

        // ── 极简顶栏：胶囊搜索框 + 圆形关闭按钮 ───────────────────────────────
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let search = gtk::SearchEntry::new();
        search.add_css_class("start-search");
        search.set_placeholder_text(Some("搜索应用…"));
        search.set_hexpand(true);

        let close = gtk::Button::with_label("✕");
        close.add_css_class("start-close");
        close.set_tooltip_text(Some("关闭开始菜单"));
        header.append(&search);
        header.append(&close);

        // ── 滚动区（隐藏右侧滚动条，开启平板惯性触控滚动） ─────────────────────
        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::External);
        scrolled.set_kinetic_scrolling(true);
        scrolled.set_propagate_natural_height(false);
        scrolled.set_vexpand(true);
        scrolled.set_hexpand(true);
        scrolled.add_css_class("start-scroll");

        // 全宽透明滚动容器：Column 模式下在屏幕左右空白处上下滑动也能流畅滚动中间列
        let scroll_canvas = gtk::Box::new(gtk::Orientation::Vertical, 0);
        scroll_canvas.set_hexpand(true);
        scroll_canvas.set_vexpand(true);
        scroll_canvas.set_halign(gtk::Align::Fill);

        let content_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        content_box.set_hexpand(true);
        content_box.set_valign(gtk::Align::Start);
        scroll_canvas.append(&content_box);
        scrolled.set_child(Some(&scroll_canvas));

        container.append(&header);
        container.append(&scrolled);

        // ── 屏幕左下角固定悬浮齿轮设置按钮（单列与全屏布局统一位置） ───────────
        let settings_btn = gtk::Button::new();
        settings_btn.add_css_class("start-settings-fab");
        settings_btn.set_tooltip_text(Some("设置"));
        settings_btn.set_child(Some(&build_gear_icon()));
        settings_btn.set_halign(gtk::Align::Start);
        settings_btn.set_valign(gtk::Align::End);
        settings_btn.set_margin_start(28);
        settings_btn.set_margin_bottom(28);

        root.set_child(Some(&backdrop));
        root.add_overlay(&container);
        root.add_overlay(&settings_btn);
        window.set_child(Some(&root));

        let ui = Rc::new(Self {
            window,
            container,
            header,
            search,
            content_box,
            apps: RefCell::new(Vec::new()),
            pinned: RefCell::new(initial_pinned),
            layout: Cell::new(initial_layout),
            open: Cell::new(false),
            form: Cell::new(FormFactor::Desktop),
            commands,
        });
        ui.apply_container_geometry();

        let weak = Rc::downgrade(&ui);
        ui.search.connect_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.rebuild();
            }
        });

        let weak = Rc::downgrade(&ui);
        ui.search.connect_activate(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.launch_first_match();
            }
        });

        // SearchEntry 在 Esc 时会发出 stop-search 信号，顺手同步关闭菜单
        let weak = Rc::downgrade(&ui);
        ui.search.connect_stop_search(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.close();
            }
        });

        let weak = Rc::downgrade(&ui);
        settings_btn.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                if let Err(error) = ui.commands.try_send(AppCommand::LaunchApp {
                    desktop_id: "papapad-settings.desktop".to_string(),
                }) {
                    warn!(%error, "打开设置失败");
                }
                ui.close();
            }
        });

        let weak = Rc::downgrade(&ui);
        close.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.close();
            }
        });

        let key_controller = gtk::EventControllerKey::new();
        // 使用 Capture 阶段优先截获 Escape，避免被 SearchEntry 吞掉
        key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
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
        let canvas_for_click = scroll_canvas.clone();
        let canvas_click = gtk::GestureClick::new();
        canvas_click.set_touch_only(false);
        canvas_click.connect_released(move |_, _, x, _| {
            if let Some(ui) = weak.upgrade() {
                if ui.layout.get() == StartMenuLayout::Column {
                    let canvas_w = canvas_for_click.width() as f64;
                    let col_w = ui.content_box.width() as f64;
                    if canvas_w > col_w && col_w > 0.0 {
                        let left = (canvas_w - col_w) * 0.5;
                        let right = left + col_w;
                        if x < left || x > right {
                            ui.close();
                        }
                    }
                }
            }
        });
        scroll_canvas.add_controller(canvas_click);

        let weak = Rc::downgrade(&ui);
        let backdrop_click = gtk::GestureClick::new();
        backdrop_click.set_touch_only(false);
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
            self.apply_container_geometry();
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

    pub fn set_material_class(&self, class: &str) {
        self.window.remove_css_class("material-glass");
        self.window.remove_css_class("material-mica");
        self.window.add_css_class(class);
    }

    pub fn queue_draw(&self) {
        self.window.queue_draw();
    }

    pub fn update_apps(self: &Rc<Self>, apps: &[AppEntry]) {
        *self.apps.borrow_mut() = apps.to_vec();
        self.rebuild();
    }

    pub fn set_pinned(self: &Rc<Self>, pinned: Vec<String>) {
        *self.pinned.borrow_mut() = pinned;
        if self.open.get() {
            self.rebuild();
        }
    }

    pub fn set_layout(self: &Rc<Self>, layout: StartMenuLayout) {
        self.layout.set(layout);
        self.apply_container_geometry();
        self.rebuild();
        info!(?layout, "开始菜单布局已切换");
    }

    pub fn set_form(self: &Rc<Self>, form: FormFactor) {
        self.form.set(form);
        self.window.remove_css_class("mode-desktop");
        self.window.remove_css_class("mode-tablet");
        self.window.add_css_class(form.css_class());
        self.apply_container_geometry();
        self.rebuild();
    }

    fn apply_container_geometry(&self) {
        let tablet = self.form.get() == FormFactor::Tablet;
        self.container.set_halign(gtk::Align::Fill);
        self.container.set_hexpand(true);
        self.container.set_size_request(-1, -1);
        match self.layout.get() {
            StartMenuLayout::Column => {
                let col_w = if tablet { 440 } else { 400 };
                self.container.set_margin_start(0);
                self.container.set_margin_end(0);
                self.header.set_halign(gtk::Align::Center);
                self.header.set_size_request(col_w, -1);
                self.content_box.set_halign(gtk::Align::Center);
                self.content_box.set_hexpand(false);
                self.content_box.set_size_request(col_w, -1);
            }
            StartMenuLayout::Fullscreen => {
                let pad = if tablet { 32 } else { 64 };
                self.container.set_margin_start(pad);
                self.container.set_margin_end(pad);
                self.header.set_halign(gtk::Align::Center);
                self.header.set_size_request(if tablet { 420 } else { 460 }, -1);
                self.content_box.set_halign(gtk::Align::Fill);
                self.content_box.set_hexpand(true);
                self.content_box.set_size_request(-1, -1);
            }
        }
    }

    fn filtered_sorted_apps(&self) -> Vec<AppEntry> {
        let query = self.search.text().to_string().to_lowercase();
        let mut list: Vec<AppEntry> = self
            .apps
            .borrow()
            .iter()
            .filter(|app| {
                query.is_empty()
                    || app.name.to_lowercase().contains(&query)
                    || app.desktop_id.to_lowercase().contains(&query)
            })
            .cloned()
            .collect();
        list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        list
    }

    fn launch_first_match(self: &Rc<Self>) {
        if let Some(app) = self.filtered_sorted_apps().first() {
            if let Err(error) = self.commands.try_send(AppCommand::LaunchApp {
                desktop_id: app.desktop_id.clone(),
            }) {
                warn!(%error, desktop_id = %app.desktop_id, "回车启动应用失败");
            }
            self.close();
        }
    }

    fn rebuild(self: &Rc<Self>) {
        while let Some(child) = self.content_box.first_child() {
            self.content_box.remove(&child);
        }

        let list = self.filtered_sorted_apps();
        let pinned_snapshot = self.pinned.borrow().clone();

        match self.layout.get() {
            StartMenuLayout::Column => self.build_column_list(&list, &pinned_snapshot),
            StartMenuLayout::Fullscreen => self.build_fullscreen_grid(&list, &pinned_snapshot),
        }
    }

    fn build_column_list(self: &Rc<Self>, list: &[AppEntry], pinned_snapshot: &[String]) {
        let mut current_group: Option<char> = None;
        for app in list {
            let letter = group_letter(&app.name);
            if current_group != Some(letter) {
                current_group = Some(letter);
                let header = gtk::Label::new(Some(&letter.to_string()));
                header.add_css_class("start-alpha-header");
                header.set_halign(gtk::Align::Start);
                self.content_box.append(&header);
            }

            let is_pinned = pinned_snapshot.iter().any(|id| id == &app.desktop_id);
            let button = gtk::Button::new();
            button.add_css_class("start-row-button");
            button.set_tooltip_text(Some(&app.name));

            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row.set_valign(gtk::Align::Center);
            row.set_hexpand(true);

            let icon = papapad_builtin_icon(&app.desktop_id, 36).unwrap_or_else(|| {
                app_icon_widget(app.icon.as_deref(), &app.name, 36, "start-app-fallback-sm")
            });
            let name = gtk::Label::new(Some(&app.name));
            name.add_css_class("start-row-name");
            name.set_halign(gtk::Align::Start);
            name.set_hexpand(true);
            name.set_ellipsize(gtk::pango::EllipsizeMode::End);

            row.append(&icon);
            row.append(&name);
            if is_pinned {
                let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                dot.add_css_class("start-pin-dot");
                dot.set_valign(gtk::Align::Center);
                dot.set_size_request(8, 8);
                row.append(&dot);
            }
            button.set_child(Some(&row));

            self.wire_app_button(&button, &app.desktop_id, is_pinned);
            self.content_box.append(&button);
        }
    }

    fn build_fullscreen_grid(self: &Rc<Self>, list: &[AppEntry], pinned_snapshot: &[String]) {
        let columns = match self.form.get() {
            FormFactor::Desktop => 7,
            FormFactor::Tablet => 5,
        };
        let flow = gtk::FlowBox::new();
        flow.add_css_class("start-apps-flow");
        flow.set_selection_mode(gtk::SelectionMode::None);
        flow.set_homogeneous(true);
        flow.set_column_spacing(12);
        flow.set_row_spacing(16);
        flow.set_max_children_per_line(columns);
        flow.set_min_children_per_line(columns);
        flow.set_valign(gtk::Align::Start);
        flow.set_hexpand(true);

        for app in list {
            let is_pinned = pinned_snapshot.iter().any(|id| id == &app.desktop_id);
            let button = gtk::Button::new();
            button.add_css_class("start-app-button");
            button.set_tooltip_text(Some(&app.name));

            let tile = gtk::Box::new(gtk::Orientation::Vertical, 8);
            tile.set_halign(gtk::Align::Center);
            tile.set_valign(gtk::Align::Center);

            let icon_overlay = gtk::Overlay::new();
            icon_overlay.set_halign(gtk::Align::Center);
            icon_overlay.set_child(Some(
                &papapad_builtin_icon(&app.desktop_id, 52).unwrap_or_else(|| {
                    app_icon_widget(app.icon.as_deref(), &app.name, 52, "start-app-fallback")
                }),
            ));
            if is_pinned {
                let badge = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                badge.add_css_class("start-pin-badge");
                badge.set_halign(gtk::Align::End);
                badge.set_valign(gtk::Align::Start);
                badge.set_size_request(9, 9);
                icon_overlay.add_overlay(&badge);
            }

            let label = gtk::Label::new(Some(&app.name));
            label.add_css_class("start-app-name");
            label.set_wrap(true);
            label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            label.set_lines(2);
            label.set_max_width_chars(12);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.set_justify(gtk::Justification::Center);
            label.set_halign(gtk::Align::Center);

            tile.append(&icon_overlay);
            tile.append(&label);
            button.set_child(Some(&tile));

            self.wire_app_button(&button, &app.desktop_id, is_pinned);
            flow.insert(&button, -1);
        }

        self.content_box.append(&flow);
    }

    fn wire_app_button(self: &Rc<Self>, button: &gtk::Button, desktop_id: &str, is_pinned: bool) {
        // 长按守卫：平板长按弹菜单后松手时不再误触发点击启动应用。
        let long_pressed = Rc::new(Cell::new(false));

        let commands = self.commands.clone();
        let id_click = desktop_id.to_string();
        let weak = Rc::downgrade(self);
        let lp_guard = Rc::clone(&long_pressed);
        button.connect_clicked(move |_| {
            if lp_guard.replace(false) {
                return;
            }
            if let Err(error) = commands.try_send(AppCommand::LaunchApp {
                desktop_id: id_click.clone(),
            }) {
                warn!(%error, desktop_id = %id_click, "发送 LaunchApp 失败");
            }
            if let Some(ui) = weak.upgrade() {
                ui.close();
            }
        });

        let right_click = gtk::GestureClick::new();
        right_click.set_button(3);
        let btn_rc = button.clone();
        let cmds_rc = self.commands.clone();
        let id_rc = desktop_id.to_string();
        let weak_rc = Rc::downgrade(self);
        right_click.connect_pressed(move |_, _, _, _| {
            show_app_context_menu(
                &btn_rc,
                cmds_rc.clone(),
                id_rc.clone(),
                is_pinned,
                weak_rc.clone(),
            );
        });
        button.add_controller(right_click);

        let long_press = gtk::GestureLongPress::new();
        let btn_lp = button.clone();
        let cmds_lp = self.commands.clone();
        let id_lp = desktop_id.to_string();
        let weak_lp = Rc::downgrade(self);
        let lp_flag = Rc::clone(&long_pressed);
        long_press.connect_pressed(move |_, _, _| {
            lp_flag.set(true);
            show_app_context_menu(
                &btn_lp,
                cmds_lp.clone(),
                id_lp.clone(),
                is_pinned,
                weak_lp.clone(),
            );
        });
        button.add_controller(long_press);
    }
}

/// Cairo 绘制「2 · 圆角六角螺母」设置图标（实时跟随 CSS `.start-settings-fab { color }` 适配亮/暗双色）。
fn build_gear_icon() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(22);
    area.set_content_height(22);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.set_draw_func(|area, cr, width, height| {
        let color = area.color();
        let size = width.min(height) as f64;
        if size <= 0.0 {
            return;
        }
        let scale = size / 24.0;
        let ox = (width as f64 - size) * 0.5;
        let oy = (height as f64 - size) * 0.5;
        let _ = cr.save();
        cr.translate(ox, oy);
        cr.scale(scale, scale);
        cr.set_source_rgba(
            color.red() as f64,
            color.green() as f64,
            color.blue() as f64,
            color.alpha() as f64,
        );
        cr.set_line_width(2.0);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);

        // 圆角正六边形（顶部与底部顶点分别位于 -90° / +90°）
        let cx = 12.0;
        let cy = 12.0;
        let radius = 9.7;
        let trim = 2.4; // 每个顶点沿相邻边回退的距离，以贝塞尔圆角平滑过渡
        let mut pts = [(0.0f64, 0.0f64); 6];
        for (i, slot) in pts.iter_mut().enumerate() {
            let angle = -std::f64::consts::FRAC_PI_2 + (i as f64) * (std::f64::consts::TAU / 6.0);
            *slot = (cx + radius * angle.cos(), cy + radius * angle.sin());
        }

        let unit = |a: (f64, f64), b: (f64, f64)| -> (f64, f64) {
            let dx = b.0 - a.0;
            let dy = b.1 - a.1;
            let len = (dx * dx + dy * dy).sqrt().max(1e-6);
            (dx / len, dy / len)
        };

        cr.new_path();
        for i in 0..6 {
            let prev = pts[(i + 5) % 6];
            let curr = pts[i];
            let next = pts[(i + 1) % 6];
            let u_prev = unit(curr, prev);
            let u_next = unit(curr, next);
            let p1 = (curr.0 + u_prev.0 * trim, curr.1 + u_prev.1 * trim);
            let p2 = (curr.0 + u_next.0 * trim, curr.1 + u_next.1 * trim);
            if i == 0 {
                cr.move_to(p1.0, p1.1);
            } else {
                cr.line_to(p1.0, p1.1);
            }
            cr.curve_to(curr.0, curr.1, curr.0, curr.1, p2.0, p2.1);
        }
        cr.close_path();
        let _ = cr.stroke();

        // 中心圆孔
        cr.new_sub_path();
        cr.arc(cx, cy, 3.4, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();
        let _ = cr.restore();
    });
    area
}

fn group_letter(name: &str) -> char {
    let ch = name.chars().find(|c| !c.is_whitespace()).unwrap_or('#');
    if ch.is_ascii_alphabetic() {
        ch.to_ascii_uppercase()
    } else {
        '#'
    }
}

fn show_app_context_menu(
    anchor: &gtk::Button,
    commands: Sender<AppCommand>,
    desktop_id: String,
    is_pinned: bool,
    weak_menu: std::rc::Weak<StartMenuUi>,
) {
    let popover = gtk::Popover::new();
    popover.add_css_class("papapad-context-menu");
    popover.set_has_arrow(false);
    popover.set_autohide(true);
    popover.set_cascade_popdown(true);
    popover.set_parent(anchor);

    let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
    list.set_margin_top(4);
    list.set_margin_bottom(4);
    list.set_margin_start(4);
    list.set_margin_end(4);

    let open_btn = gtk::Button::with_label("打开应用");
    open_btn.add_css_class("context-menu-item");
    {
        let cmds = commands.clone();
        let id = desktop_id.clone();
        let pop = popover.clone();
        let weak = weak_menu.clone();
        open_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(AppCommand::LaunchApp {
                desktop_id: id.clone(),
            });
            pop.popdown();
            if let Some(ui) = weak.upgrade() {
                ui.close();
            }
        });
    }

    let pin_btn = gtk::Button::with_label(if is_pinned {
        "从 Dock 取消固定"
    } else {
        "固定到 Dock"
    });
    pin_btn.add_css_class("context-menu-item");
    {
        let cmds = commands.clone();
        let id = desktop_id.clone();
        let pop = popover.clone();
        pin_btn.connect_clicked(move |_| {
            if let Err(error) = cmds.try_send(AppCommand::TogglePinApp {
                desktop_id: id.clone(),
            }) {
                warn!(%error, desktop_id = %id, "发送 TogglePinApp 失败");
            }
            pop.popdown();
        });
    }

    list.append(&open_btn);
    list.append(&pin_btn);
    popover.set_child(Some(&list));
    popover.connect_closed(|pop| {
        pop.unparent();
    });
    popover.popup();
}

fn app_icon_widget(
    icon: Option<&str>,
    fallback_text: &str,
    size: i32,
    fallback_class: &str,
) -> gtk::Widget {
    if let Some(icon) = icon.filter(|icon| !icon.is_empty()) {
        let image = if icon.starts_with('/') {
            gtk::Image::from_file(Path::new(icon))
        } else {
            gtk::Image::from_icon_name(icon)
        };
        image.set_pixel_size(size);
        image.set_size_request(size, size);
        image.upcast::<gtk::Widget>()
    } else {
        let first = fallback_text
            .chars()
            .find(|ch| !ch.is_whitespace())
            .unwrap_or('?');
        let badge = gtk::Label::new(Some(&first.to_string()));
        badge.add_css_class(fallback_class);
        badge.set_size_request(size, size);
        badge.set_halign(gtk::Align::Center);
        badge.set_valign(gtk::Align::Center);
        badge.set_xalign(0.5);
        badge.set_yalign(0.5);
        badge.upcast::<gtk::Widget>()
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

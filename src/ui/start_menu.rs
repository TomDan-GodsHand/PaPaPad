//! PaPaPad 开始菜单（Fluent 2 重设计）。
//!
//! 结构：全屏 `Layer::Overlay` 表面，但按当前形态与 Dock 位置**动态留出**顶栏 / Dock 区域
//! （用 layer-shell 四边 margin 收缩表面），保证顶栏与 Dock 始终露出、可点击。
//! 继承两种应用展现形态（`dock.start_menu_layout` 实时切换）：
//! - `Column`：居中单列 A–Z 分组；
//! - `Fullscreen`：全屏图标网格。
//!
//! 交互：打开**不自动聚焦**搜索框；关闭再打开**清空**搜索；搜索历史 + 联想；
//! 左下角竖排三个 papapad 应用（设置 / 日历 / 应用中心）纯图标，悬停 tooltip，点击直达。

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::{info, warn};

use crate::core::config::{DockPosition, StartMenuLayout};
use crate::core::state::{AppEntry, FormFactor};
use crate::protocol::AppCommand;
use crate::ui::dock::papapad_builtin_icon;
use crate::ui::metrics::DOCK_HEIGHT;

/// 搜索历史最多保留条数。
const MAX_HISTORY: usize = 8;

/// 搜索联想下拉最多展示条数。
const MAX_SUGGESTIONS: usize = 6;

/// 左下角常驻的三个 papapad 应用（按从上到下顺序）。
const PAPAPAD_APPS: &[(&str, &str)] = &[
    ("papapad-settings.desktop", "PaPaPad 设置"),
    ("papapad-calendar.desktop", "PaPaPad 日历"),
    ("papapad-store.desktop", "PaPaPad 应用中心"),
];

pub struct StartMenuUi {
    window: gtk::ApplicationWindow,
    container: gtk::Box,
    header: gtk::Box,
    search: gtk::SearchEntry,
    history_box: gtk::Box,
    suggest_box: gtk::Box,
    content_box: gtk::Box,
    apps: RefCell<Vec<AppEntry>>,
    pinned: RefCell<Vec<String>>,
    history: RefCell<Vec<String>>,
    layout: Cell<StartMenuLayout>,
    open: Cell<bool>,
    form: Cell<FormFactor>,
    /// 顶栏在桌面 / 平板形态下的高度（来自 `config.topbar`）。
    topbar_desktop_h: Cell<i32>,
    topbar_tablet_h: Cell<i32>,
    dock_position: Cell<DockPosition>,
    /// 搜索历史下拉是否展开。
    history_open: Cell<bool>,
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
            // 四边锚定后，通过 margin 精确收缩出「内容区」，把顶栏 / Dock 留出来。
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

        // 内容区遮罩（只覆盖收缩后的内容区，不含顶栏 / Dock 两条）
        let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
        backdrop.add_css_class("start-menu-backdrop");
        backdrop.set_hexpand(true);
        backdrop.set_vexpand(true);

        let container = gtk::Box::new(gtk::Orientation::Vertical, 12);
        container.add_css_class("start-menu-container");
        container.set_halign(gtk::Align::Fill);
        container.set_hexpand(true);
        container.set_valign(gtk::Align::Fill);
        container.set_vexpand(true);

        // ── 顶栏：搜索框 + 关闭 ─────────────────────────────────────────────
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        header.add_css_class("start-header");
        let search = gtk::SearchEntry::new();
        search.add_css_class("start-search");
        search.set_placeholder_text(Some("搜索应用…"));
        search.set_hexpand(true);

        let close = gtk::Button::with_label("✕");
        close.add_css_class("start-close");
        close.set_tooltip_text(Some("关闭开始菜单"));
        header.append(&search);
        header.append(&close);

        // ── 搜索历史下拉（默认隐藏，聚焦搜索框且查询为空时展开） ────────────────
        let history_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        history_box.add_css_class("start-history");
        history_box.set_visible(false);

        // ── 搜索联想下拉（查询非空时展示匹配应用，点击直接启动） ──────────────────
        let suggest_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        suggest_box.add_css_class("start-suggest");
        suggest_box.set_visible(false);

        // ── 滚动区（隐藏滚动条，平板惯性触控） ───────────────────────────────
        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::External);
        scrolled.set_kinetic_scrolling(true);
        scrolled.set_propagate_natural_height(false);
        scrolled.set_vexpand(true);
        scrolled.set_hexpand(true);
        scrolled.add_css_class("start-scroll");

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
        container.append(&history_box);
        container.append(&suggest_box);
        container.append(&scrolled);

        // ── 左下角竖排三个 papapad 应用（纯图标 / 无底色 / tooltip） ──────────
        let corner_rail = gtk::Box::new(gtk::Orientation::Vertical, 6);
        corner_rail.add_css_class("start-corner-rail");
        corner_rail.set_halign(gtk::Align::Start);
        corner_rail.set_valign(gtk::Align::End);
        corner_rail.set_margin_start(24);
        corner_rail.set_margin_bottom(24);

        let mut corner_buttons = Vec::new();
        for &(desktop_id, title) in PAPAPAD_APPS {
            let btn = gtk::Button::new();
            btn.add_css_class("start-corner-btn");
            btn.set_tooltip_text(Some(title));
            if let Some(icon) = papapad_builtin_icon(desktop_id, 26) {
                btn.set_child(Some(&icon));
            } else {
                let label = gtk::Label::new(Some(title));
                btn.set_child(Some(&label));
            }
            corner_rail.append(&btn);
            corner_buttons.push(btn);
        }

        root.set_child(Some(&backdrop));
        root.add_overlay(&container);
        root.add_overlay(&corner_rail);
        window.set_child(Some(&root));

        let ui = Rc::new(Self {
            window,
            container,
            header,
            search,
            history_box,
            suggest_box,
            content_box,
            apps: RefCell::new(Vec::new()),
            pinned: RefCell::new(initial_pinned),
            history: RefCell::new(Self::load_history()),
            layout: Cell::new(initial_layout),
            open: Cell::new(false),
            form: Cell::new(FormFactor::Desktop),
            topbar_desktop_h: Cell::new(30),
            topbar_tablet_h: Cell::new(34),
            dock_position: Cell::new(DockPosition::Bottom),
            history_open: Cell::new(false),
            commands,
        });
        ui.apply_container_geometry();
        ui.apply_insets();

        // ── 搜索：先接线，后重绘 ─────────────────────────────────────────────
        let weak = Rc::downgrade(&ui);
        ui.search.connect_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                if ui.search.text().trim().is_empty() {
                    if ui.search.has_focus() {
                        ui.history_open.set(true);
                    }
                } else {
                    ui.history_open.set(false);
                }
                ui.rebuild();
                ui.rebuild_history_ui();
            }
        });

        let weak = Rc::downgrade(&ui);
        ui.search.connect_activate(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.commit_query();
            }
        });

        let weak = Rc::downgrade(&ui);
        ui.search.connect_stop_search(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.close();
            }
        });

        // 搜索框获焦且为空时展开搜索历史
        let focus_controller = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(&ui);
        focus_controller.connect_enter(move |_| {
            if let Some(ui) = weak.upgrade() {
                if ui.search.text().trim().is_empty() {
                    ui.show_history();
                }
            }
        });
        ui.search.add_controller(focus_controller);

        let weak = Rc::downgrade(&ui);
        close.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.close();
            }
        });

        // 左下角三个图标：点击直达
        for (index, button) in corner_buttons.iter().enumerate() {
            let (desktop_id, _title) = PAPAPAD_APPS[index];
            let desktop_id = desktop_id.to_string();
            let commands = ui.commands.clone();
            let weak = Rc::downgrade(&ui);
            let button = button.clone();
            button.connect_clicked(move |_| {
                if let Err(error) = commands.try_send(AppCommand::LaunchApp {
                    desktop_id: desktop_id.clone(),
                }) {
                    warn!(%error, desktop_id = %desktop_id, "从开始菜单左下角启动 papapad 应用失败");
                }
                if let Some(ui) = weak.upgrade() {
                    ui.close();
                }
            });
        }

        let key_controller = gtk::EventControllerKey::new();
        key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&ui);
        key_controller.connect_key_pressed(move |_, keyval, _, state| {
            if keyval == gtk::gdk::Key::Escape {
                if let Some(ui) = weak.upgrade() {
                    ui.close();
                    return gtk::glib::Propagation::Stop;
                }
                return gtk::glib::Propagation::Proceed;
            }
            // 未主动聚焦搜索框时，直接敲字母/数字等可打印字符 → 立即聚焦搜索框并输入。
            if let Some(ui) = weak.upgrade() {
                if !ui.search.has_focus() {
                    let blocked = state.intersects(
                        gtk::gdk::ModifierType::CONTROL_MASK
                            | gtk::gdk::ModifierType::ALT_MASK
                            | gtk::gdk::ModifierType::SUPER_MASK
                            | gtk::gdk::ModifierType::META_MASK,
                    );
                    if !blocked {
                        if let Some(ch) = keyval.to_unicode() {
                            if !ch.is_control() {
                                ui.focus_search_and_type(ch);
                                return gtk::glib::Propagation::Stop;
                            }
                        }
                    }
                }
            }
            gtk::glib::Propagation::Proceed
        });
        ui.window.add_controller(key_controller);

        // Column 形态下点击列左右空白关闭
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
            self.apply_insets();
            self.apply_container_geometry();
            // 打开时不自动聚焦搜索框；确保搜索内容与历史下拉是干净的。
            self.search.set_text("");
            self.hide_history();
            self.suggest_box.set_visible(false);
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
            self.window.present();
            gtk::prelude::GtkWindowExt::set_focus(&self.window, None::<&gtk::Widget>);
            self.rebuild();
            info!("开始菜单打开");
        }
    }

    pub fn close(&self) {
        if self.open.replace(false) {
            // 关闭后清空搜索文本，下次打开不保留。
            self.search.set_text("");
            self.hide_history();
            self.suggest_box.set_visible(false);
            gtk::prelude::GtkWindowExt::set_focus(&self.window, None::<&gtk::Widget>);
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

    /// 顶栏高度（桌面 / 平板）与 Dock 停靠位置。配置热更新或形态切换时调用。
    pub fn set_reserved(
        self: &Rc<Self>,
        topbar_desktop: i32,
        topbar_tablet: i32,
        dock_position: DockPosition,
    ) {
        self.topbar_desktop_h.set(topbar_desktop.max(0));
        self.topbar_tablet_h.set(topbar_tablet.max(0));
        self.dock_position.set(dock_position);
        self.apply_insets();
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
        self.apply_insets();
        self.apply_container_geometry();
        self.rebuild();
    }

    /// 动态计算四边留白：顶栏只在平板形态可见（高度取 tablet_height），
    /// Dock 只在桌面形态可见（厚度取 `DOCK_HEIGHT`），停靠边决定留哪条边。
    fn apply_insets(&self) {
        let form = self.form.get();
        let insets = reserved_insets(
            form,
            self.topbar_desktop_h.get(),
            self.topbar_tablet_h.get(),
            self.dock_position.get(),
        );
        self.window.set_margin(Edge::Top, insets.top);
        self.window.set_margin(Edge::Bottom, insets.bottom);
        self.window.set_margin(Edge::Left, insets.left);
        self.window.set_margin(Edge::Right, insets.right);
    }

    fn apply_container_geometry(&self) {
        let tablet = self.form.get() == FormFactor::Tablet;
        self.container.set_halign(gtk::Align::Fill);
        self.container.set_hexpand(true);
        self.container.set_size_request(-1, -1);
        self.container.set_margin_top(if tablet { 16 } else { 18 });
        match self.layout.get() {
            StartMenuLayout::Column => {
                let col_w = if tablet { 440 } else { 400 };
                self.container.set_margin_start(0);
                self.container.set_margin_end(0);
                self.container.set_margin_bottom(24);
                self.header.set_halign(gtk::Align::Center);
                self.header.set_size_request(col_w, -1);
                self.history_box.set_halign(gtk::Align::Center);
                self.history_box.set_size_request(col_w, -1);
                self.suggest_box.set_halign(gtk::Align::Center);
                self.suggest_box.set_size_request(col_w, -1);
                self.content_box.set_halign(gtk::Align::Center);
                self.content_box.set_hexpand(false);
                self.content_box.set_size_request(col_w, -1);
            }
            StartMenuLayout::Fullscreen => {
                let pad = if tablet { 32 } else { 64 };
                self.container.set_margin_start(pad);
                self.container.set_margin_end(pad);
                // 留出左下角三个 papapad 图标（约 3×40 + 2×6 + 24）的高度
                self.container.set_margin_bottom(150);
                self.header.set_halign(gtk::Align::Center);
                self.header.set_size_request(if tablet { 420 } else { 480 }, -1);
                self.history_box.set_halign(gtk::Align::Center);
                self.history_box.set_size_request(if tablet { 420 } else { 480 }, -1);
                self.suggest_box.set_halign(gtk::Align::Center);
                self.suggest_box.set_size_request(if tablet { 420 } else { 480 }, -1);
                self.content_box.set_halign(gtk::Align::Fill);
                self.content_box.set_hexpand(true);
                self.content_box.set_size_request(-1, -1);
            }
        }
    }

    fn filtered_sorted_apps(&self) -> Vec<AppEntry> {
        let query = self.search.text().to_string().trim().to_lowercase();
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

    /// 回车提交搜索：记录历史并启动首个匹配。
    fn commit_query(self: &Rc<Self>) {
        let query = self.search.text().trim().to_string();
        if query.is_empty() {
            return;
        }
        let Some(app) = self.filtered_sorted_apps().first().cloned() else {
            return;
        };
        self.push_history(&query);
        if let Err(error) = self.commands.try_send(AppCommand::LaunchApp {
            desktop_id: app.desktop_id.clone(),
        }) {
            warn!(%error, desktop_id = %app.desktop_id, "回车启动应用失败");
        }
        self.close();
    }

    /// 点击搜索结果启动前，把当前查询记入历史。
    fn record_query(&self) {
        let query = self.search.text().trim().to_string();
        if !query.is_empty() {
            self.push_history(&query);
        }
    }

    fn push_history(&self, query: &str) {
        let q = query.trim();
        if q.is_empty() {
            return;
        }
        {
            let mut history = self.history.borrow_mut();
            history.retain(|h| !h.eq_ignore_ascii_case(q));
            history.insert(0, q.to_string());
            history.truncate(MAX_HISTORY);
        }
        self.save_history();
        self.rebuild_history_ui();
    }

    fn show_history(&self) {
        self.history_open.set(true);
        self.rebuild_history_ui();
    }

    fn hide_history(&self) {
        self.history_open.set(false);
        self.history_box.set_visible(false);
    }

    fn rebuild_history_ui(&self) {
        while let Some(child) = self.history_box.first_child() {
            self.history_box.remove(&child);
        }
        let query_empty = self.search.text().trim().is_empty();
        let history = self.history.borrow().clone();
        let visible = self.history_open.get() && query_empty && !history.is_empty();
        self.history_box.set_visible(visible);
        if !visible {
            return;
        }
        let title = gtk::Label::new(Some("最近搜索"));
        title.add_css_class("start-history-title");
        title.set_halign(gtk::Align::Start);
        self.history_box.append(&title);
        for entry in history {
            let row = gtk::Button::new();
            row.add_css_class("start-history-row");
            row.set_tooltip_text(Some("填入搜索"));
            let label = gtk::Label::new(Some(&entry));
            label.add_css_class("start-history-label");
            label.set_halign(gtk::Align::Start);
            label.set_hexpand(true);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            row.set_child(Some(&label));
            let search = self.search.clone();
            let entry_for_click = entry.clone();
            row.connect_clicked(move |_| {
                search.set_text(&entry_for_click);
                search.set_position(-1);
            });
            self.history_box.append(&row);
        }
    }

    fn history_path() -> PathBuf {
        if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
            if !dir.is_empty() {
                return PathBuf::from(dir).join("papapad").join("search_history.txt");
            }
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join(".local")
            .join("share")
            .join("papapad")
            .join("search_history.txt")
    }

    fn load_history() -> Vec<String> {
        let path = Self::history_path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Vec::new();
        };
        text.lines()
            .map(|line| line.trim().to_string())
            .filter(|line| !line.is_empty())
            .take(MAX_HISTORY)
            .collect()
    }

    fn save_history(&self) {
        let history = self.history.borrow().clone();
        let path = Self::history_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = std::fs::write(&path, history.join("\n")) {
            warn!(path = %path.display(), %error, "保存搜索历史失败");
        }
    }

    fn rebuild(self: &Rc<Self>) {
        while let Some(child) = self.content_box.first_child() {
            self.content_box.remove(&child);
        }

        let query_empty = self.search.text().trim().is_empty();
        let mut list = self.filtered_sorted_apps();
        if query_empty {
            // 默认视图不重复展示左下角常驻的三个 papapad 应用（搜索时仍可命中）。
            list.retain(|app| !is_papapad_corner(&app.desktop_id));
        }
        let pinned_snapshot = self.pinned.borrow().clone();

        match self.layout.get() {
            StartMenuLayout::Column => self.build_column_list(&list, &pinned_snapshot),
            StartMenuLayout::Fullscreen => self.build_fullscreen_grid(&list, &pinned_snapshot),
        }

        if list.is_empty() {
            let text = if query_empty {
                "没有找到应用"
            } else {
                "无匹配应用"
            };
            let empty = gtk::Label::new(Some(text));
            empty.add_css_class("start-empty");
            empty.set_halign(gtk::Align::Center);
            self.content_box.append(&empty);
        }
        self.rebuild_suggestions();
    }

    /// 未主动聚焦搜索框时，直接键入字符：聚焦搜索框并把该字符追加进查询。
    fn focus_search_and_type(&self, ch: char) {
        let mut text = self.search.text().to_string();
        text.push(ch);
        self.search.set_text(&text);
        self.search.set_position(-1);
        self.search.grab_focus();
    }

    /// 重建搜索框下方的联想下拉：查询为空时隐藏；否则列出最多 N 个匹配应用。
    fn rebuild_suggestions(self: &Rc<Self>) {
        while let Some(child) = self.suggest_box.first_child() {
            self.suggest_box.remove(&child);
        }
        let query = self.search.text().trim().to_string();
        if query.is_empty() {
            self.suggest_box.set_visible(false);
            return;
        }
        let matches = self.filtered_sorted_apps();
        if matches.is_empty() {
            self.suggest_box.set_visible(false);
            return;
        }
        for app in matches.iter().take(MAX_SUGGESTIONS) {
            let row = gtk::Button::new();
            row.add_css_class("start-suggest-row");
            row.set_tooltip_text(Some(&app.name));
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            line.set_valign(gtk::Align::Center);
            line.set_hexpand(true);
            let icon = papapad_builtin_icon(&app.desktop_id, 24).unwrap_or_else(|| {
                app_icon_widget(app.icon.as_deref(), &app.name, 24, "start-app-fallback-sm")
            });
            let name = gtk::Label::new(Some(&app.name));
            name.add_css_class("start-suggest-label");
            name.set_halign(gtk::Align::Start);
            name.set_hexpand(true);
            name.set_ellipsize(gtk::pango::EllipsizeMode::End);
            line.append(&icon);
            line.append(&name);
            row.set_child(Some(&line));

            let commands = self.commands.clone();
            let desktop_id = app.desktop_id.clone();
            let query_for_history = query.clone();
            let weak = Rc::downgrade(self);
            row.connect_clicked(move |_| {
                if let Err(error) = commands.try_send(AppCommand::LaunchApp {
                    desktop_id: desktop_id.clone(),
                }) {
                    warn!(%error, desktop_id = %desktop_id, "从搜索联想启动应用失败");
                }
                if let Some(ui) = weak.upgrade() {
                    ui.push_history(&query_for_history);
                    ui.close();
                }
            });
            self.suggest_box.append(&row);
        }
        self.suggest_box.set_visible(true);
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

            let icon = papapad_builtin_icon(&app.desktop_id, 32).unwrap_or_else(|| {
                app_icon_widget(app.icon.as_deref(), &app.name, 32, "start-app-fallback-sm")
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
                &papapad_builtin_icon(&app.desktop_id, 48).unwrap_or_else(|| {
                    app_icon_widget(app.icon.as_deref(), &app.name, 48, "start-app-fallback")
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
                ui.record_query();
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

fn is_papapad_corner(desktop_id: &str) -> bool {
    PAPAPAD_APPS.iter().any(|(id, _)| *id == desktop_id)
}

/// 开始菜单表面四边留白（px）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Insets {
    top: i32,
    bottom: i32,
    left: i32,
    right: i32,
}

/// 动态留白：平板形态露出顶栏（高度取 `tablet_height`），桌面形态露出 Dock
/// （厚度取 `DOCK_HEIGHT`，停在哪个边就留哪个边）。桌面形态顶栏隐藏、平板形态
/// Dock 隐藏，因此两者互不叠加。
fn reserved_insets(
    form: FormFactor,
    topbar_desktop: i32,
    topbar_tablet: i32,
    dock_position: DockPosition,
) -> Insets {
    let topbar_h = match form {
        FormFactor::Desktop => topbar_desktop.max(0),
        FormFactor::Tablet => topbar_tablet.max(0),
    };
    let mut insets = Insets {
        top: 0,
        bottom: 0,
        left: 0,
        right: 0,
    };
    if form == FormFactor::Tablet {
        insets.top = topbar_h;
    }
    if form == FormFactor::Desktop {
        match dock_position {
            DockPosition::Bottom => insets.bottom = DOCK_HEIGHT,
            DockPosition::Top => insets.top += DOCK_HEIGHT,
            DockPosition::Left => insets.left = DOCK_HEIGHT,
            DockPosition::Right => insets.right = DOCK_HEIGHT,
        }
    }
    insets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_reserves_visible_dock_on_its_edge() {
        assert_eq!(
            reserved_insets(FormFactor::Desktop, 30, 34, DockPosition::Bottom),
            Insets { top: 0, bottom: DOCK_HEIGHT, left: 0, right: 0 }
        );
        assert_eq!(
            reserved_insets(FormFactor::Desktop, 30, 34, DockPosition::Top),
            Insets { top: DOCK_HEIGHT, bottom: 0, left: 0, right: 0 }
        );
        assert_eq!(
            reserved_insets(FormFactor::Desktop, 30, 34, DockPosition::Left),
            Insets { top: 0, bottom: 0, left: DOCK_HEIGHT, right: 0 }
        );
        assert_eq!(
            reserved_insets(FormFactor::Desktop, 30, 34, DockPosition::Right),
            Insets { top: 0, bottom: 0, left: 0, right: DOCK_HEIGHT }
        );
    }

    #[test]
    fn tablet_reserves_only_topbar_and_ignores_dock_position() {
        for position in [
            DockPosition::Bottom,
            DockPosition::Top,
            DockPosition::Left,
            DockPosition::Right,
        ] {
            assert_eq!(
                reserved_insets(FormFactor::Tablet, 30, 34, position),
                Insets { top: 34, bottom: 0, left: 0, right: 0 }
            );
        }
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

fn group_letter(name: &str) -> char {
    let ch = name.chars().find(|c| !c.is_whitespace()).unwrap_or('#');
    if ch.is_ascii_alphabetic() {
        ch.to_ascii_uppercase()
    } else {
        '#'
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

//! Dock 最简原型（图标版）：居中、透明背景。
//! 内容只有：开始按钮 + 手动固定的快捷方式 + 当前开启的软件。
//! 开启的软件只显示图标，同一 app_id 的多个窗口折叠为一个图标并用数字角标表示数量。
//!
//! 图标点击语义（直接跳转窗口，无最小化）：
//! - 该应用有多个窗口且当前已聚焦 → 依次切换到下一个窗口
//! - 其他情况 → 直接聚焦/跳转到该应用的窗口

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use chrono::Local;
use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::{info, warn};

use crate::core::config::{Config, DockPosition, WindowScope, format_clock};
use crate::core::state::{AppEntry, AppState, FormFactor, NiriWindow, TrayItem, TrayMenuEntry};
use crate::protocol::AppCommand;
use crate::ui::calendar_popup::CalendarPopup;
use crate::ui::center_panel::{CenterPage, CenterPanelUi};
use crate::ui::desktop_menu::build_context_menu_item;
use crate::ui::metrics::{CONTEXT_MENU_LIST_SPACING, DOCK_HEIGHT};
use crate::ui::start_menu::StartMenuUi;
use crate::ui::topbar::{
    build_tray_button, draw_battery_icon, draw_bluetooth_icon, populate_dbusmenu_box,
    show_tray_popover, sort_tray_items, tray_item_is_hidden,
};

/// Dock 呼出 / 折叠的滑动动画时长。
const DOCK_ANIM_MS: u64 = 200;
/// 平板边缘呼出后临时显示的时长，超时自动折叠。
const DOCK_TEMP_SHOW: Duration = Duration::from_secs(4);

fn dock_transition_type(position: DockPosition) -> gtk::RevealerTransitionType {
    match position {
        DockPosition::Bottom => gtk::RevealerTransitionType::SlideUp,
        DockPosition::Top => gtk::RevealerTransitionType::SlideDown,
        DockPosition::Left => gtk::RevealerTransitionType::SlideRight,
        DockPosition::Right => gtk::RevealerTransitionType::SlideLeft,
    }
}

pub struct DockUi {
    window: gtk::ApplicationWindow,
    hint_window: gtk::ApplicationWindow,
    hint_btn: gtk::Button,
    revealer: gtk::Revealer,
    center_box: gtk::CenterBox,
    content: gtk::Box,
    pinned_box: gtk::Box,
    windows_box: gtk::Box,
    system_area: gtk::Box,
    tray_box: gtk::Box,
    status_box: gtk::Box,
    tray_anchors: RefCell<HashMap<String, gtk::Button>>,
    notif_btn: gtk::Button,
    notif_dot: gtk::Box,
    wifi_icon: gtk::Image,
    bluetooth_area: gtk::DrawingArea,
    bt_connected: Rc<Cell<bool>>,
    battery_area: gtk::DrawingArea,
    battery_pct: Rc<Cell<u8>>,
    battery_charging: Rc<Cell<bool>>,
    show_battery_pct: Rc<Cell<bool>>,
    clock_label: gtk::Label,
    start_menu: Rc<StartMenuUi>,
    commands: Sender<AppCommand>,
    pinned: RefCell<Vec<String>>,
    position: Cell<DockPosition>,
    vertical: Cell<bool>,
    exclusive_zone: i32,
    layer_shell: bool,
    /// 当前是否桌面形态（桌面常驻显示）。
    desktop: Cell<bool>,
    /// 平板形态下是否处于临时呼出状态。
    revealed: Cell<bool>,
    reveal_generation: Cell<u64>,
}

impl DockUi {
    pub fn new(
        app: &gtk::Application,
        commands: Sender<AppCommand>,
        start_menu: Rc<StartMenuUi>,
        calendar_popup: Rc<CalendarPopup>,
        center_panel: Rc<CenterPanelUi>,
        config: &Config,
        theme_class: &str,
    ) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad Dock"));
        window.set_decorated(false);
        let position = config.dock.position;
        let vertical = matches!(position, DockPosition::Left | DockPosition::Right);
        window.add_css_class("papapad-surface");
        window.add_css_class("dock-window");
        window.add_css_class("mode-desktop");
        window.add_css_class(theme_class);
        window.add_css_class("text-on-dark");
        window.add_css_class(if vertical {
            "dock-vertical"
        } else {
            "dock-horizontal"
        });

        let layer_shell = gtk4_layer_shell::is_supported();
        let exclusive_zone = DOCK_HEIGHT;
        if layer_shell {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-dock"));
            window.set_layer(Layer::Top);
            match position {
                DockPosition::Bottom => {
                    window.set_anchor(Edge::Bottom, true);
                    window.set_anchor(Edge::Left, true);
                    window.set_anchor(Edge::Right, true);
                }
                DockPosition::Top => {
                    window.set_anchor(Edge::Top, true);
                    window.set_anchor(Edge::Left, true);
                    window.set_anchor(Edge::Right, true);
                }
                DockPosition::Left => {
                    window.set_anchor(Edge::Left, true);
                    window.set_anchor(Edge::Top, true);
                    window.set_anchor(Edge::Bottom, true);
                }
                DockPosition::Right => {
                    window.set_anchor(Edge::Right, true);
                    window.set_anchor(Edge::Top, true);
                    window.set_anchor(Edge::Bottom, true);
                }
            }
            window.set_keyboard_mode(KeyboardMode::None);
            window.set_exclusive_zone(exclusive_zone);
        }

        // 整个 Dock 内容按停靠方向动态居中；桌面模式系统区（托盘/状态/时钟）放在末尾（最下/最右）。
        let content_orientation = if vertical {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        };
        let center = gtk::CenterBox::new();
        center.set_orientation(content_orientation);
        center.add_css_class("dock-center");
        center.set_hexpand(true);
        center.set_vexpand(true);
        if vertical {
            center.set_size_request(DOCK_HEIGHT, -1);
        } else {
            center.set_size_request(-1, DOCK_HEIGHT);
        }
        let content = gtk::Box::new(content_orientation, 6);
        content.add_css_class("dock-frame");
        content.set_halign(gtk::Align::Center);
        content.set_valign(gtk::Align::Center);

        let start_button = gtk::Button::new();
        start_button.set_child(Some(&build_start_icon()));
        start_button.add_css_class("dock-button");
        start_button.add_css_class("dock-start");
        start_button.set_tooltip_text(Some("开始菜单"));
        let menu = Rc::clone(&start_menu);
        start_button.connect_clicked(move |_| menu.toggle());

        let overview_button = gtk::Button::new();
        overview_button.set_child(Some(&build_overview_icon()));
        overview_button.add_css_class("dock-button");
        overview_button.add_css_class("dock-overview");
        overview_button.set_tooltip_text(Some("多任务总览（可拖拽窗口换工作区）"));
        {
            let cmds = commands.clone();
            overview_button.connect_clicked(move |_| {
                if let Err(error) = cmds.try_send(AppCommand::ToggleOverview) {
                    warn!(%error, "从 Dock 打开 Overview 失败");
                }
            });
        }

        let pinned_box = gtk::Box::new(content_orientation, 4);
        pinned_box.add_css_class("dock-pinned");
        let windows_box = gtk::Box::new(content_orientation, 4);
        windows_box.add_css_class("dock-windows");

        content.append(&start_button);
        content.append(&overview_button);
        content.append(&pinned_box);
        content.append(&windows_box);
        center.set_center_widget(Some(&content));

        // ── 桌面模式末尾系统区：托盘（≤4+折叠） / 状态（≤3） / 时钟 ─────
        let system_area = gtk::Box::new(content_orientation, 6);
        system_area.add_css_class("dock-system-area");
        system_area.set_halign(gtk::Align::Center);
        system_area.set_valign(gtk::Align::Center);

        let tray_box = gtk::Box::new(content_orientation, 2);
        tray_box.add_css_class("dock-tray");
        tray_box.set_halign(gtk::Align::Center);
        tray_box.set_valign(gtk::Align::Center);
        tray_box.set_visible(false);

        let wifi_icon = gtk::Image::from_icon_name("network-wireless-signal-none-symbolic");
        wifi_icon.set_pixel_size(16);
        wifi_icon.add_css_class("status-icon");
        let bt_connected = Rc::new(Cell::new(false));
        let bluetooth_area = gtk::DrawingArea::new();
        bluetooth_area.add_css_class("status-icon");
        bluetooth_area.set_content_width(18);
        bluetooth_area.set_content_height(16);
        bluetooth_area.set_halign(gtk::Align::Center);
        bluetooth_area.set_valign(gtk::Align::Center);
        bluetooth_area.set_visible(false);
        {
            let connected = Rc::clone(&bt_connected);
            bluetooth_area.set_draw_func(move |area, cr, _w, _h| {
                draw_bluetooth_icon(area, cr, connected.get());
            });
        }
        let show_battery_pct = Rc::new(Cell::new(config.topbar.show_battery_percentage));
        let battery_pct = Rc::new(Cell::new(0u8));
        let battery_charging = Rc::new(Cell::new(false));
        let battery_area = gtk::DrawingArea::new();
        battery_area.add_css_class("status-icon");
        battery_area.set_content_width(32);
        battery_area.set_content_height(16);
        battery_area.set_halign(gtk::Align::Center);
        battery_area.set_valign(gtk::Align::Center);
        {
            let show_pct = Rc::clone(&show_battery_pct);
            let pct_cell = Rc::clone(&battery_pct);
            let charging_cell = Rc::clone(&battery_charging);
            battery_area.set_draw_func(move |area, cr, _w, _h| {
                draw_battery_icon(area, cr, pct_cell.get(), charging_cell.get(), show_pct.get());
            });
        }
        let status_box = gtk::Box::new(content_orientation, 4);
        status_box.add_css_class("dock-status");
        status_box.set_halign(gtk::Align::Center);
        status_box.set_valign(gtk::Align::Center);
        status_box.append(&wifi_icon);
        status_box.append(&bluetooth_area);
        status_box.append(&battery_area);

        let status_btn = gtk::Button::new();
        status_btn.add_css_class("dock-button");
        status_btn.add_css_class("dock-status-btn");
        status_btn.set_tooltip_text(Some("控制中心"));
        status_btn.set_child(Some(&status_box));
        {
            let cp = Rc::clone(&center_panel);
            let pop = Rc::clone(&calendar_popup);
            let sm = Rc::clone(&start_menu);
            status_btn.connect_clicked(move |_| {
                pop.hide();
                sm.close();
                cp.toggle(CenterPage::Control);
            });
        }

        let clock_label = gtk::Label::new(Some(""));
        clock_label.add_css_class("dock-clock-label");
        clock_label.set_justify(gtk::Justification::Center);
        clock_label.set_xalign(0.5);
        clock_label.set_halign(gtk::Align::Center);
        clock_label.set_valign(gtk::Align::Center);

        let clock_btn = gtk::Button::new();
        clock_btn.add_css_class("dock-button");
        clock_btn.add_css_class("dock-clock-btn");
        clock_btn.set_tooltip_text(Some("点击打开日历"));
        clock_btn.set_child(Some(&clock_label));
        {
            let pop = Rc::clone(&calendar_popup);
            let cp = Rc::clone(&center_panel);
            let sm = Rc::clone(&start_menu);
            clock_btn.connect_clicked(move |_| {
                cp.close();
                sm.close();
                pop.toggle();
            });
        }

        let notif_icon = gtk::Image::from_icon_name("preferences-system-notifications-symbolic");
        notif_icon.set_pixel_size(16);
        notif_icon.add_css_class("status-icon");
        let notif_dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        notif_dot.add_css_class("dock-notif-dot");
        notif_dot.set_halign(gtk::Align::End);
        notif_dot.set_valign(gtk::Align::Start);
        notif_dot.set_visible(false);
        let notif_overlay = gtk::Overlay::new();
        notif_overlay.set_child(Some(&notif_icon));
        notif_overlay.add_overlay(&notif_dot);
        let notif_btn = gtk::Button::new();
        notif_btn.add_css_class("dock-button");
        notif_btn.add_css_class("dock-notif-btn");
        notif_btn.set_tooltip_text(Some("通知中心"));
        notif_btn.set_child(Some(&notif_overlay));
        notif_btn.set_visible(false);
        {
            let cp = Rc::clone(&center_panel);
            let pop = Rc::clone(&calendar_popup);
            let sm = Rc::clone(&start_menu);
            notif_btn.connect_clicked(move |_| {
                pop.hide();
                sm.close();
                cp.toggle(CenterPage::Notifications);
            });
        }

        system_area.append(&tray_box);
        system_area.append(&notif_btn);
        system_area.append(&status_btn);
        system_area.append(&clock_btn);
        center.set_end_widget(Some(&system_area));
        // Revealer 负责呼出 / 折叠滑动动画；折叠后窗口高度为 0，不遮挡触控。
        let revealer = gtk::Revealer::new();
        revealer.set_transition_type(dock_transition_type(position));
        revealer.set_transition_duration(DOCK_ANIM_MS as u32);
        revealer.set_reveal_child(true);
        revealer.set_child(Some(&center));
        window.set_child(Some(&revealer));

        // ── 平板模式隐藏 Dock 时的边缘提示条（点击也可直接呼出） ────────
        let hint_window = gtk::ApplicationWindow::new(app);
        hint_window.set_title(Some("PaPaPad Dock 提示条"));
        hint_window.set_decorated(false);
        hint_window.add_css_class("papapad-surface");
        hint_window.add_css_class("dock-hint-window");
        hint_window.add_css_class(theme_class);
        hint_window.set_visible(false);
        if layer_shell {
            hint_window.init_layer_shell();
            hint_window.set_namespace(Some("papapad-dock-hint"));
            hint_window.set_layer(Layer::Overlay);
            hint_window.set_keyboard_mode(KeyboardMode::None);
            hint_window.set_exclusive_zone(0);
            match config.dock.position {
                DockPosition::Bottom => {
                    hint_window.set_anchor(Edge::Bottom, true);
                    hint_window.set_margin(Edge::Bottom, 4);
                }
                DockPosition::Top => {
                    hint_window.set_anchor(Edge::Top, true);
                    hint_window.set_margin(Edge::Top, 4);
                }
                DockPosition::Left => {
                    hint_window.set_anchor(Edge::Left, true);
                    hint_window.set_margin(Edge::Left, 4);
                }
                DockPosition::Right => {
                    hint_window.set_anchor(Edge::Right, true);
                    hint_window.set_margin(Edge::Right, 4);
                }
            }
        }
        let hint_btn = gtk::Button::new();
        hint_btn.add_css_class("dock-edge-hint");
        hint_btn.add_css_class(if vertical {
            "is-vertical"
        } else {
            "is-horizontal"
        });
        hint_btn.set_tooltip_text(Some("向内滑动或点击呼出 Dock"));
        hint_window.set_child(Some(&hint_btn));

        let ui = Rc::new(Self {
            window,
            hint_window,
            hint_btn: hint_btn.clone(),
            revealer,
            center_box: center,
            content,
            pinned_box,
            windows_box,
            system_area,
            tray_box,
            status_box,
            tray_anchors: RefCell::new(HashMap::new()),
            notif_btn,
            notif_dot,
            wifi_icon,
            bluetooth_area,
            bt_connected,
            battery_area,
            battery_pct,
            battery_charging,
            show_battery_pct,
            clock_label,
            start_menu,
            commands,
            pinned: RefCell::new(config.dock.pinned_apps.clone()),
            position: Cell::new(position),
            vertical: Cell::new(vertical),
            exclusive_zone,
            layer_shell,
            desktop: Cell::new(true),
            revealed: Cell::new(false),
            reveal_generation: Cell::new(0),
        });
        ui.refresh_clock(&config.topbar.clock_format);
        info!(
            ?position,
            layer_shell, "Dock 已创建（桌面模式常驻，平板模式隐藏）"
        );
        // 周期自愈：桌面模式下若 Dock 表面意外不可见（挂起/上电后丢失），主动重新 present。
        {
            let weak = Rc::downgrade(&ui);
            let _ = gtk::glib::timeout_add_local(Duration::from_secs(5), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.self_heal_tick();
                }
                gtk::glib::ControlFlow::Continue
            });
        }
        let weak = Rc::downgrade(&ui);
        hint_btn.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.reveal_temporarily();
            }
        });
        {
            let weak = Rc::downgrade(&ui);
            ui.revealer.connect_child_revealed_notify(move |revealer| {
                if let Some(ui) = weak.upgrade() {
                    ui.on_revealer_child_revealed(revealer.is_child_revealed());
                }
            });
        }
        let _ = WindowScope::AllWorkspaces;
        ui
    }

    pub fn set_form(self: &Rc<Self>, form: FormFactor) {
        let desktop = form == FormFactor::Desktop;
        self.desktop.set(desktop);
        self.window.remove_css_class("mode-desktop");
        self.window.remove_css_class("mode-tablet");
        self.window.add_css_class(form.css_class());
        self.bump_reveal_generation();
        if desktop {
            // 桌面模式：顶栏隐藏，Dock 内显示系统区（托盘 / 状态 / 时钟）。
            self.revealed.set(false);
            self.system_area.set_visible(true);
            self.hide_hint();
            if !self.window.get_visible() {
                self.window.present();
            }
            if !self.revealer.reveals_child() {
                self.revealer.set_reveal_child(true);
            }
        } else {
            // 平板模式：恢复顶栏，Dock 默认折叠且不显示系统区。
            self.revealed.set(false);
            self.system_area.set_visible(false);
            self.start_menu.close();
            if !self.window.get_visible() {
                // 首次进入平板：直接以折叠态映射，避免启动时闪出 Dock。
                self.revealer.set_reveal_child(false);
                self.window.present();
                self.show_hint();
            } else {
                self.collapse_visual();
            }
        }
        self.sync_exclusive_zone();
        info!(
            ?form,
            desktop,
            window_visible = self.window.get_visible(),
            hint_visible = self.hint_window.get_visible(),
            dock_revealed = self.revealer.is_child_revealed(),
            position = ?self.position.get(),
            "Dock 应用形态"
        );
    }

    /// 确保 Dock 表面处于映射状态（桌面自愈与显示器恢复都走这里）。
    pub fn ensure_visible(&self, reason: &str) {
        let was_visible = self.window.get_visible();
        let desktop = self.desktop.get();
        if desktop {
            self.system_area.set_visible(true);
            self.hide_hint();
            self.window.present();
            self.revealer.set_reveal_child(true);
        } else {
            // 平板下恢复被显示器休眠/系统恢复丢失的层表面：
            // 已折叠的 Dock 表面恢复映射并补回提示条，已呼出的则保持提示条隐藏。
            self.window.present();
            if self.revealed.get() {
                self.hide_hint();
            } else {
                self.show_hint();
            }
        }
        self.sync_exclusive_zone();
        info!(
            reason,
            was_visible,
            desktop,
            position = ?self.position.get(),
            "Dock 表面已重新 present"
        );
    }

    fn self_heal_tick(&self) {
        if !self.desktop.get() {
            return;
        }
        if !self.window.get_visible() || !self.revealer.reveals_child() {
            warn!(
                position = ?self.position.get(),
                "检测到桌面模式下 Dock 不可见，执行自愈 present"
            );
            self.ensure_visible("周期自愈");
        }
    }

    fn bump_reveal_generation(&self) -> u64 {
        let generation = self.reveal_generation.get() + 1;
        self.reveal_generation.set(generation);
        generation
    }

    /// Dock 实际占据屏幕空间时预留 `exclusive_zone`，让 niri 中的窗口自动退让。
    /// 桌面形态常驻预留；平板形态仅临时呼出期间预留，折叠后恢复 0。
    fn sync_exclusive_zone(&self) {
        if !self.layer_shell {
            return;
        }
        let zone = if self.desktop.get() || self.revealed.get() {
            self.exclusive_zone
        } else {
            0
        };
        self.window.set_exclusive_zone(zone);
    }

    fn show_hint(&self) {
        self.hint_window.present();
    }

    fn hide_hint(&self) {
        self.hint_window.set_visible(false);
    }

    /// Revealer 折叠完成后恢复边缘提示条；期间若重新呼出或切到桌面则跳过。
    fn on_revealer_child_revealed(&self, child_revealed: bool) {
        if !child_revealed && !self.desktop.get() && !self.revealed.get() {
            self.show_hint();
            info!("Dock 已折叠，恢复边缘提示条");
        }
    }

    /// 执行折叠动画：提示条先隐藏，Revealer 完全折叠后再由 `child-revealed` 回调恢复。
    fn collapse_visual(&self) {
        self.hide_hint();
        let animating = self.revealer.reveals_child() || self.revealer.is_child_revealed();
        self.revealer.set_reveal_child(false);
        if !animating {
            self.show_hint();
        }
    }

    pub fn apply_contrast(&self, light_text: bool) {
        self.window.remove_css_class("text-on-dark");
        self.window.remove_css_class("text-on-light");
        self.window.add_css_class(if light_text {
            "text-on-dark"
        } else {
            "text-on-light"
        });
        self.bluetooth_area.queue_draw();
        self.battery_area.queue_draw();
    }

    pub fn set_theme_class(&self, class: &str) {
        self.window.remove_css_class("theme-light");
        self.window.remove_css_class("theme-dark");
        self.window.add_css_class(class);
        self.hint_window.remove_css_class("theme-light");
        self.hint_window.remove_css_class("theme-dark");
        self.hint_window.add_css_class(class);
    }

    pub fn set_solid_bg(&self, solid: bool) {
        if solid {
            self.window.add_css_class("has-solid-bg");
        } else {
            self.window.remove_css_class("has-solid-bg");
        }
        self.bluetooth_area.queue_draw();
        self.battery_area.queue_draw();
    }

    pub fn queue_draw(&self) {
        self.window.queue_draw();
    }

    pub fn refresh_notifications(&self, count: usize) {
        self.notif_btn.set_visible(count > 0);
        self.notif_dot.set_visible(count > 0);
        if count > 0 {
            self.notif_btn
                .set_tooltip_text(Some(&format!("通知中心（{count} 条未读）")));
        } else {
            self.notif_btn.set_tooltip_text(Some("通知中心"));
        }
    }

    pub fn apply_config(&self, config: &Config) {
        *self.pinned.borrow_mut() = config.dock.pinned_apps.clone();
        self.show_battery_pct
            .set(config.topbar.show_battery_percentage);
        let pos = config.dock.position;
        if self.position.get() != pos {
            self.position.set(pos);
            let vertical = matches!(pos, DockPosition::Left | DockPosition::Right);
            self.vertical.set(vertical);
            let orient = if vertical {
                gtk::Orientation::Vertical
            } else {
                gtk::Orientation::Horizontal
            };

            self.window.remove_css_class("dock-vertical");
            self.window.remove_css_class("dock-horizontal");
            self.window.add_css_class(if vertical {
                "dock-vertical"
            } else {
                "dock-horizontal"
            });
            self.revealer
                .set_transition_type(dock_transition_type(pos));

            self.center_box.set_orientation(orient);
            if vertical {
                self.center_box.set_size_request(DOCK_HEIGHT, -1);
            } else {
                self.center_box.set_size_request(-1, DOCK_HEIGHT);
            }
            self.content.set_orientation(orient);
            self.pinned_box.set_orientation(orient);
            self.windows_box.set_orientation(orient);
            self.system_area.set_orientation(orient);
            self.tray_box.set_orientation(orient);
            self.status_box.set_orientation(orient);

            self.hint_btn.remove_css_class("is-vertical");
            self.hint_btn.remove_css_class("is-horizontal");
            self.hint_btn.add_css_class(if vertical {
                "is-vertical"
            } else {
                "is-horizontal"
            });

            if self.layer_shell {
                for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                    self.window.set_anchor(edge, false);
                    self.hint_window.set_anchor(edge, false);
                    self.hint_window.set_margin(edge, 0);
                }
                match pos {
                    DockPosition::Bottom => {
                        self.window.set_anchor(Edge::Bottom, true);
                        self.window.set_anchor(Edge::Left, true);
                        self.window.set_anchor(Edge::Right, true);
                        self.hint_window.set_anchor(Edge::Bottom, true);
                        self.hint_window.set_margin(Edge::Bottom, 4);
                    }
                    DockPosition::Top => {
                        self.window.set_anchor(Edge::Top, true);
                        self.window.set_anchor(Edge::Left, true);
                        self.window.set_anchor(Edge::Right, true);
                        self.hint_window.set_anchor(Edge::Top, true);
                        self.hint_window.set_margin(Edge::Top, 4);
                    }
                    DockPosition::Left => {
                        self.window.set_anchor(Edge::Left, true);
                        self.window.set_anchor(Edge::Top, true);
                        self.window.set_anchor(Edge::Bottom, true);
                        self.hint_window.set_anchor(Edge::Left, true);
                        self.hint_window.set_margin(Edge::Left, 4);
                    }
                    DockPosition::Right => {
                        self.window.set_anchor(Edge::Right, true);
                        self.window.set_anchor(Edge::Top, true);
                        self.window.set_anchor(Edge::Bottom, true);
                        self.hint_window.set_anchor(Edge::Right, true);
                        self.hint_window.set_margin(Edge::Right, 4);
                    }
                }
            }
        }
        self.battery_area.queue_draw();
    }

    pub fn refresh_clock(&self, pattern: &str) {
        let now = Local::now();
        let text = if self.vertical.get() {
            now.format("%H:%M\n%-m/%-d").to_string()
        } else {
            format_clock(pattern, &now)
        };
        self.clock_label.set_text(&text);
    }

    pub fn refresh_status(&self, state: &AppState, show_battery_pct: bool) {
        self.wifi_icon.remove_css_class("status-icon-dim");
        if state.wifi.wired_connected {
            self.wifi_icon.set_visible(true);
            self.wifi_icon.set_icon_name(Some("network-wired-symbolic"));
            self.wifi_icon.set_tooltip_text(Some("有线网络已连接"));
        } else if let Some(ssid) = state.wifi.connected_ssid.as_deref() {
            let icon = if state.wifi.signal_pct >= 75 {
                "network-wireless-signal-excellent-symbolic"
            } else if state.wifi.signal_pct >= 50 {
                "network-wireless-signal-good-symbolic"
            } else if state.wifi.signal_pct >= 25 {
                "network-wireless-signal-ok-symbolic"
            } else {
                "network-wireless-signal-weak-symbolic"
            };
            self.wifi_icon.set_visible(true);
            self.wifi_icon.set_icon_name(Some(icon));
            self.wifi_icon
                .set_tooltip_text(Some(&format!("{ssid} · {}%", state.wifi.signal_pct)));
        } else {
            self.wifi_icon.set_visible(false);
        }

        if !state.bluetooth.powered {
            self.bluetooth_area.set_visible(false);
        } else {
            let connected = state.bluetooth.connected_devices > 0;
            self.bt_connected.set(connected);
            self.bluetooth_area.set_visible(true);
            self.bluetooth_area.queue_draw();
            if connected {
                self.bluetooth_area.set_tooltip_text(Some(&format!(
                    "蓝牙已开启 · 已连接 {} 台",
                    state.bluetooth.connected_devices
                )));
            } else {
                self.bluetooth_area.set_tooltip_text(Some("蓝牙已开启"));
            }
        }

        self.show_battery_pct.set(show_battery_pct);
        self.battery_pct.set(state.battery.pct);
        self.battery_charging.set(state.battery.charging);
        self.battery_area.queue_draw();
        self.battery_area
            .set_tooltip_text(Some(&format!("{}% · {}", state.battery.pct, state.battery.status)));
    }

    pub fn refresh_tray(&self, items: &[TrayItem], hidden_ids: &[String], tray_order: &[String]) {
        clear_box(&self.tray_box);
        self.tray_anchors.borrow_mut().clear();

        let mut visible_items: Vec<TrayItem> = items
            .iter()
            .filter(|item| item.status != "Passive" && !tray_item_is_hidden(&item.id, hidden_ids))
            .cloned()
            .collect();
        sort_tray_items(&mut visible_items, tray_order);
        if visible_items.is_empty() {
            self.tray_box.set_visible(false);
            return;
        }
        self.tray_box.set_visible(true);

        let all_visible_ids: Vec<String> =
            visible_items.iter().map(|item| item.id.clone()).collect();
        const MAX_INLINE: usize = 4;
        let (inline, overflow) = if visible_items.len() > MAX_INLINE {
            visible_items.split_at(MAX_INLINE)
        } else {
            (visible_items.as_slice(), &[][..])
        };
        for item in inline {
            let btn = build_tray_button(item, &all_visible_ids, self.commands.clone());
            self.tray_anchors
                .borrow_mut()
                .insert(item.key.clone(), btn.clone());
            self.tray_box.append(&btn);
        }
        if !overflow.is_empty() {
            let arrow_icon = match self.position.get() {
                DockPosition::Bottom => "pan-up-symbolic",
                DockPosition::Top => "pan-down-symbolic",
                DockPosition::Left => "pan-end-symbolic",
                DockPosition::Right => "pan-start-symbolic",
            };
            let overflow_btn = gtk::Button::from_icon_name(arrow_icon);
            overflow_btn.add_css_class("dock-button");
            overflow_btn.add_css_class("dock-tray-overflow");
            overflow_btn.set_tooltip_text(Some(&format!("更多托盘项（{}）", overflow.len())));
            for item in overflow {
                self.tray_anchors
                    .borrow_mut()
                    .insert(item.key.clone(), overflow_btn.clone());
            }
            let ov_items = overflow.to_vec();
            let ids = all_visible_ids.clone();
            let cmds = self.commands.clone();
            let anchor = overflow_btn.clone();
            overflow_btn.connect_clicked(move |_| {
                show_tray_popover(&anchor, &ov_items, &ids, cmds.clone());
            });
            self.tray_box.append(&overflow_btn);
        }
    }

    pub fn show_dbusmenu_popover(
        &self,
        key: &str,
        bus_name: &str,
        menu_path: &str,
        items: &[TrayMenuEntry],
    ) {
        if items.is_empty() {
            return;
        }
        let popover = gtk::Popover::new();
        popover.add_css_class("papapad-context-menu");
        popover.set_has_arrow(false);
        popover.set_autohide(true);

        if let Some(btn) = self.tray_anchors.borrow().get(key) {
            popover.set_parent(btn);
        } else {
            popover.set_parent(&self.tray_box);
        }

        let scroll = gtk::ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_propagate_natural_height(true);
        scroll.set_max_content_height(460);

        let list = gtk::Box::new(gtk::Orientation::Vertical, CONTEXT_MENU_LIST_SPACING);
        populate_dbusmenu_box(&list, items, bus_name, menu_path, &popover, &self.commands);

        scroll.set_child(Some(&list));
        popover.set_child(Some(&scroll));
        popover.connect_closed(|p| {
            p.unparent();
        });
        popover.popup();
    }

    pub fn set_material_class(&self, class: &str) {
        self.window.remove_css_class("material-glass");
        self.window.remove_css_class("material-mica");
        self.window.add_css_class(class);
    }

    pub fn set_pinned(&self, pinned: Vec<String>) {
        *self.pinned.borrow_mut() = pinned;
    }

    /// 平板下 Dock 默认折叠；从停靠边缘向内滑时滑出显示 4 秒（不占用 exclusive zone）。
    pub fn reveal_temporarily(self: &Rc<Self>) {
        if self.desktop.get() {
            return;
        }
        let generation = self.bump_reveal_generation();
        self.revealed.set(true);
        self.sync_exclusive_zone();
        self.hide_hint();
        // 无条件 present：显示器恢复后 GTK 可能仍认为窗口可见但 layer-shell 表面已丢失。
        self.window.present();
        if !self.revealer.reveals_child() {
            self.revealer.set_reveal_child(true);
            info!("平板边缘呼出 Dock（临时显示 4 秒）");
        } else {
            info!("平板 Dock 保持显示，临时显示延长 4 秒");
        }
        let weak = Rc::downgrade(self);
        let _ = gtk::glib::timeout_add_local_once(DOCK_TEMP_SHOW, move || {
            if let Some(ui) = weak.upgrade() {
                if ui.reveal_generation.get() == generation && !ui.desktop.get() {
                    ui.collapse_revealed();
                }
            }
        });
    }

    /// 折叠平板临时呼出的 Dock（滑动动画结束后恢复边缘提示条）。
    fn collapse_revealed(&self) {
        if self.desktop.get() {
            return;
        }
        self.revealed.set(false);
        self.sync_exclusive_zone();
        self.bump_reveal_generation();
        info!("Dock 临时显示结束，开始折叠");
        self.collapse_visual();
    }

    pub fn refresh(&self, state: &AppState) {
        clear_box(&self.pinned_box);
        let pinned_snapshot = self.pinned.borrow().clone();
        for desktop_id in &pinned_snapshot {
            let Some(app) = state.apps.iter().find(|app| &app.desktop_id == desktop_id) else {
                continue;
            };
            let button = gtk::Button::new();
            button.add_css_class("dock-button");
            button.add_css_class("dock-app");
            button.add_css_class("dock-pinned-app");
            button.set_tooltip_text(Some(&format!("{}（固定）", app.name)));
            let icon = papapad_builtin_icon(desktop_id, 26)
                .unwrap_or_else(|| icon_widget(app.icon.as_deref(), &app.name));
            button.set_child(Some(&icon));
            let commands = self.commands.clone();
            let id = desktop_id.clone();
            button.connect_clicked(move |_| {
                if let Err(error) = commands.try_send(AppCommand::LaunchApp {
                    desktop_id: id.clone(),
                }) {
                    warn!(%error, desktop_id = %id, "从 Dock 启动应用失败");
                }
            });
            attach_dock_context_menu(
                &button,
                self.commands.clone(),
                Some(desktop_id.clone()),
                true,
                Vec::new(),
            );
            self.pinned_box.append(&button);
        }

        self.pinned_box
            .set_visible(self.pinned_box.first_child().is_some());

        clear_box(&self.windows_box);
        let orient = if self.vertical.get() {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        };
        let sep_orient = if self.vertical.get() {
            gtk::Orientation::Horizontal
        } else {
            gtk::Orientation::Vertical
        };

        // 按工作区分组展示窗口，不同工作区之间以细分隔线隔开。
        let mut workspaces: Vec<_> = state.niri.workspaces.iter().collect();
        workspaces.sort_by_key(|ws| (ws.idx, ws.id));

        let mut appended_any_group = false;
        for ws in workspaces {
            let mut groups: Vec<(String, Vec<&NiriWindow>)> = Vec::new();
            for window in &state.niri.windows {
                if window.workspace_id != Some(ws.id) {
                    continue;
                }
                let key = if window.app_id.is_empty() {
                    format!("#{}", window.id)
                } else {
                    window.app_id.clone()
                };
                match groups.iter_mut().find(|(existing, _)| *existing == key) {
                    Some((_, windows)) => windows.push(window),
                    None => groups.push((key, vec![window])),
                }
            }
            if groups.is_empty() {
                continue;
            }
            if appended_any_group {
                let sep = gtk::Separator::new(sep_orient);
                sep.add_css_class("dock-ws-sep");
                self.windows_box.append(&sep);
            }
            appended_any_group = true;

            let ws_group = gtk::Box::new(orient, 4);
            ws_group.add_css_class("dock-ws-group");
            if ws.is_focused {
                ws_group.add_css_class("is-current-ws");
            }
            for (key, windows) in groups {
                ws_group.append(&self.running_entry(state, &key, &windows));
            }
            self.windows_box.append(&ws_group);
        }
        self.windows_box.set_visible(appended_any_group);
        self.content.queue_resize();
    }

    fn running_entry(
        &self,
        state: &AppState,
        app_key: &str,
        windows: &[&NiriWindow],
    ) -> gtk::Button {
        let first = windows[0];
        let app = state
            .apps
            .iter()
            .find(|app| app_matches_window(app, first, app_key));
        let label = app
            .map(|app| app.name.clone())
            .unwrap_or_else(|| first.title.clone());
        let button = gtk::Button::new();
        button.add_css_class("dock-button");
        button.add_css_class("dock-app");
        button.add_css_class("dock-window");
        if windows.iter().any(|window| window.is_focused) {
            button.add_css_class("dock-app-focused");
        }
        let count = windows.len();
        button.set_tooltip_text(Some(&if count > 1 {
            format!("{label} ×{count}（点击切换窗口）")
        } else {
            format!("{label}（点击跳转窗口）")
        }));

        let icon = papapad_builtin_icon(&first.app_id, 26)
            .unwrap_or_else(|| icon_widget(app.and_then(|app| app.icon.as_deref()), &label));
        if count > 1 {
            let overlay = gtk::Overlay::new();
            overlay.set_child(Some(&icon));
            let badge = gtk::Label::new(Some(&count.to_string()));
            badge.add_css_class("dock-app-count");
            badge.set_halign(gtk::Align::End);
            badge.set_valign(gtk::Align::Start);
            overlay.add_overlay(&badge);
            button.set_child(Some(&overlay));
        } else {
            button.set_child(Some(&icon));
        }

        let info = windows
            .iter()
            .map(|window| (window.id, window.is_focused))
            .collect::<Vec<_>>();
        let commands = self.commands.clone();
        button.connect_clicked(move |_| {
            let focused = info.iter().position(|(_, is_focused)| *is_focused);
            let command = if let Some(index) = focused.filter(|_| info.len() > 1) {
                let next = info[(index + 1) % info.len()];
                Some(AppCommand::FocusWindow { id: next.0 })
            } else {
                info.first()
                    .map(|(id, _)| AppCommand::FocusWindow { id: *id })
            };
            if let Some(command) = command {
                if let Err(error) = commands.try_send(command) {
                    warn!(%error, "Dock 应用图标操作发送失败");
                }
            }
        });
        let matched_desktop_id = app.map(|a| a.desktop_id.clone());
        let is_pinned = matched_desktop_id
            .as_deref()
            .is_some_and(|id| self.pinned.borrow().iter().any(|p| p == id));
        let window_ids: Vec<u64> = windows.iter().map(|w| w.id).collect();
        attach_dock_context_menu(
            &button,
            self.commands.clone(),
            matched_desktop_id,
            is_pinned,
            window_ids,
        );
        button
    }
}

fn attach_dock_context_menu(
    button: &gtk::Button,
    commands: Sender<AppCommand>,
    desktop_id: Option<String>,
    is_pinned: bool,
    window_ids: Vec<u64>,
) {
    let rc = gtk::GestureClick::new();
    rc.set_button(3);
    let btn_rc = button.clone();
    let cmds_rc = commands.clone();
    let id_rc = desktop_id.clone();
    let wids_rc = window_ids.clone();
    rc.connect_pressed(move |_, _, _, _| {
        show_dock_context_menu(
            &btn_rc,
            cmds_rc.clone(),
            id_rc.clone(),
            is_pinned,
            wids_rc.clone(),
        );
    });
    button.add_controller(rc);

    let lp = gtk::GestureLongPress::new();
    let btn_lp = button.clone();
    lp.connect_pressed(move |_, _, _| {
        show_dock_context_menu(
            &btn_lp,
            commands.clone(),
            desktop_id.clone(),
            is_pinned,
            window_ids.clone(),
        );
    });
    button.add_controller(lp);
}

fn show_dock_context_menu(
    anchor: &gtk::Button,
    commands: Sender<AppCommand>,
    desktop_id: Option<String>,
    is_pinned: bool,
    window_ids: Vec<u64>,
) {
    let has_windows = !window_ids.is_empty();
    let popover = gtk::Popover::new();
    popover.add_css_class("papapad-context-menu");
    popover.set_has_arrow(false);
    popover.set_autohide(true);
    popover.set_parent(anchor);

    let list = gtk::Box::new(gtk::Orientation::Vertical, CONTEXT_MENU_LIST_SPACING);

    if let Some(first_id) = window_ids.first().copied() {
        let max_btn =
            build_context_menu_item(Some("window-maximize-symbolic"), "最大列宽 / 最大化 / 恢复");
        let cmds = commands.clone();
        let pop = popover.clone();
        max_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(AppCommand::MaximizeWindow { id: first_id });
            pop.popdown();
        });
        list.append(&max_btn);

        let fs_btn = build_context_menu_item(Some("view-fullscreen-symbolic"), "全屏 / 退出全屏");
        let cmds = commands.clone();
        let pop = popover.clone();
        fs_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(AppCommand::FullscreenWindow { id: first_id });
            pop.popdown();
        });
        list.append(&fs_btn);

        let move_up_btn = build_context_menu_item(Some("go-up-symbolic"), "移至上一个工作区");
        let cmds = commands.clone();
        let pop = popover.clone();
        move_up_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(AppCommand::MoveWindowToWorkspaceUp { id: first_id });
            pop.popdown();
        });
        list.append(&move_up_btn);

        let move_down_btn = build_context_menu_item(Some("go-down-symbolic"), "移至下一个工作区");
        let cmds = commands.clone();
        let pop = popover.clone();
        move_down_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(AppCommand::MoveWindowToWorkspaceDown { id: first_id });
            pop.popdown();
        });
        list.append(&move_down_btn);
    }

    if has_windows && desktop_id.is_some() {
        let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
        sep.add_css_class("context-menu-separator");
        list.append(&sep);
    }

    if let Some(id) = desktop_id.clone() {
        let open_label = if has_windows {
            "打开新窗口"
        } else {
            "打开应用"
        };
        let open_btn = build_context_menu_item(Some("list-add-symbolic"), open_label);
        let cmds = commands.clone();
        let pop = popover.clone();
        open_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(AppCommand::LaunchApp {
                desktop_id: id.clone(),
            });
            pop.popdown();
        });
        list.append(&open_btn);

        let pin_btn = build_context_menu_item(
            Some("view-pin-symbolic"),
            if is_pinned {
                "从 Dock 取消固定"
            } else {
                "固定到 Dock"
            },
        );
        let cmds = commands.clone();
        let pin_id = desktop_id.clone().unwrap();
        let pop = popover.clone();
        pin_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(AppCommand::TogglePinApp {
                desktop_id: pin_id.clone(),
            });
            pop.popdown();
        });
        list.append(&pin_btn);
    }

    if has_windows {
        let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
        sep.add_css_class("context-menu-separator");
        list.append(&sep);

        let close_label = if window_ids.len() > 1 {
            format!("关闭全部窗口 ({})", window_ids.len())
        } else {
            "关闭窗口".to_string()
        };
        let close_btn = build_context_menu_item(Some("window-close-symbolic"), &close_label);
        close_btn.add_css_class("context-menu-danger");
        let cmds = commands.clone();
        let ids_to_close = window_ids.clone();
        let pop = popover.clone();
        close_btn.connect_clicked(move |_| {
            for id in &ids_to_close {
                let _ = cmds.try_send(AppCommand::CloseWindow { id: Some(*id) });
            }
            pop.popdown();
        });
        list.append(&close_btn);
    }

    if list.first_child().is_none() {
        popover.unparent();
        return;
    }

    popover.set_child(Some(&list));
    popover.connect_closed(|pop| {
        pop.unparent();
    });
    popover.popup();
}

fn build_start_icon() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(28);
    area.set_content_height(28);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.add_css_class("dock-start-icon");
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
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);

        // 主体颜色（随 CSS `.dock-start { color: ...; }` 实时变化）
        cr.set_source_rgba(
            color.red() as f64,
            color.green() as f64,
            color.blue() as f64,
            color.alpha() as f64,
        );
        // D · 切角弹跳 P（外扩铺满画布，与 26px App 图标齐平）：左斜竖杠
        cr.set_line_width(3.0);
        cr.move_to(8.4, 2.4);
        cr.line_to(5.2, 21.6);
        let _ = cr.stroke();

        // 切角弹跳大肚
        cr.set_line_width(2.8);
        cr.move_to(5.2, 5.0);
        cr.line_to(19.2, 2.0);
        cr.curve_to(20.4, 6.8, 18.8, 12.2, 14.0, 13.4);
        cr.line_to(4.6, 13.2);
        let _ = cr.stroke();

        // 右下平衡小墨点
        cr.set_source_rgba(
            color.red() as f64,
            color.green() as f64,
            color.blue() as f64,
            (color.alpha() as f64) * 0.72,
        );
        cr.new_sub_path();
        cr.arc(17.4, 19.6, 1.7, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        let _ = cr.restore();
    });
    area
}

/// 方案 C（niri 滚动列）手绘风格多任务总览图标，颜色随 `.dock-overview` CSS 实时变化。
fn build_overview_icon() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(28);
    area.set_content_height(28);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.add_css_class("dock-overview-icon");
    area.set_draw_func(|area, cr, width, height| {
        let color = area.color();
        let size = width.min(height) as f64;
        if size <= 0.0 {
            return;
        }
        let scale = size / 24.0;
        let ox = (width as f64 - size) * 0.5;
        let oy = (height as f64 - size) * 0.5;
        let r = color.red() as f64;
        let g = color.green() as f64;
        let b = color.blue() as f64;
        let a = color.alpha() as f64;

        let _ = cr.save();
        cr.translate(ox, oy);
        cr.scale(scale, scale);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);

        // 左侧探出的歪斜副列
        cr.set_source_rgba(r, g, b, a * 0.62);
        cr.set_line_width(2.4);
        cr.move_to(5.8, 6.2);
        cr.line_to(2.6, 7.0);
        cr.line_to(2.2, 18.2);
        cr.line_to(5.4, 17.6);
        let _ = cr.stroke();

        // 右侧探出的歪斜副列
        cr.move_to(18.8, 5.8);
        cr.line_to(21.6, 6.6);
        cr.line_to(20.8, 17.2);
        cr.line_to(18.2, 16.6);
        let _ = cr.stroke();

        // 中央加粗歪斜主列
        cr.set_source_rgba(r, g, b, a);
        cr.set_line_width(2.7);
        cr.move_to(7.8, 4.4);
        cr.line_to(16.8, 3.2);
        cr.line_to(15.6, 19.4);
        cr.line_to(6.8, 20.2);
        cr.close_path();
        let _ = cr.stroke();

        // 呼应开始菜单图标的手绘墨点
        cr.set_source_rgba(r, g, b, a * 0.72);
        cr.new_sub_path();
        cr.arc(11.6, 11.6, 1.4, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        let _ = cr.restore();
    });
    area
}

fn app_matches_window(app: &AppEntry, window: &NiriWindow, app_key: &str) -> bool {
    if let Some(class) = app.startup_wm_class.as_deref() {
        if class == app_key {
            return true;
        }
    }
    if app.desktop_id == app_key {
        return true;
    }
    if let Some(stem) = app.desktop_id.strip_suffix(".desktop") {
        if stem == app_key {
            return true;
        }
    }
    if !window.app_id.is_empty() {
        if app.desktop_id == format!("{}.desktop", window.app_id) {
            return true;
        }
    }
    false
}

pub(crate) fn papapad_builtin_icon(id: &str, size: i32) -> Option<gtk::Widget> {
    match id {
        "io.github.tomdan.papapad.settings" | "papapad-settings.desktop" => {
            Some(build_settings_icon(size).upcast())
        }
        "io.github.tomdan.papapad.calendar" | "papapad-calendar.desktop" => {
            Some(build_calendar_icon(size).upcast())
        }
        "io.github.tomdan.papapad.store" | "papapad-store.desktop" => {
            Some(build_store_icon(size).upcast())
        }
        _ => None,
    }
}

/// 方案 S1（歪扭小齿轮）手绘风格设置图标，颜色随 `.dock-papapad-icon` CSS 实时变化。
fn build_settings_icon(size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(size);
    area.set_content_height(size);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.add_css_class("dock-papapad-icon");
    area.set_draw_func(|area, cr, width, height| {
        let color = area.color();
        let size = width.min(height) as f64;
        if size <= 0.0 {
            return;
        }
        let scale = size / 24.0;
        let ox = (width as f64 - size) * 0.5;
        let oy = (height as f64 - size) * 0.5;
        let r = color.red() as f64;
        let g = color.green() as f64;
        let b = color.blue() as f64;
        let a = color.alpha() as f64;

        let _ = cr.save();
        cr.translate(ox, oy);
        cr.scale(scale, scale);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);

        cr.set_source_rgba(r, g, b, a);
        cr.set_line_width(2.2);
        let pts: &[(f64, f64)] = &[
            (10.2, 3.2), (13.8, 2.8), (14.4, 5.6), (17.0, 6.8),
            (19.4, 5.2), (21.0, 8.4), (18.6, 10.6), (19.0, 13.4),
            (21.4, 15.2), (19.4, 18.4), (16.8, 17.0), (14.2, 18.6),
            (13.6, 21.4), (9.8, 21.0), (9.4, 18.2), (6.8, 16.8),
            (4.4, 18.4), (2.8, 15.0), (5.4, 13.0), (5.0, 10.0),
            (2.6, 8.2), (4.8, 5.0), (7.2, 6.6), (9.6, 5.2),
        ];
        cr.move_to(pts[0].0, pts[0].1);
        for &(x, y) in &pts[1..] {
            cr.line_to(x, y);
        }
        cr.close_path();
        let _ = cr.stroke();

        cr.set_line_width(2.4);
        cr.new_sub_path();
        cr.arc(11.6, 12.2, 3.0, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();

        cr.set_source_rgba(r, g, b, a * 0.65);
        cr.new_sub_path();
        cr.arc(12.4, 11.6, 0.9, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        let _ = cr.restore();
    });
    area
}

/// 方案 A4（歪嘴吃豆人）手绘风格应用中心图标，颜色随 `.dock-papapad-icon` CSS 实时变化。
pub(crate) fn build_store_icon(size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(size);
    area.set_content_height(size);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.add_css_class("dock-papapad-icon");
    area.set_draw_func(|area, cr, width, height| {
        let color = area.color();
        let size = width.min(height) as f64;
        if size <= 0.0 {
            return;
        }
        let scale = size / 24.0;
        let ox = (width as f64 - size) * 0.5;
        let oy = (height as f64 - size) * 0.5;
        let r = color.red() as f64;
        let g = color.green() as f64;
        let b = color.blue() as f64;
        let a = color.alpha() as f64;

        let _ = cr.save();
        cr.translate(ox, oy);
        cr.scale(scale, scale);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);

        // 歪嘴吃豆人外轮廓
        cr.set_source_rgba(r, g, b, a);
        cr.set_line_width(2.3);
        cr.move_to(15.6, 7.4);
        cr.line_to(10.6, 12.2);
        cr.line_to(16.2, 16.4);
        cr.curve_to(14.6, 19.6, 10.6, 21.0, 6.8, 19.8);
        cr.curve_to(3.4, 18.6, 1.9, 14.8, 2.8, 10.8);
        cr.curve_to(3.6, 6.4, 7.4, 3.6, 11.4, 4.2);
        cr.curve_to(13.2, 4.5, 14.8, 5.8, 15.6, 7.4);
        cr.close_path();
        let _ = cr.stroke();

        // 眼睛
        cr.set_source_rgba(r, g, b, a);
        cr.new_sub_path();
        cr.arc(9.6, 7.8, 1.15, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();

        // 前方三颗大小渐变的豆子
        cr.set_source_rgba(r, g, b, a * 0.62);
        cr.new_sub_path();
        cr.arc(15.8, 12.0, 1.1, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();

        cr.set_source_rgba(r, g, b, a * 0.72);
        cr.new_sub_path();
        cr.arc(18.8, 11.6, 1.45, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();

        cr.set_source_rgba(r, g, b, a);
        cr.new_sub_path();
        cr.arc(21.6, 12.2, 1.75, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();

        let _ = cr.restore();
    });
    area
}

/// 方案 C4（涂鸦点阵历）手绘风格日历图标，颜色随 `.dock-papapad-icon` CSS 实时变化。
fn build_calendar_icon(size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(size);
    area.set_content_height(size);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.add_css_class("dock-papapad-icon");
    area.set_draw_func(|area, cr, width, height| {
        let color = area.color();
        let size = width.min(height) as f64;
        if size <= 0.0 {
            return;
        }
        let scale = size / 24.0;
        let ox = (width as f64 - size) * 0.5;
        let oy = (height as f64 - size) * 0.5;
        let r = color.red() as f64;
        let g = color.green() as f64;
        let b = color.blue() as f64;
        let a = color.alpha() as f64;

        let _ = cr.save();
        cr.translate(ox, oy);
        cr.scale(scale, scale);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);

        cr.set_source_rgba(r, g, b, a);
        cr.set_line_width(2.5);
        cr.move_to(3.8, 6.4);
        cr.line_to(20.2, 4.6);
        cr.line_to(19.0, 20.0);
        cr.line_to(3.4, 19.2);
        cr.close_path();
        let _ = cr.stroke();

        cr.set_line_width(2.6);
        cr.move_to(3.8, 9.8);
        cr.line_to(19.8, 8.2);
        let _ = cr.stroke();

        cr.set_source_rgba(r, g, b, a * 0.58);
        for &(cx, cy) in &[(7.8, 13.2), (12.2, 12.8), (16.0, 12.2), (8.2, 16.6)] {
            cr.new_sub_path();
            cr.arc(cx, cy, 1.2, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        }

        cr.set_source_rgba(r, g, b, a);
        cr.new_sub_path();
        cr.arc(13.2, 16.0, 2.1, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        let _ = cr.restore();
    });
    area
}

fn icon_widget(icon: Option<&str>, fallback_text: &str) -> gtk::Widget {
    if let Some(icon) = icon.filter(|icon| !icon.is_empty()) {
        let image = if icon.starts_with('/') {
            gtk::Image::from_file(Path::new(icon))
        } else {
            gtk::Image::from_icon_name(icon)
        };
        image.set_pixel_size(26);
        image.upcast::<gtk::Widget>()
    } else {
        let first = fallback_text
            .chars()
            .find(|ch| !ch.is_whitespace())
            .unwrap_or('?');
        let label = gtk::Label::new(Some(&first.to_string()));
        label.add_css_class("dock-app-fallback");
        label.upcast::<gtk::Widget>()
    }
}

fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        child.unparent();
    }
}

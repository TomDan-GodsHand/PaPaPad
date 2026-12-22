//! 双页面板：左页通知中心、右页控制中心（Phase 3 最简可用版）。
//! - 左上/右上下拉由 TopBar 上的手势打开对应页（gesture 在 topbar.rs 接入后落地）。
//! - 面板内横向 swipe：通知中心向左滑 → 控制中心；控制中心向右滑 → 通知中心。
//! - 关闭：面板内上滑跟手、松手确认；关闭按钮 / Esc。轻点遮罩不关闭。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use chrono::Datelike;
use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::warn;

use crate::core::state::{AppState, ModePolicy, NotificationEntry, ThemeScheme};
use crate::protocol::AppCommand;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CenterPage {
    Notifications,
    Control,
}

impl CenterPage {
    fn stack_name(self) -> &'static str {
        match self {
            Self::Notifications => "notifications",
            Self::Control => "control",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Notifications => "通知中心",
            Self::Control => "控制中心",
        }
    }
}

pub struct CenterPanelUi {
    window: gtk::ApplicationWindow,
    panel: gtk::Box,
    backdrop: gtk::Box,
    stack: gtk::Stack,
    title_label: gtk::Label,
    notifications_clock: gtk::Label,
    notifications_date: gtk::Label,
    notifications_title: gtk::Label,
    notifications_hint: gtk::Label,
    notifications_list: gtk::Box,
    clear_notifications_button: gtk::Button,
    last_notification_ids: RefCell<Vec<u32>>,
    open: Cell<bool>,
    top_dragging: Cell<bool>,
    reveal_generation: Cell<u64>,
    reveal_fraction: Cell<f64>,
    close_drag_min_fraction: Cell<f64>,
    close_drag_reversed: Cell<bool>,
    page: Cell<CenterPage>,

    volume_scale: gtk::Scale,
    volume_label: gtk::Label,
    brightness_scale: gtk::Scale,
    brightness_label: gtk::Label,
    mute_button: gtk::Button,
    rotation_button: gtk::Button,
    mode_button: gtk::Button,
    dnd_button: gtk::Button,
    wifi_button: gtk::Button,
    bluetooth_button: gtk::Button,
    power_button: gtk::Button,
    vkbd_button: gtk::Button,
    theme_button: gtk::Button,
    status_label: gtk::Label,
    updating_volume: Cell<bool>,
    updating_brightness: Cell<bool>,
    rotation_locked: Cell<bool>,
    mode_policy: Cell<ModePolicy>,
    dnd: Cell<bool>,
    wifi_enabled: Cell<bool>,
    bluetooth_powered: Cell<bool>,
    power_profile: RefCell<String>,
    theme_scheme: Cell<ThemeScheme>,

    commands: Sender<AppCommand>,
}

impl CenterPanelUi {
    pub fn new(
        app: &gtk::Application,
        commands: Sender<AppCommand>,
        theme_class: &str,
    ) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad 通知中心 / 控制中心"));
        window.set_decorated(false);
        window.add_css_class("papapad-surface");
        window.add_css_class("center-panel-window");
        window.add_css_class(theme_class);

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-center-panel"));
            window.set_layer(Layer::Overlay);
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
        }

        let root = gtk::Overlay::new();
        root.add_css_class("center-panel-root");
        root.set_hexpand(true);
        root.set_vexpand(true);

        let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
        backdrop.add_css_class("center-panel-backdrop");
        backdrop.set_hexpand(true);
        backdrop.set_vexpand(true);

        let panel = gtk::Box::new(gtk::Orientation::Vertical, 14);
        panel.add_css_class("center-panel");
        panel.set_halign(gtk::Align::Center);
        panel.set_valign(gtk::Align::Start);
        panel.set_margin_top(76);
        panel.set_size_request(620, -1);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let title_label = gtk::Label::new(Some("通知中心"));
        title_label.add_css_class("center-title");
        title_label.set_xalign(0.0);
        title_label.set_hexpand(true);
        let close_button = gtk::Button::with_label("关闭");
        close_button.add_css_class("center-close");
        close_button.add_css_class("btn-secondary");
        header.append(&title_label);
        header.append(&close_button);

        let stack = gtk::Stack::new();
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(true);
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_transition_duration(160);

        // ── 通知中心页（原生通知服务接入后显示历史） ───────────────────────
        let notifications_page = gtk::Box::new(gtk::Orientation::Vertical, 10);
        notifications_page.add_css_class("center-page");
        let notifications_clock = gtk::Label::new(Some("--:--"));
        notifications_clock.add_css_class("center-clock");
        notifications_clock.set_xalign(0.0);
        let notifications_date = gtk::Label::new(Some(""));
        notifications_date.add_css_class("center-date");
        notifications_date.set_xalign(0.0);
        let notifications_clock_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        notifications_clock_box.set_margin_top(4);
        notifications_clock_box.set_margin_bottom(6);
        notifications_clock_box.append(&notifications_date);
        notifications_clock_box.append(&notifications_clock);
        notifications_page.append(&notifications_clock_box);
        let notifications_title = gtk::Label::new(Some("暂无通知"));
        notifications_title.add_css_class("center-empty-title");
        notifications_title.set_xalign(0.0);
        let notifications_hint = gtk::Label::new(Some("← 向左滑动进入控制中心"));
        notifications_hint.add_css_class("center-hint");
        notifications_hint.set_xalign(0.0);
        notifications_hint.set_wrap(true);
        let notifications_list = gtk::Box::new(gtk::Orientation::Vertical, 8);
        notifications_list.add_css_class("center-notifications-list");
        let clear_notifications_button = gtk::Button::with_label("清空全部");
        clear_notifications_button.add_css_class("center-close");
        clear_notifications_button.add_css_class("btn-secondary");
        clear_notifications_button.set_halign(gtk::Align::Start);
        notifications_page.append(&notifications_title);
        notifications_page.append(&notifications_hint);
        notifications_page.append(&notifications_list);
        notifications_page.append(&clear_notifications_button);
        stack.add_named(&notifications_page, Some("notifications"));

        // ── 控制中心页 ────────────────────────────────────────────────
        let control_page = gtk::Box::new(gtk::Orientation::Vertical, 12);
        control_page.add_css_class("center-page");

        let volume_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let volume_label = gtk::Label::new(Some("音量"));
        volume_label.add_css_class("center-slider-label");
        volume_label.set_xalign(0.0);
        volume_label.set_size_request(116, -1);
        let volume_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 150.0, 1.0);
        volume_scale.add_css_class("center-slider");
        volume_scale.set_draw_value(false);
        volume_scale.set_hexpand(true);
        volume_row.append(&volume_label);
        volume_row.append(&volume_scale);

        let brightness_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let brightness_label = gtk::Label::new(Some("亮度"));
        brightness_label.add_css_class("center-slider-label");
        brightness_label.set_xalign(0.0);
        brightness_label.set_size_request(116, -1);
        let brightness_scale =
            gtk::Scale::with_range(gtk::Orientation::Horizontal, 1.0, 100.0, 1.0);
        brightness_scale.add_css_class("center-slider");
        brightness_scale.set_draw_value(false);
        brightness_scale.set_hexpand(true);
        brightness_row.append(&brightness_label);
        brightness_row.append(&brightness_scale);

        let mute_button = icon_tile("audio-volume-high-symbolic", "静音");
        mute_button.add_css_class("center-tile");
        let rotation_button = icon_tile("rotation-allowed-symbolic", "旋转锁：关");
        rotation_button.add_css_class("center-tile");
        let mode_button = icon_tile("view-dual-symbolic", "模式：自动");
        mode_button.add_css_class("center-tile");
        let dnd_button = icon_tile("notifications-disabled-symbolic", "勿扰：关");
        dnd_button.add_css_class("center-tile");
        let wifi_button = icon_tile("network-wireless-symbolic", "Wi‑Fi：—");
        wifi_button.add_css_class("center-tile");
        let bluetooth_button = icon_tile("bluetooth-active-symbolic", "蓝牙：—");
        bluetooth_button.add_css_class("center-tile");
        let power_button = icon_tile("power-profile-balanced-symbolic", "电源：—");
        power_button.add_css_class("center-tile");
        let vkbd_button = icon_tile("input-keyboard-symbolic", "VKBD 切换");
        vkbd_button.add_css_class("center-tile");
        let theme_button = icon_tile("weather-clear-night-symbolic", "主题：跟随系统");
        theme_button.add_css_class("center-tile");
        let tiles = gtk::Grid::new();
        tiles.add_css_class("center-tiles");
        tiles.set_column_homogeneous(true);
        tiles.set_column_spacing(8);
        tiles.set_row_spacing(8);
        tiles.attach(&mute_button, 0, 0, 1, 1);
        tiles.attach(&rotation_button, 1, 0, 1, 1);
        tiles.attach(&mode_button, 0, 1, 2, 1);
        tiles.attach(&dnd_button, 0, 2, 2, 1);
        tiles.attach(&wifi_button, 0, 3, 1, 1);
        tiles.attach(&bluetooth_button, 1, 3, 1, 1);
        tiles.attach(&power_button, 0, 4, 1, 1);
        tiles.attach(&vkbd_button, 1, 4, 1, 1);
        tiles.attach(&theme_button, 0, 5, 2, 1);

        let status_label = gtk::Label::new(Some("状态加载中…"));
        status_label.add_css_class("center-status");
        status_label.set_xalign(0.0);
        status_label.set_wrap(true);

        let control_hint = gtk::Label::new(Some("向右滑动回到通知中心 →"));
        control_hint.add_css_class("center-hint");
        control_hint.set_xalign(0.0);
        control_hint.set_wrap(true);

        control_page.append(&volume_row);
        control_page.append(&brightness_row);
        control_page.append(&tiles);
        control_page.append(&status_label);
        control_page.append(&control_hint);
        stack.add_named(&control_page, Some("control"));
        stack.set_visible_child_name("notifications");

        panel.append(&header);
        panel.append(&stack);
        root.set_child(Some(&backdrop));
        root.add_overlay(&panel);
        window.set_child(Some(&root));

        let ui = Rc::new(Self {
            window,
            panel: panel.clone(),
            backdrop: backdrop.clone(),
            stack,
            title_label,
            notifications_clock,
            notifications_date,
            notifications_title,
            notifications_hint,
            notifications_list,
            clear_notifications_button,
            last_notification_ids: RefCell::new(Vec::new()),
            open: Cell::new(false),
            top_dragging: Cell::new(false),
            reveal_generation: Cell::new(0),
            reveal_fraction: Cell::new(1.0),
            close_drag_min_fraction: Cell::new(1.0),
            close_drag_reversed: Cell::new(false),
            page: Cell::new(CenterPage::Notifications),
            volume_scale,
            volume_label,
            brightness_scale,
            brightness_label,
            mute_button,
            rotation_button,
            mode_button,
            dnd_button,
            wifi_button,
            bluetooth_button,
            power_button,
            vkbd_button,
            theme_button,
            status_label,
            updating_volume: Cell::new(false),
            updating_brightness: Cell::new(false),
            rotation_locked: Cell::new(false),
            mode_policy: Cell::new(ModePolicy::Auto),
            dnd: Cell::new(false),
            wifi_enabled: Cell::new(false),
            bluetooth_powered: Cell::new(false),
            power_profile: RefCell::new(String::new()),
            theme_scheme: Cell::new(ThemeScheme::Auto),
            commands,
        });

        // 滑块：用户拖动才发命令；程序更新 set_value 时 guard 阻止回环。
        let p = Rc::clone(&ui);
        ui.volume_scale.connect_value_changed(move |scale| {
            if p.updating_volume.get() {
                return;
            }
            let pct = scale.value().round().clamp(0.0, 150.0) as u8;
            if let Err(error) = p.commands.try_send(AppCommand::SetVolume { pct }) {
                warn!(%error, pct, "控制中心音量滑杆发送失败");
            }
        });
        let p = Rc::clone(&ui);
        ui.brightness_scale.connect_value_changed(move |scale| {
            if p.updating_brightness.get() {
                return;
            }
            let pct = scale.value().round().clamp(1.0, 100.0) as u8;
            if let Err(error) = p.commands.try_send(AppCommand::SetBrightness(pct)) {
                warn!(%error, pct, "控制中心亮度滑杆发送失败");
            }
        });
        let p = Rc::clone(&ui);
        ui.mute_button.connect_clicked(move |_| {
            if let Err(error) = p.commands.try_send(AppCommand::ToggleMute) {
                warn!(%error, "控制中心 ToggleMute 发送失败");
            }
        });
        let p = Rc::clone(&ui);
        ui.rotation_button.connect_clicked(move |_| {
            let locked = !p.rotation_locked.get();
            if let Err(error) = p.commands.try_send(AppCommand::SetRotationLock { locked }) {
                warn!(%error, locked, "控制中心 SetRotationLock 发送失败");
            }
        });
        let p = Rc::clone(&ui);
        ui.mode_button.connect_clicked(move |_| {
            let next = match p.mode_policy.get() {
                ModePolicy::Auto => ModePolicy::ForceDesktop,
                ModePolicy::ForceDesktop => ModePolicy::ForceTablet,
                ModePolicy::ForceTablet => ModePolicy::Auto,
            };
            if let Err(error) = p.commands.try_send(AppCommand::SetModePolicy(next)) {
                warn!(%error, ?next, "控制中心 SetModePolicy 发送失败");
            }
        });
        let p = Rc::clone(&ui);
        ui.clear_notifications_button.connect_clicked(move |_| {
            if let Err(error) = p.commands.try_send(AppCommand::ClearNotifications) {
                warn!(%error, "通知中心 ClearNotifications 发送失败");
            }
        });
        let p = Rc::clone(&ui);
        ui.dnd_button.connect_clicked(move |_| {
            let enabled = !p.dnd.get();
            if let Err(error) = p.commands.try_send(AppCommand::SetDnd { enabled }) {
                warn!(%error, enabled, "控制中心 SetDnd 发送失败");
            }
        });
        let p = Rc::clone(&ui);
        ui.wifi_button.connect_clicked(move |_| {
            let enabled = !p.wifi_enabled.get();
            if let Err(error) = p.commands.try_send(AppCommand::SetWifiEnabled { enabled }) {
                warn!(%error, enabled, "控制中心 SetWifiEnabled 发送失败");
            }
        });
        let p = Rc::clone(&ui);
        ui.bluetooth_button.connect_clicked(move |_| {
            let enabled = !p.bluetooth_powered.get();
            if let Err(error) = p
                .commands
                .try_send(AppCommand::SetBluetoothEnabled { enabled })
            {
                warn!(%error, enabled, "控制中心 SetBluetoothEnabled 发送失败");
            }
        });
        let p = Rc::clone(&ui);
        ui.power_button.connect_clicked(move |_| {
            let next = match p.power_profile.borrow().as_str() {
                "power-saver" => "balanced",
                "balanced" => "performance",
                _ => "power-saver",
            };
            if let Err(error) = p.commands.try_send(AppCommand::SetPowerProfile {
                profile: next.to_string(),
            }) {
                warn!(%error, next, "控制中心 SetPowerProfile 发送失败");
            }
        });
        let p = Rc::clone(&ui);
        ui.vkbd_button.connect_clicked(move |_| {
            if let Err(error) = p.commands.try_send(AppCommand::ToggleVkbd) {
                warn!(%error, "控制中心 ToggleVkbd 发送失败");
            }
        });
        let p = Rc::clone(&ui);
        ui.theme_button.connect_clicked(move |_| {
            let next = match p.theme_scheme.get() {
                ThemeScheme::Auto => ThemeScheme::Light,
                ThemeScheme::Light => ThemeScheme::Dark,
                ThemeScheme::Dark => ThemeScheme::Auto,
            };
            if let Err(error) = p.commands.try_send(AppCommand::SetThemeScheme(next)) {
                warn!(%error, ?next, "控制中心 SetThemeScheme 发送失败");
            }
        });

        // 外部点击关闭 / 关闭按钮 / Esc。
        // 遮罩/面板拖拽：上滑跟手关闭；水平滑动切页；轻点遮罩不关闭。
        let backdrop_drag = gtk::GestureDrag::new();
        let p = Rc::clone(&ui);
        backdrop_drag.connect_drag_begin(move |_, _, _| {
            p.begin_close_drag();
        });
        let p = Rc::clone(&ui);
        backdrop_drag.connect_drag_update(move |_, offset_x, offset_y| {
            p.handle_drag_update(offset_x, offset_y);
        });
        let p = Rc::clone(&ui);
        backdrop_drag.connect_drag_end(move |_, offset_x, offset_y| {
            p.handle_drag_end(offset_x, offset_y);
        });
        backdrop.add_controller(backdrop_drag);

        let weak = Rc::downgrade(&ui);
        close_button.connect_clicked(move |_| {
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

        ui
    }

    pub fn toggle(self: &Rc<Self>, page: CenterPage) {
        if self.open.get() && self.page.get() == page {
            self.close();
        } else {
            self.top_dragging.set(false);
            self.reveal_generation.set(self.reveal_generation.get() + 1);
            self.open.set(true);
            self.resize_to_monitor();
            self.switch_page(page);
            self.window.set_keyboard_mode(KeyboardMode::OnDemand);
            self.apply_reveal_fraction(1.0);
            self.window.present();
        }
    }

    pub fn close(&self) {
        if self.open.replace(false) {
            self.top_dragging.set(false);
            self.reveal_generation.set(self.reveal_generation.get() + 1);
            self.window.set_visible(false);
            self.window.set_keyboard_mode(KeyboardMode::None);
            self.reveal_fraction.set(0.0);
        }
    }

    pub fn debug_set_reveal(&self, fraction: f64) {
        self.apply_reveal_fraction(fraction);
    }

    fn monitor_height(&self) -> f64 {
        gtk::gdk::Display::default()
            .and_then(|display| display.monitors().item(0))
            .and_downcast::<gtk::gdk::Monitor>()
            .map(|monitor| f64::from(monitor.geometry().height()))
            .filter(|height| *height > 0.0)
            .unwrap_or(1042.0)
    }

    fn apply_reveal_fraction(&self, fraction: f64) {
        let fraction = fraction.clamp(0.0, 1.0);
        self.reveal_fraction.set(fraction);
        let height = self.monitor_height();
        let bottom_margin =
            ((height * (1.0 - fraction)).round() as i32).clamp(0, (height as i32 - 1).max(0));
        self.window.set_margin(Edge::Bottom, bottom_margin);
        // 遮罩随露出进度渐显；全开时为 1.0。
        self.backdrop
            .set_opacity((0.35 + 0.65 * fraction).clamp(0.0, 1.0));
    }

    /// 顶边下拉过程中由 evdev 连续驱动：从顶部往下露出（surface 高度跟手）。
    pub fn begin_top_drag(self: &Rc<Self>, progress: f64, left: bool) {
        let generation = self.reveal_generation.get() + 1;
        if !self.open.get() {
            self.top_dragging.set(true);
            self.reveal_generation.set(generation);
            self.open.set(true);
            self.resize_to_monitor();
            self.switch_page(if left {
                CenterPage::Notifications
            } else {
                CenterPage::Control
            });
            self.window.set_keyboard_mode(KeyboardMode::OnDemand);
            self.apply_reveal_fraction(progress.clamp(0.0, 1.0));
            self.window.present();
        } else if self.top_dragging.get() {
            self.reveal_generation.set(generation);
            self.apply_reveal_fraction(progress.clamp(0.0, 1.0));
        } else {
            return;
        }
        let weak = Rc::downgrade(self);
        let _ = gtk::glib::timeout_add_local_once(Duration::from_millis(650), move || {
            if let Some(ui) = weak.upgrade() {
                if ui.top_dragging.get() && ui.reveal_generation.get() == generation {
                    warn!("顶边拖拽看门狗触发，自动结束拖拽态");
                    ui.end_top_drag(ui.reveal_fraction.get() >= 0.15, left);
                }
            }
        });
    }

    pub fn end_top_drag(self: &Rc<Self>, open: bool, _left: bool) {
        if !self.top_dragging.get() {
            return;
        }
        self.top_dragging.set(false);
        if open {
            self.animate_to(1.0, false);
        } else {
            self.animate_to(0.0, true);
        }
    }

    pub fn is_top_dragging(&self) -> bool {
        self.top_dragging.get()
    }

    fn begin_close_drag(&self) {
        // 取消可能还在跑的展开/收回过渡，从当前 reveal 值开始跟手。
        self.reveal_generation.set(self.reveal_generation.get() + 1);
        self.close_drag_min_fraction.set(self.reveal_fraction.get());
        self.close_drag_reversed.set(false);
    }

    /// 面板内向上拖拽：surface 底边跟手上移；往回（下）拖也实时恢复。
    fn handle_drag_update(&self, offset_x: f64, offset_y: f64) {
        if !self.open.get() || self.top_dragging.get() {
            return;
        }
        if offset_y.abs() > offset_x.abs() && offset_y.abs() > 1.0 {
            let height = self.monitor_height();
            let fraction = ((height + offset_y) / height).clamp(0.0, 1.0);
            let min = self.close_drag_min_fraction.get();
            if fraction < min {
                // 新的更靠上的位置：还在继续上拖。
                self.close_drag_min_fraction.set(fraction);
                self.close_drag_reversed.set(false);
            } else if fraction - min >= 0.025 {
                // 上拖一段后又往（下）拖回超过 2.5% 屏高 → 视为拖回取消关闭。
                self.close_drag_reversed.set(true);
            }
            self.apply_reveal_fraction(fraction);
        }
    }

    fn handle_drag_end(self: &Rc<Self>, offset_x: f64, offset_y: f64) {
        if !self.open.get() || self.top_dragging.get() {
            return;
        }
        let height = self.monitor_height();
        if offset_x.abs() < 8.0 && offset_y.abs() < 8.0 {
            // 轻点遮罩/面板不关闭；只允许上滑跟手后松手确认，或关闭按钮 / Esc。
            self.animate_to(1.0, false);
            return;
        }
        if offset_y.abs() >= offset_x.abs() && offset_y < 0.0 {
            let fraction = ((height + offset_y) / height).clamp(0.0, 1.0);
            if !self.close_drag_reversed.get() && fraction <= 0.90 {
                self.animate_to(0.0, true);
            } else {
                self.animate_to(1.0, false);
            }
            return;
        }
        if offset_x.abs() > offset_y.abs() && offset_x.abs() > 80.0 {
            self.apply_reveal_fraction(1.0);
            match (self.page.get(), offset_x < 0.0) {
                (CenterPage::Notifications, true) => {
                    self.switch_page_slide(CenterPage::Control, true)
                }
                (CenterPage::Control, false) => {
                    self.switch_page_slide(CenterPage::Notifications, false)
                }
                _ => {}
            }
            return;
        }
        self.animate_to(1.0, false);
    }

    fn animate_to(self: &Rc<Self>, target: f64, hide_after: bool) {
        let start = self.reveal_fraction.get();
        let generation = self.reveal_generation.get() + 1;
        self.reveal_generation.set(generation);
        let weak = Rc::downgrade(self);
        let mut step: u32 = 0;
        let steps: u32 = 12;
        let _ = gtk::glib::timeout_add_local(Duration::from_millis(16), move || {
            let Some(ui) = weak.upgrade() else {
                return gtk::glib::ControlFlow::Break;
            };
            if ui.reveal_generation.get() != generation {
                return gtk::glib::ControlFlow::Break;
            }
            step += 1;
            let t = f64::from(step) / f64::from(steps);
            let eased = 1.0 - (1.0 - t).powi(3);
            ui.apply_reveal_fraction(start + (target - start) * eased);
            if step >= steps {
                ui.apply_reveal_fraction(target);
                if hide_after {
                    ui.open.set(false);
                    ui.top_dragging.set(false);
                    ui.window.set_keyboard_mode(KeyboardMode::None);
                    ui.window.set_visible(false);
                    ui.reveal_fraction.set(0.0);
                }
                return gtk::glib::ControlFlow::Break;
            }
            gtk::glib::ControlFlow::Continue
        });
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

    fn switch_page(&self, page: CenterPage) {
        self.stack
            .set_transition_type(gtk::StackTransitionType::Crossfade);
        self.stack.set_transition_duration(160);
        self.apply_page(page);
    }

    /// 横向拖拽切页：通知 → 控制向左滑；控制 → 通知向右滑。
    fn switch_page_slide(&self, page: CenterPage, left: bool) {
        self.stack.set_transition_type(if left {
            gtk::StackTransitionType::SlideLeft
        } else {
            gtk::StackTransitionType::SlideRight
        });
        self.stack.set_transition_duration(180);
        self.apply_page(page);
    }

    fn apply_page(&self, page: CenterPage) {
        self.page.set(page);
        self.stack.set_visible_child_name(page.stack_name());
        self.title_label.set_text(page.title());
        self.panel.remove_css_class("center-panel-notifications");
        self.panel.remove_css_class("center-panel-control");
        match page {
            CenterPage::Notifications => {
                self.panel.add_css_class("center-panel-notifications");
                self.panel.set_halign(gtk::Align::Center);
                self.panel.set_margin_end(0);
            }
            CenterPage::Control => {
                self.panel.add_css_class("center-panel-control");
                self.panel.set_halign(gtk::Align::End);
                self.panel.set_margin_end(36);
            }
        }
    }

    pub fn refresh(&self, state: &AppState) {
        let now = chrono::Local::now();
        let weekday = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"]
            [now.weekday().num_days_from_monday() as usize];
        self.notifications_date
            .set_text(&format!("{}月{}日 {weekday}", now.month(), now.day()));
        self.notifications_clock
            .set_text(&now.format("%H:%M").to_string());

        let volume = f64::from(state.audio.volume_pct);
        if (self.volume_scale.value() - volume).abs() > 0.5 {
            self.updating_volume.set(true);
            self.volume_scale.set_value(volume);
            self.updating_volume.set(false);
        }
        self.volume_label.set_text(&if state.audio.muted {
            format!("音量 {}%（静音）", state.audio.volume_pct)
        } else {
            format!("音量 {}%", state.audio.volume_pct)
        });

        let brightness = f64::from(state.brightness_pct.clamp(1, 100));
        if (self.brightness_scale.value() - brightness).abs() > 0.5 {
            self.updating_brightness.set(true);
            self.brightness_scale.set_value(brightness);
            self.updating_brightness.set(false);
        }
        self.brightness_label
            .set_text(&format!("亮度 {}%", state.brightness_pct));

        set_tile_text(
            &self.mute_button,
            if state.audio.muted {
                "取消静音"
            } else {
                "静音"
            },
        );
        set_tile_active(&self.mute_button, state.audio.muted);
        self.rotation_locked.set(state.rotation_locked);
        set_tile_text(
            &self.rotation_button,
            if state.rotation_locked {
                "旋转锁：开"
            } else {
                "旋转锁：关"
            },
        );
        set_tile_active(&self.rotation_button, state.rotation_locked);
        self.mode_policy.set(state.mode_policy);
        set_tile_text(
            &self.mode_button,
            &format!("模式：{}", state.mode_policy.label()),
        );
        set_tile_active(&self.mode_button, state.mode_policy != ModePolicy::Auto);
        self.dnd.set(state.dnd);
        set_tile_text(
            &self.dnd_button,
            if state.dnd {
                "勿扰：开"
            } else {
                "勿扰：关"
            },
        );
        set_tile_active(&self.dnd_button, state.dnd);
        self.theme_scheme.set(state.theme_scheme);
        set_tile_text(
            &self.theme_button,
            match state.theme_scheme {
                ThemeScheme::Auto => "主题：跟随系统",
                ThemeScheme::Light => "主题：亮色",
                ThemeScheme::Dark => "主题：暗色",
            },
        );
        self.wifi_enabled.set(state.wifi.enabled);
        set_tile_text(
            &self.wifi_button,
            if state.wifi.enabled {
                "Wi‑Fi：开"
            } else {
                "Wi‑Fi：关"
            },
        );
        set_tile_active(&self.wifi_button, state.wifi.enabled);
        self.bluetooth_powered.set(state.bluetooth.powered);
        set_tile_text(
            &self.bluetooth_button,
            if state.bluetooth.powered {
                "蓝牙：开"
            } else {
                "蓝牙：关"
            },
        );
        set_tile_active(&self.bluetooth_button, state.bluetooth.powered);
        let profile = state.battery.power_profile.clone();
        let profile_label = match profile.as_str() {
            "power-saver" => "省电",
            "balanced" => "均衡",
            "performance" => "性能",
            "" => "—",
            other => other,
        };
        set_tile_text(&self.power_button, &format!("电源：{profile_label}"));
        set_tile_active(&self.power_button, profile == "performance");
        *self.power_profile.borrow_mut() = profile;

        let wifi = if state.wifi.enabled {
            state
                .wifi
                .connected_ssid
                .clone()
                .unwrap_or_else(|| "未连接".into())
        } else {
            "关闭".into()
        };
        let bluetooth = if state.bluetooth.powered {
            format!("已开启，已连接 {} 台", state.bluetooth.connected_devices)
        } else {
            "关闭".into()
        };
        self.status_label.set_text(&format!(
            "Wi‑Fi：{wifi} · 蓝牙：{bluetooth}\n电池：{}% · 电源模式：{}",
            state.battery.pct,
            if state.battery.power_profile.is_empty() {
                "—"
            } else {
                state.battery.power_profile.as_str()
            }
        ));

        let ids = state
            .notifications
            .iter()
            .map(|notification| notification.id)
            .collect::<Vec<_>>();
        if *self.last_notification_ids.borrow() != ids {
            *self.last_notification_ids.borrow_mut() = ids;
            self.rebuild_notifications(&state.notifications);
        }
    }

    fn rebuild_notifications(&self, notifications: &[NotificationEntry]) {
        while let Some(child) = self.notifications_list.first_child() {
            child.unparent();
        }
        let empty = notifications.is_empty();
        self.notifications_title.set_visible(empty);
        self.notifications_hint.set_visible(empty);
        self.clear_notifications_button.set_sensitive(!empty);
        for notification in notifications {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.add_css_class("center-notification-row");
            let badge = gtk::Label::new(Some(
                &notification
                    .app_name
                    .chars()
                    .next()
                    .unwrap_or('•')
                    .to_string(),
            ));
            badge.add_css_class("center-notification-icon");
            badge.set_valign(gtk::Align::Start);
            badge.set_halign(gtk::Align::Center);
            let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
            texts.set_hexpand(true);
            let summary = gtk::Label::new(Some(&notification.summary));
            summary.add_css_class("center-notification-summary");
            summary.set_xalign(0.0);
            summary.set_wrap(true);
            let meta = gtk::Label::new(Some(&format!(
                "{} · {}",
                notification.app_name, notification.time
            )));
            meta.add_css_class("center-notification-meta");
            meta.set_xalign(0.0);
            let body_text = if notification.body.trim().is_empty() {
                String::new()
            } else {
                notification.body.chars().take(180).collect::<String>()
            };
            let body = gtk::Label::new(Some(&body_text));
            body.add_css_class("center-notification-body");
            body.set_xalign(0.0);
            body.set_wrap(true);
            texts.append(&summary);
            texts.append(&meta);
            if !body_text.is_empty() {
                texts.append(&body);
            }
            row.append(&badge);
            row.append(&texts);
            let close = gtk::Button::with_label("×");
            close.add_css_class("center-notification-close");
            let id = notification.id;
            let commands = self.commands.clone();
            close.connect_clicked(move |_| {
                if let Err(error) = commands.try_send(AppCommand::CloseNotification { id }) {
                    warn!(%error, id, "通知 CloseNotification 发送失败");
                }
            });
            row.append(&close);
            self.notifications_list.append(&row);
        }
    }

    fn resize_to_monitor(&self) {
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
        self.window
            .set_default_size(geometry.width(), geometry.height());
    }
}

/// iPadOS 风格磁贴：左侧 symbolic 图标 + 右侧文字，居中。
fn icon_tile(icon_name: &str, text: &str) -> gtk::Button {
    let button = gtk::Button::new();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.set_halign(gtk::Align::Center);
    content.set_valign(gtk::Align::Center);
    let image = gtk::Image::from_icon_name(icon_name);
    image.set_pixel_size(18);
    let label = gtk::Label::new(Some(text));
    content.append(&image);
    content.append(&label);
    button.set_child(Some(&content));
    button
}

/// 切换控制中心磁贴的激活态视觉类名。
fn set_tile_active(button: &gtk::Button, active: bool) {
    if active {
        button.add_css_class("center-tile-active");
    } else {
        button.remove_css_class("center-tile-active");
    }
}

/// 动态更新 `icon_tile` 内的文字标签，保留左侧图标。
fn set_tile_text(button: &gtk::Button, text: &str) {
    let Some(child) = button.child() else {
        return;
    };
    let Some(content) = child.downcast_ref::<gtk::Box>() else {
        return;
    };
    let mut next = content.first_child();
    while let Some(widget) = next {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            label.set_text(text);
            return;
        }
        next = widget.next_sibling();
    }
}

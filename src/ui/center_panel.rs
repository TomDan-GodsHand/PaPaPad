//! 控制中心 & 通知中心（方案 A · Win11 经典双区紧凑 Fluent 2 弹窗）。
//!
//! 布局规则：
//! - **桌面模式**：从 Dock 对应位置点击弹出（透明空白点击关闭层，无 Smoke 遮罩）；
//!   - 控制中心贴近 Dock 状态簇上方/旁侧。
//!   - 通知中心靠边缘纵向拉满，留出上下边缘空白，列表从下到上堆叠。
//! - **平板模式**：点击顶栏对应按钮弹出 + 全屏 Fluent 2 Smoke 遮罩；
//!   - 控制中心贴近右上角状态簇下方（不居中）。
//!   - 通知中心靠左边缘纵向拉满，留出上下边缘空白（不居中）。
//! - **通知交互**：单条通知支持左右滑动清除（位移超过阈值）以及点击打开/跳转到对应应用。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::warn;

use crate::core::config::DockPosition;
use crate::core::state::{
    AppEntry, AppState, FormFactor, ModePolicy, NiriWindow, NotificationEntry, ThemeScheme,
};
use crate::protocol::AppCommand;
use crate::ui::metrics::{
    CONTROL_CENTER_WIDTH_DESKTOP, CONTROL_CENTER_WIDTH_TABLET, NOTIFY_CARD_WIDTH_DESKTOP,
    NOTIFY_CARD_WIDTH_TABLET, NOTIFY_CENTER_WIDTH_DESKTOP, NOTIFY_CENTER_WIDTH_TABLET,
    PANEL_DOCK_GAP, PANEL_EDGE_MARGIN, SWIPE_DISMISS_THRESHOLD, TABLET_TOPBAR_GAP,
};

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
}

struct TileRef {
    button: gtk::Button,
    icon: gtk::Image,
    caption: gtk::Label,
}

impl TileRef {
    fn new(icon_name: &str, caption_text: &str) -> Self {
        let button = gtk::Button::new();
        button.add_css_class("cc-tile-item");

        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.set_halign(gtk::Align::Fill);
        root.set_valign(gtk::Align::Start);

        let icon_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        icon_box.add_css_class("cc-tile-icon-box");
        icon_box.set_halign(gtk::Align::Fill);
        icon_box.set_valign(gtk::Align::Center);

        let icon = gtk::Image::from_icon_name(icon_name);
        icon.set_pixel_size(16);
        icon.set_hexpand(true);
        icon.set_halign(gtk::Align::Center);
        icon.set_valign(gtk::Align::Center);
        icon_box.append(&icon);

        let caption = gtk::Label::new(Some(caption_text));
        caption.add_css_class("cc-tile-caption");
        caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
        caption.set_max_width_chars(10);
        caption.set_halign(gtk::Align::Center);

        root.append(&icon_box);
        root.append(&caption);
        button.set_child(Some(&root));

        Self {
            button,
            icon,
            caption,
        }
    }

    fn set_active(&self, active: bool) {
        if active {
            self.button.add_css_class("is-active");
        } else {
            self.button.remove_css_class("is-active");
        }
    }

    fn set_caption(&self, text: &str) {
        self.caption.set_text(text);
    }

    fn set_icon(&self, icon_name: &str) {
        self.icon.set_icon_name(Some(icon_name));
    }
}

pub struct CenterPanelUi {
    window: gtk::ApplicationWindow,
    panel: gtk::Box,
    backdrop: gtk::Box,
    stack: gtk::Stack,
    dock_position: Cell<DockPosition>,
    form_factor: Cell<FormFactor>,

    // ── 通知中心 ───────────────────────────────────────────────────────
    notif_count_badge: gtk::Label,
    notif_dnd_button: gtk::Button,
    notif_clear_button: gtk::Button,
    notif_empty_box: gtk::Box,
    notif_scrolled: gtk::ScrolledWindow,
    notif_list: gtk::Box,
    last_notification_ids: RefCell<Vec<u32>>,
    cached_notifications: RefCell<Vec<NotificationEntry>>,
    cached_windows: RefCell<Vec<NiriWindow>>,
    cached_apps: RefCell<Vec<AppEntry>>,

    // ── 控制中心 ───────────────────────────────────────────────────────
    wifi_tile: TileRef,
    bt_tile: TileRef,
    mode_tile: TileRef,
    power_tile: TileRef,
    rotation_tile: TileRef,
    dnd_tile: TileRef,
    theme_tile: TileRef,
    vkbd_tile: TileRef,
    mute_tile: TileRef,

    brightness_scale: gtk::Scale,
    brightness_pct_label: gtk::Label,
    auto_brightness_btn: gtk::Button,
    volume_scale: gtk::Scale,
    volume_pct_label: gtk::Label,
    volume_mute_icon_btn: gtk::Button,
    volume_mute_icon: gtk::Image,

    footer_battery_label: gtk::Label,
    footer_notif_label: gtk::Label,

    // ── 状态 ───────────────────────────────────────────────────────────
    open: Cell<bool>,
    page: Cell<CenterPage>,

    updating_volume: Cell<bool>,
    updating_brightness: Cell<bool>,
    auto_brightness: Cell<bool>,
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
        dock_position: DockPosition,
        theme_class: &str,
    ) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad 通知中心 / 控制中心"));
        window.set_decorated(false);
        window.add_css_class("papapad-surface");
        window.add_css_class("center-panel-window");
        window.add_css_class("mode-desktop");
        window.add_css_class(theme_class);
        window.set_visible(false);

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-center-panel"));
            window.set_layer(Layer::Overlay);
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(0);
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

        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        panel.add_css_class("center-panel");
        panel.set_overflow(gtk::Overflow::Hidden);

        let stack = gtk::Stack::new();
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);
        stack.set_vexpand(true);
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_transition_duration(150);

        // ── 通知中心页（方案 A：靠边纵向拉满、从下到上排布） ──────────────
        let notifications_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        notifications_page.add_css_class("center-page");
        notifications_page.add_css_class("notif-page");
        notifications_page.set_vexpand(true);

        let notif_header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        notif_header.add_css_class("notif-header");

        let notif_title = gtk::Label::new(Some("通知中心"));
        notif_title.add_css_class("notif-header-title");
        notif_title.set_xalign(0.0);

        let notif_count_badge = gtk::Label::new(Some("0"));
        notif_count_badge.add_css_class("notif-count-badge");
        notif_count_badge.set_visible(false);

        let notif_header_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        notif_header_spacer.set_hexpand(true);

        let notif_dnd_button = gtk::Button::with_label("勿扰");
        notif_dnd_button.add_css_class("f2-btn-subtle");
        notif_dnd_button.add_css_class("notif-dnd-btn");

        let notif_clear_button = gtk::Button::with_label("清空");
        notif_clear_button.add_css_class("f2-btn-subtle");
        notif_clear_button.add_css_class("notif-clear-btn");

        notif_header.append(&notif_title);
        notif_header.append(&notif_count_badge);
        notif_header.append(&notif_header_spacer);
        notif_header.append(&notif_dnd_button);
        notif_header.append(&notif_clear_button);

        let notif_body_stack = gtk::Box::new(gtk::Orientation::Vertical, 0);
        notif_body_stack.add_css_class("notif-body");
        notif_body_stack.set_vexpand(true);

        let notif_empty_box = gtk::Box::new(gtk::Orientation::Vertical, 10);
        notif_empty_box.add_css_class("notif-empty-box");
        notif_empty_box.set_vexpand(true);
        notif_empty_box.set_halign(gtk::Align::Center);
        notif_empty_box.set_valign(gtk::Align::Center);

        let empty_icon_wrap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        empty_icon_wrap.add_css_class("notif-empty-icon");
        empty_icon_wrap.set_halign(gtk::Align::Center);
        let empty_icon = gtk::Image::from_icon_name("preferences-system-notifications-symbolic");
        empty_icon.set_pixel_size(20);
        empty_icon.set_hexpand(true);
        empty_icon.set_halign(gtk::Align::Center);
        empty_icon.set_valign(gtk::Align::Center);
        empty_icon_wrap.append(&empty_icon);

        let empty_label = gtk::Label::new(Some("暂无新通知"));
        empty_label.add_css_class("notif-empty-label");
        notif_empty_box.append(&empty_icon_wrap);
        notif_empty_box.append(&empty_label);

        let notif_list = gtk::Box::new(gtk::Orientation::Vertical, 8);
        notif_list.add_css_class("notif-list-box");
        notif_list.set_vexpand(true);
        notif_list.set_valign(gtk::Align::End);

        let notif_scrolled = gtk::ScrolledWindow::new();
        notif_scrolled.add_css_class("notif-scrolled");
        notif_scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        notif_scrolled.set_vexpand(true);
        notif_scrolled.set_propagate_natural_height(false);
        notif_scrolled.set_child(Some(&notif_list));
        notif_scrolled.set_visible(false);

        notif_body_stack.append(&notif_empty_box);
        notif_body_stack.append(&notif_scrolled);

        notifications_page.append(&notif_header);
        notifications_page.append(&notif_body_stack);
        stack.add_named(&notifications_page, Some("notifications"));

        // ── 控制中心页（方案 A：3×3 紧凑磁贴 + 细长双滑块 + 沉底 Footer） ──
        let control_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        control_page.add_css_class("center-page");
        control_page.add_css_class("cc-page");

        let control_main = gtk::Box::new(gtk::Orientation::Vertical, 16);
        control_main.add_css_class("cc-main");

        let wifi_tile = TileRef::new("network-wireless-symbolic", "Wi‑Fi");
        let bt_tile = TileRef::new("bluetooth-active-symbolic", "蓝牙");
        let mode_tile = TileRef::new("view-dual-symbolic", "模式·自动");
        let power_tile = TileRef::new("power-profile-balanced-symbolic", "电源·均衡");
        let rotation_tile = TileRef::new("rotation-allowed-symbolic", "自动旋转");
        let dnd_tile = TileRef::new("notifications-disabled-symbolic", "勿扰·关");
        let theme_tile = TileRef::new("weather-clear-night-symbolic", "主题·自动");
        let vkbd_tile = TileRef::new("input-keyboard-symbolic", "软键盘");
        let mute_tile = TileRef::new("audio-volume-high-symbolic", "静音");

        let tiles_grid = gtk::Grid::new();
        tiles_grid.add_css_class("cc-tiles-grid");
        tiles_grid.set_column_homogeneous(true);
        tiles_grid.set_column_spacing(10);
        tiles_grid.set_row_spacing(12);
        tiles_grid.attach(&wifi_tile.button, 0, 0, 1, 1);
        tiles_grid.attach(&bt_tile.button, 1, 0, 1, 1);
        tiles_grid.attach(&mode_tile.button, 2, 0, 1, 1);
        tiles_grid.attach(&power_tile.button, 0, 1, 1, 1);
        tiles_grid.attach(&rotation_tile.button, 1, 1, 1, 1);
        tiles_grid.attach(&dnd_tile.button, 2, 1, 1, 1);
        tiles_grid.attach(&theme_tile.button, 0, 2, 1, 1);
        tiles_grid.attach(&vkbd_tile.button, 1, 2, 1, 1);
        tiles_grid.attach(&mute_tile.button, 2, 2, 1, 1);

        let sliders_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
        sliders_box.add_css_class("cc-sliders");

        // 亮度滑块行
        let brightness_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let brightness_icon = gtk::Image::from_icon_name("display-brightness-symbolic");
        brightness_icon.set_pixel_size(16);
        brightness_icon.add_css_class("cc-slider-icon");
        let brightness_icon_wrap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        brightness_icon_wrap.set_size_request(26, 26);
        brightness_icon_wrap.set_halign(gtk::Align::Center);
        brightness_icon_wrap.set_valign(gtk::Align::Center);
        brightness_icon_wrap.append(&brightness_icon);

        let brightness_scale =
            gtk::Scale::with_range(gtk::Orientation::Horizontal, 1.0, 100.0, 1.0);
        brightness_scale.add_css_class("cc-slider");
        brightness_scale.set_draw_value(false);
        brightness_scale.set_hexpand(true);

        let brightness_pct_label = gtk::Label::new(Some("50%"));
        brightness_pct_label.add_css_class("cc-slider-pct");
        brightness_pct_label.set_xalign(1.0);
        brightness_pct_label.set_width_chars(4);

        let auto_brightness_btn = gtk::Button::with_label("自动");
        auto_brightness_btn.add_css_class("f2-btn-subtle");
        auto_brightness_btn.add_css_class("cc-auto-brightness-btn");
        auto_brightness_btn.set_valign(gtk::Align::Center);
        auto_brightness_btn.set_tooltip_text(Some("自动亮度（环境光传感器）"));

        brightness_row.append(&brightness_icon_wrap);
        brightness_row.append(&brightness_scale);
        brightness_row.append(&brightness_pct_label);
        brightness_row.append(&auto_brightness_btn);

        // 音量滑块行
        let volume_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let volume_mute_icon = gtk::Image::from_icon_name("audio-volume-high-symbolic");
        volume_mute_icon.set_pixel_size(16);
        let volume_mute_icon_btn = gtk::Button::new();
        volume_mute_icon_btn.add_css_class("f2-btn-subtle");
        volume_mute_icon_btn.add_css_class("cc-slider-mute-btn");
        volume_mute_icon_btn.set_size_request(26, 26);
        volume_mute_icon_btn.set_child(Some(&volume_mute_icon));
        volume_mute_icon_btn.set_tooltip_text(Some("静音 / 取消静音"));

        let volume_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 150.0, 1.0);
        volume_scale.add_css_class("cc-slider");
        volume_scale.set_draw_value(false);
        volume_scale.set_hexpand(true);

        let volume_pct_label = gtk::Label::new(Some("50%"));
        volume_pct_label.add_css_class("cc-slider-pct");
        volume_pct_label.set_xalign(1.0);
        volume_pct_label.set_width_chars(4);

        volume_row.append(&volume_mute_icon_btn);
        volume_row.append(&volume_scale);
        volume_row.append(&volume_pct_label);

        sliders_box.append(&brightness_row);
        sliders_box.append(&volume_row);

        control_main.append(&tiles_grid);
        control_main.append(&sliders_box);

        // 沉底 Footer（电量 + 通知快捷入口 + 设置按钮）
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        footer.add_css_class("cc-footer");

        let battery_icon = gtk::Image::from_icon_name("battery-good-symbolic");
        battery_icon.set_pixel_size(16);
        battery_icon.add_css_class("cc-footer-icon");
        let footer_battery_label = gtk::Label::new(Some("—%"));
        footer_battery_label.add_css_class("cc-footer-text");
        footer_battery_label.set_xalign(0.0);

        let footer_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        footer_spacer.set_hexpand(true);

        let footer_notif_btn = gtk::Button::new();
        footer_notif_btn.add_css_class("f2-btn-subtle");
        footer_notif_btn.add_css_class("cc-footer-btn");
        footer_notif_btn.set_tooltip_text(Some("打开通知中心"));
        let footer_notif_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let footer_notif_icon = gtk::Image::from_icon_name("preferences-system-notifications-symbolic");
        footer_notif_icon.set_pixel_size(14);
        let footer_notif_label = gtk::Label::new(Some("0"));
        footer_notif_label.add_css_class("cc-footer-text");
        footer_notif_box.append(&footer_notif_icon);
        footer_notif_box.append(&footer_notif_label);
        footer_notif_btn.set_child(Some(&footer_notif_box));

        let footer_settings_btn = gtk::Button::from_icon_name("emblem-system-symbolic");
        footer_settings_btn.add_css_class("f2-btn-subtle");
        footer_settings_btn.add_css_class("cc-footer-icon-btn");
        footer_settings_btn.set_tooltip_text(Some("系统设置"));

        footer.append(&battery_icon);
        footer.append(&footer_battery_label);
        footer.append(&footer_spacer);
        footer.append(&footer_notif_btn);
        footer.append(&footer_settings_btn);

        control_page.append(&control_main);
        control_page.append(&footer);
        stack.add_named(&control_page, Some("control"));
        stack.set_visible_child_name("control");

        panel.append(&stack);
        root.set_child(Some(&backdrop));
        root.add_overlay(&panel);
        window.set_child(Some(&root));

        let ui = Rc::new(Self {
            window,
            panel,
            backdrop,
            stack,
            dock_position: Cell::new(dock_position),
            form_factor: Cell::new(FormFactor::Desktop),
            notif_count_badge,
            notif_dnd_button,
            notif_clear_button,
            notif_empty_box,
            notif_scrolled,
            notif_list,
            last_notification_ids: RefCell::new(Vec::new()),
            cached_notifications: RefCell::new(Vec::new()),
            cached_windows: RefCell::new(Vec::new()),
            cached_apps: RefCell::new(Vec::new()),
            wifi_tile,
            bt_tile,
            mode_tile,
            power_tile,
            rotation_tile,
            dnd_tile,
            theme_tile,
            vkbd_tile,
            mute_tile,
            brightness_scale,
            brightness_pct_label,
            auto_brightness_btn,
            volume_scale,
            volume_pct_label,
            volume_mute_icon_btn,
            volume_mute_icon,
            footer_battery_label,
            footer_notif_label,
            open: Cell::new(false),
            page: Cell::new(CenterPage::Control),
            updating_volume: Cell::new(false),
            updating_brightness: Cell::new(false),
            auto_brightness: Cell::new(false),
            rotation_locked: Cell::new(false),
            mode_policy: Cell::new(ModePolicy::Auto),
            dnd: Cell::new(false),
            wifi_enabled: Cell::new(false),
            bluetooth_powered: Cell::new(false),
            power_profile: RefCell::new(String::new()),
            theme_scheme: Cell::new(ThemeScheme::Auto),
            commands,
        });

        ui.apply_layout();

        // ── 控制中心交互绑定 ────────────────────────────────────────────
        {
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
        }
        {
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
        }
        {
            let p = Rc::clone(&ui);
            ui.volume_mute_icon_btn.connect_clicked(move |_| {
                if let Err(error) = p.commands.try_send(AppCommand::ToggleMute) {
                    warn!(%error, "控制中心 ToggleMute 发送失败");
                }
            });
        }
        {
            let p = Rc::clone(&ui);
            ui.mute_tile.button.connect_clicked(move |_| {
                if let Err(error) = p.commands.try_send(AppCommand::ToggleMute) {
                    warn!(%error, "控制中心静音磁贴发送失败");
                }
            });
        }
        {
            let p = Rc::clone(&ui);
            ui.rotation_tile.button.connect_clicked(move |_| {
                let locked = !p.rotation_locked.get();
                if let Err(error) = p.commands.try_send(AppCommand::SetRotationLock { locked }) {
                    warn!(%error, locked, "控制中心 SetRotationLock 发送失败");
                }
            });
        }
        {
            let p = Rc::clone(&ui);
            ui.mode_tile.button.connect_clicked(move |_| {
                let next = match p.mode_policy.get() {
                    ModePolicy::Auto => ModePolicy::ForceDesktop,
                    ModePolicy::ForceDesktop => ModePolicy::ForceTablet,
                    ModePolicy::ForceTablet => ModePolicy::Auto,
                };
                if let Err(error) = p.commands.try_send(AppCommand::SetModePolicy(next)) {
                    warn!(%error, ?next, "控制中心 SetModePolicy 发送失败");
                }
            });
        }
        {
            let p = Rc::clone(&ui);
            ui.dnd_tile.button.connect_clicked(move |_| {
                let enabled = !p.dnd.get();
                if let Err(error) = p.commands.try_send(AppCommand::SetDnd { enabled }) {
                    warn!(%error, enabled, "控制中心 SetDnd 发送失败");
                }
            });
        }
        {
            let p = Rc::clone(&ui);
            ui.notif_dnd_button.connect_clicked(move |_| {
                let enabled = !p.dnd.get();
                if let Err(error) = p.commands.try_send(AppCommand::SetDnd { enabled }) {
                    warn!(%error, enabled, "通知中心 SetDnd 发送失败");
                }
            });
        }
        {
            let p = Rc::clone(&ui);
            ui.notif_clear_button.connect_clicked(move |_| {
                if let Err(error) = p.commands.try_send(AppCommand::ClearNotifications) {
                    warn!(%error, "通知中心 ClearNotifications 发送失败");
                }
            });
        }
        {
            let p = Rc::clone(&ui);
            ui.wifi_tile.button.connect_clicked(move |_| {
                let enabled = !p.wifi_enabled.get();
                if let Err(error) = p.commands.try_send(AppCommand::SetWifiEnabled { enabled }) {
                    warn!(%error, enabled, "控制中心 SetWifiEnabled 发送失败");
                }
            });
        }
        {
            let p = Rc::clone(&ui);
            ui.bt_tile.button.connect_clicked(move |_| {
                let enabled = !p.bluetooth_powered.get();
                if let Err(error) = p
                    .commands
                    .try_send(AppCommand::SetBluetoothEnabled { enabled })
                {
                    warn!(%error, enabled, "控制中心 SetBluetoothEnabled 发送失败");
                }
            });
        }
        {
            let p = Rc::clone(&ui);
            ui.power_tile.button.connect_clicked(move |_| {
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
        }
        {
            let p = Rc::clone(&ui);
            ui.auto_brightness_btn.connect_clicked(move |_| {
                let enabled = !p.auto_brightness.get();
                if let Err(error) = p
                    .commands
                    .try_send(AppCommand::SetAutoBrightness { enabled })
                {
                    warn!(%error, enabled, "控制中心 SetAutoBrightness 发送失败");
                }
            });
        }
        {
            let p = Rc::clone(&ui);
            ui.vkbd_tile.button.connect_clicked(move |_| {
                if let Err(error) = p.commands.try_send(AppCommand::ToggleVkbd) {
                    warn!(%error, "控制中心 ToggleVkbd 发送失败");
                }
            });
        }
        {
            let p = Rc::clone(&ui);
            ui.theme_tile.button.connect_clicked(move |_| {
                let next = match p.theme_scheme.get() {
                    ThemeScheme::Auto => ThemeScheme::Light,
                    ThemeScheme::Light => ThemeScheme::Dark,
                    ThemeScheme::Dark => ThemeScheme::Auto,
                };
                if let Err(error) = p.commands.try_send(AppCommand::SetThemeScheme(next)) {
                    warn!(%error, ?next, "控制中心 SetThemeScheme 发送失败");
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            footer_notif_btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.switch_page(CenterPage::Notifications);
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            footer_settings_btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.close();
                }
                launch_settings_app();
            });
        }

        // ── 遮罩交互：轻点空白处关闭 ────────────────────────────────────
        {
            let backdrop_click = gtk::GestureClick::new();
            let weak = Rc::downgrade(&ui);
            backdrop_click.connect_released(move |_, _, _, _| {
                if let Some(ui) = weak.upgrade() {
                    ui.close();
                }
            });
            ui.backdrop.add_controller(backdrop_click);
        }

        // ── Escape 关闭 ────────────────────────────────────────────────
        {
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
        }

        ui
    }

    pub fn set_form(self: &Rc<Self>, form: FormFactor) {
        self.form_factor.set(form);
        self.window.remove_css_class("mode-desktop");
        self.window.remove_css_class("mode-tablet");
        self.window.add_css_class(form.css_class());
        self.apply_layout();
        // 卡片宽度依赖形态，重新渲染一次通知列表。
        let notifs = self.cached_notifications.borrow().clone();
        self.rebuild_notifications(&notifs);
    }

    pub fn set_dock_position(&self, pos: DockPosition) {
        self.dock_position.set(pos);
        self.apply_layout();
    }

    fn apply_layout(&self) {
        let form = self.form_factor.get();
        let page = self.page.get();

        self.panel.set_margin_top(0);
        self.panel.set_margin_bottom(0);
        self.panel.set_margin_start(0);
        self.panel.set_margin_end(0);
        self.panel.remove_css_class("center-panel-notifications");
        self.panel.remove_css_class("center-panel-control");

        match (form, page) {
            // ── 控制中心：始终贴近控制按钮周围（绝不居中） ────────────────
            (FormFactor::Tablet, CenterPage::Control) => {
                self.panel.add_css_class("center-panel-control");
                self.panel.set_halign(gtk::Align::End);
                self.panel.set_valign(gtk::Align::Start);
                self.panel.set_margin_top(TABLET_TOPBAR_GAP);
                self.panel.set_margin_end(PANEL_EDGE_MARGIN);
                self.panel.set_size_request(CONTROL_CENTER_WIDTH_TABLET, -1);
            }
            (FormFactor::Desktop, CenterPage::Control) => {
                self.panel.add_css_class("center-panel-control");
                self.panel
                    .set_size_request(CONTROL_CENTER_WIDTH_DESKTOP, -1);
                match self.dock_position.get() {
                    DockPosition::Bottom => {
                        self.panel.set_halign(gtk::Align::End);
                        self.panel.set_valign(gtk::Align::End);
                        self.panel.set_margin_end(PANEL_EDGE_MARGIN);
                        self.panel.set_margin_bottom(PANEL_DOCK_GAP);
                    }
                    DockPosition::Top => {
                        self.panel.set_halign(gtk::Align::End);
                        self.panel.set_valign(gtk::Align::Start);
                        self.panel.set_margin_end(PANEL_EDGE_MARGIN);
                        self.panel.set_margin_top(PANEL_DOCK_GAP);
                    }
                    DockPosition::Left => {
                        self.panel.set_halign(gtk::Align::Start);
                        self.panel.set_valign(gtk::Align::End);
                        self.panel.set_margin_start(PANEL_DOCK_GAP);
                        self.panel.set_margin_bottom(PANEL_EDGE_MARGIN);
                    }
                    DockPosition::Right => {
                        self.panel.set_halign(gtk::Align::End);
                        self.panel.set_valign(gtk::Align::End);
                        self.panel.set_margin_end(PANEL_DOCK_GAP);
                        self.panel.set_margin_bottom(PANEL_EDGE_MARGIN);
                    }
                }
            }

            // ── 通知中心：靠边缘纵向拉满，留出上下边缘空白（绝不居中） ───
            (FormFactor::Tablet, CenterPage::Notifications) => {
                self.panel.add_css_class("center-panel-notifications");
                self.panel.set_halign(gtk::Align::Start);
                self.panel.set_valign(gtk::Align::Fill);
                self.panel.set_margin_start(PANEL_EDGE_MARGIN);
                self.panel.set_margin_top(TABLET_TOPBAR_GAP);
                self.panel.set_margin_bottom(PANEL_EDGE_MARGIN);
                self.panel.set_size_request(NOTIFY_CENTER_WIDTH_TABLET, -1);
            }
            (FormFactor::Desktop, CenterPage::Notifications) => {
                self.panel.add_css_class("center-panel-notifications");
                self.panel.set_valign(gtk::Align::Fill);
                self.panel.set_size_request(NOTIFY_CENTER_WIDTH_DESKTOP, -1);
                match self.dock_position.get() {
                    DockPosition::Bottom => {
                        self.panel.set_halign(gtk::Align::End);
                        self.panel.set_margin_end(PANEL_EDGE_MARGIN);
                        self.panel.set_margin_top(PANEL_EDGE_MARGIN);
                        self.panel.set_margin_bottom(PANEL_DOCK_GAP);
                    }
                    DockPosition::Top => {
                        self.panel.set_halign(gtk::Align::End);
                        self.panel.set_margin_end(PANEL_EDGE_MARGIN);
                        self.panel.set_margin_top(PANEL_DOCK_GAP);
                        self.panel.set_margin_bottom(PANEL_EDGE_MARGIN);
                    }
                    DockPosition::Left => {
                        self.panel.set_halign(gtk::Align::Start);
                        self.panel.set_margin_start(PANEL_DOCK_GAP);
                        self.panel.set_margin_top(PANEL_EDGE_MARGIN);
                        self.panel.set_margin_bottom(PANEL_EDGE_MARGIN);
                    }
                    DockPosition::Right => {
                        self.panel.set_halign(gtk::Align::End);
                        self.panel.set_margin_end(PANEL_DOCK_GAP);
                        self.panel.set_margin_top(PANEL_EDGE_MARGIN);
                        self.panel.set_margin_bottom(PANEL_EDGE_MARGIN);
                    }
                }
            }
        }
    }

    pub fn toggle(self: &Rc<Self>, page: CenterPage) {
        if self.open.get() && self.page.get() == page {
            self.close();
        } else {
            self.open.set(true);
            self.resize_to_monitor();
            self.switch_page(page);
            let keyboard_mode = if self.form_factor.get() == FormFactor::Tablet {
                KeyboardMode::None
            } else {
                KeyboardMode::OnDemand
            };
            self.window.set_keyboard_mode(keyboard_mode);
            self.window.set_visible(true);
            self.window.present();
        }
    }

    pub fn close(&self) {
        if self.open.replace(false) {
            self.window.set_visible(false);
            self.window.set_keyboard_mode(KeyboardMode::None);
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

    fn switch_page(&self, page: CenterPage) {
        self.stack
            .set_transition_type(gtk::StackTransitionType::Crossfade);
        self.stack.set_transition_duration(140);
        self.apply_page(page);
    }

    fn apply_page(&self, page: CenterPage) {
        self.page.set(page);
        self.stack.set_visible_child_name(page.stack_name());
        self.apply_layout();
    }

    pub fn refresh(self: &Rc<Self>, state: &AppState) {
        // 缓存窗口与应用列表，供点击通知时匹配跳转/打开。
        *self.cached_windows.borrow_mut() = state.niri.windows.clone();
        *self.cached_apps.borrow_mut() = state.apps.clone();

        // 音量 / 亮度滑块
        let volume = f64::from(state.audio.volume_pct);
        if (self.volume_scale.value() - volume).abs() > 0.5 {
            self.updating_volume.set(true);
            self.volume_scale.set_value(volume);
            self.updating_volume.set(false);
        }
        self.volume_pct_label
            .set_text(&format!("{}%", state.audio.volume_pct));
        self.volume_mute_icon.set_icon_name(Some(if state.audio.muted {
            "audio-volume-muted-symbolic"
        } else {
            "audio-volume-high-symbolic"
        }));
        if state.audio.muted {
            self.volume_mute_icon_btn.add_css_class("is-active");
        } else {
            self.volume_mute_icon_btn.remove_css_class("is-active");
        }

        let brightness = f64::from(state.brightness_pct.clamp(1, 100));
        if (self.brightness_scale.value() - brightness).abs() > 0.5 {
            self.updating_brightness.set(true);
            self.brightness_scale.set_value(brightness);
            self.updating_brightness.set(false);
        }
        self.brightness_pct_label
            .set_text(&format!("{}%", state.brightness_pct));

        self.auto_brightness.set(state.auto_brightness);
        if state.auto_brightness {
            self.auto_brightness_btn.add_css_class("is-active");
        } else {
            self.auto_brightness_btn.remove_css_class("is-active");
        }
        let auto_tip = if !state.auto_brightness {
            "自动亮度：已关闭".to_string()
        } else if !state.has_ambient_light_sensor {
            "自动亮度：未检测到光感传感器".to_string()
        } else if let Some(lux) = state.ambient_lux {
            format!("自动亮度：已开启（当前 {lux:.0} lux）")
        } else {
            "自动亮度：已开启（等待读数）".to_string()
        };
        self.auto_brightness_btn.set_tooltip_text(Some(&auto_tip));

        // 3×3 磁贴状态
        self.wifi_enabled.set(state.wifi.enabled);
        let wifi_label = if state.wifi.enabled {
            state
                .wifi
                .connected_ssid
                .clone()
                .unwrap_or_else(|| "Wi‑Fi 开".into())
        } else {
            "Wi‑Fi 关".into()
        };
        self.wifi_tile.set_caption(&wifi_label);
        self.wifi_tile.set_active(state.wifi.enabled);

        self.bluetooth_powered.set(state.bluetooth.powered);
        let bt_label = if state.bluetooth.powered {
            format!("蓝牙 ({})", state.bluetooth.connected_devices)
        } else {
            "蓝牙 关".into()
        };
        self.bt_tile.set_caption(&bt_label);
        self.bt_tile.set_active(state.bluetooth.powered);

        self.mode_policy.set(state.mode_policy);
        self.mode_tile
            .set_caption(&format!("模式·{}", state.mode_policy.label()));
        self.mode_tile
            .set_active(state.mode_policy != ModePolicy::Auto);

        let profile = state.battery.power_profile.as_str();
        let profile_label = match profile {
            "power-saver" => "省电",
            "balanced" => "均衡",
            "performance" => "性能",
            "" => "—",
            other => other,
        };
        self.power_tile
            .set_caption(&format!("电源·{profile_label}"));
        self.power_tile.set_active(profile == "performance");
        self.power_tile.set_icon(match profile {
            "power-saver" => "power-profile-power-saver-symbolic",
            "performance" => "power-profile-performance-symbolic",
            _ => "power-profile-balanced-symbolic",
        });
        *self.power_profile.borrow_mut() = profile.to_string();

        self.rotation_locked.set(state.rotation_locked);
        self.rotation_tile.set_caption(if state.rotation_locked {
            "方向锁定"
        } else {
            "自动旋转"
        });
        self.rotation_tile.set_active(state.rotation_locked);

        self.dnd.set(state.dnd);
        self.dnd_tile
            .set_caption(if state.dnd { "勿扰·开" } else { "勿扰·关" });
        self.dnd_tile.set_active(state.dnd);
        self.notif_dnd_button
            .set_label(if state.dnd { "勿扰中" } else { "勿扰" });
        if state.dnd {
            self.notif_dnd_button.add_css_class("is-active");
        } else {
            self.notif_dnd_button.remove_css_class("is-active");
        }

        self.theme_scheme.set(state.theme_scheme);
        self.theme_tile.set_caption(match state.theme_scheme {
            ThemeScheme::Auto => "主题·自动",
            ThemeScheme::Light => "主题·亮色",
            ThemeScheme::Dark => "主题·暗色",
        });

        self.mute_tile
            .set_caption(if state.audio.muted { "已静音" } else { "静音" });
        self.mute_tile.set_icon(if state.audio.muted {
            "audio-volume-muted-symbolic"
        } else {
            "audio-volume-high-symbolic"
        });
        self.mute_tile.set_active(state.audio.muted);

        // Footer
        self.footer_battery_label
            .set_text(&format!("{}% · {profile_label}", state.battery.pct));
        let count = state.notifications.len();
        self.footer_notif_label.set_text(&count.to_string());
        self.notif_count_badge.set_text(&count.to_string());
        self.notif_count_badge.set_visible(count > 0);
        self.notif_clear_button.set_sensitive(count > 0);

        // 通知列表增量重建
        let ids = state.notifications.iter().map(|n| n.id).collect::<Vec<_>>();
        if *self.last_notification_ids.borrow() != ids {
            *self.last_notification_ids.borrow_mut() = ids;
            *self.cached_notifications.borrow_mut() = state.notifications.clone();
            self.rebuild_notifications(&state.notifications);
        }
    }

    fn rebuild_notifications(self: &Rc<Self>, notifications: &[NotificationEntry]) {
        while let Some(child) = self.notif_list.first_child() {
            self.notif_list.remove(&child);
        }
        let empty = notifications.is_empty();
        self.notif_empty_box.set_visible(empty);
        self.notif_scrolled.set_visible(!empty);
        self.notif_clear_button.set_sensitive(!empty);
        if empty {
            return;
        }

        let card_width = if self.form_factor.get() == FormFactor::Tablet {
            NOTIFY_CARD_WIDTH_TABLET
        } else {
            NOTIFY_CARD_WIDTH_DESKTOP
        };

        // store.rs 中 notifications[0] 为最新，反转遍历以实现「从下到上」排布（最新在最底端）。
        for notification in notifications.iter().rev() {
            let track = gtk::Fixed::new();
            track.add_css_class("notif-swipe-track");
            track.set_overflow(gtk::Overflow::Hidden);
            track.set_size_request(card_width, -1);

            let card = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            card.add_css_class("notif-card");
            card.set_size_request(card_width, -1);

            let badge = gtk::Label::new(Some(
                &notification
                    .app_name
                    .chars()
                    .next()
                    .unwrap_or('•')
                    .to_string(),
            ));
            badge.add_css_class("notif-card-badge");
            badge.set_valign(gtk::Align::Start);
            badge.set_halign(gtk::Align::Center);

            let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
            texts.set_hexpand(true);

            let top_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let summary = gtk::Label::new(Some(&notification.summary));
            summary.add_css_class("notif-card-summary");
            summary.set_xalign(0.0);
            summary.set_hexpand(true);
            summary.set_ellipsize(gtk::pango::EllipsizeMode::End);

            let close_btn = gtk::Button::from_icon_name("window-close-symbolic");
            close_btn.add_css_class("f2-btn-subtle");
            close_btn.add_css_class("notif-card-close");
            close_btn.set_tooltip_text(Some("清除此通知"));
            {
                let id = notification.id;
                let commands = self.commands.clone();
                close_btn.connect_clicked(move |_| {
                    if let Err(error) = commands.try_send(AppCommand::CloseNotification { id }) {
                        warn!(%error, id, "通知 CloseNotification 发送失败");
                    }
                });
            }
            top_row.append(&summary);
            top_row.append(&close_btn);
            texts.append(&top_row);

            let body_text = notification.body.trim();
            if !body_text.is_empty() {
                let truncated: String = body_text.chars().take(180).collect();
                let body = gtk::Label::new(Some(&truncated));
                body.add_css_class("notif-card-body");
                body.set_xalign(0.0);
                body.set_wrap(true);
                texts.append(&body);
            }

            let meta_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let meta = gtk::Label::new(Some(&format!(
                "{} · {}",
                notification.app_name, notification.time
            )));
            meta.add_css_class("notif-card-meta");
            meta.set_xalign(0.0);
            meta.set_hexpand(true);
            meta_row.append(&meta);
            texts.append(&meta_row);

            card.append(&badge);
            card.append(&texts);
            track.put(&card, 0.0, 0.0);

            // 单条通知左右滑动清除 + 点击跳转/打开应用
            let drag = gtk::GestureDrag::new();
            let swiping_x = Rc::new(Cell::new(false));
            {
                let swiping_x = Rc::clone(&swiping_x);
                let track = track.clone();
                let card = card.clone();
                drag.connect_drag_update(move |_, dx, dy| {
                    if !swiping_x.get() && dx.abs() > 8.0 && dx.abs() >= dy.abs() {
                        swiping_x.set(true);
                    }
                    if swiping_x.get() {
                        track.move_(&card, dx, 0.0);
                        let opacity = (1.0 - (dx.abs() / 160.0) * 0.6).clamp(0.3, 1.0);
                        card.set_opacity(opacity);
                    }
                });
            }
            {
                let swiping_x = Rc::clone(&swiping_x);
                let weak = Rc::downgrade(self);
                let track = track.clone();
                let card = card.clone();
                let entry = notification.clone();
                drag.connect_drag_end(move |_, dx, dy| {
                    let was_swiping = swiping_x.replace(false);
                    if was_swiping && dx.abs() >= SWIPE_DISMISS_THRESHOLD {
                        if let Some(ui) = weak.upgrade() {
                            if let Err(error) = ui
                                .commands
                                .try_send(AppCommand::CloseNotification { id: entry.id })
                            {
                                warn!(%error, id = entry.id, "滑动清除通知发送失败");
                            }
                        }
                    } else if dx.abs() < 8.0 && dy.abs() < 8.0 {
                        track.move_(&card, 0.0, 0.0);
                        card.set_opacity(1.0);
                        if let Some(ui) = weak.upgrade() {
                            ui.activate_notification(&entry);
                        }
                    } else {
                        track.move_(&card, 0.0, 0.0);
                        card.set_opacity(1.0);
                    }
                });
            }
            card.add_controller(drag);

            self.notif_list.append(&track);
        }
    }

    fn activate_notification(&self, entry: &NotificationEntry) {
        if entry.has_default_action {
            if let Err(error) = self
                .commands
                .try_send(AppCommand::InvokeNotificationAction { id: entry.id })
            {
                warn!(%error, id = entry.id, "发送 InvokeNotificationAction 失败");
            }
        }

        let keys = notification_match_keys(entry);
        let windows = self.cached_windows.borrow();
        let matched_window = windows.iter().find(|window| {
            let app_id = normalize_key(&window.app_id);
            let title = normalize_key(&window.title);
            keys.iter().any(|key| {
                (!app_id.is_empty() && (app_id == *key || app_id.contains(key) || key.contains(&app_id)))
                    || (!title.is_empty() && title.contains(key))
            })
        });

        if let Some(window) = matched_window {
            let id = window.id;
            drop(windows);
            if let Err(error) = self.commands.try_send(AppCommand::FocusWindow { id }) {
                warn!(%error, id, "通知跳转窗口失败");
            }
            self.close();
            return;
        }
        drop(windows);

        let apps = self.cached_apps.borrow();
        let matched_app = apps.iter().find(|app| {
            let desktop_id = normalize_key(&app.desktop_id);
            let wm_class = app
                .startup_wm_class
                .as_deref()
                .map(normalize_key)
                .unwrap_or_default();
            let name = normalize_key(&app.name);
            keys.iter().any(|key| {
                (!desktop_id.is_empty() && (desktop_id == *key || desktop_id.contains(key)))
                    || (!wm_class.is_empty() && wm_class == *key)
                    || (!name.is_empty() && name == *key)
            })
        });

        if let Some(app) = matched_app {
            let desktop_id = app.desktop_id.clone();
            drop(apps);
            if let Err(error) = self.commands.try_send(AppCommand::LaunchApp { desktop_id }) {
                warn!(%error, "通知启动应用失败");
            }
        } else {
            drop(apps);
        }
        self.close();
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

fn normalize_key(raw: &str) -> String {
    raw.trim()
        .strip_suffix(".desktop")
        .unwrap_or(raw.trim())
        .to_lowercase()
}

fn notification_match_keys(entry: &NotificationEntry) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(de) = entry.desktop_entry.as_deref() {
        let k = normalize_key(de);
        if !k.is_empty() {
            keys.push(k);
        }
    }
    let name = normalize_key(&entry.app_name);
    if !name.is_empty() && !keys.contains(&name) {
        keys.push(name);
    }
    let icon = normalize_key(&entry.app_icon);
    if !icon.is_empty() && !keys.contains(&icon) {
        keys.push(icon);
    }
    keys
}

fn launch_settings_app() {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(error) => {
            warn!(%error, "获取当前可执行文件路径失败");
            return;
        }
    };
    if let Err(error) = std::process::Command::new(exe).arg("--settings").spawn() {
        warn!(%error, "启动系统设置失败");
    }
}

//! Phase 1：顶部状态栏 + 系统状态簇 + 托盘/通知入口。
//!
//! 所有 GTK 控件只在 GLib 主线程创建/更新；后台事件经 async_channel 进入
//! `glib::spawn_future_local` 的异步循环。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use async_channel::Receiver;
use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::{info, warn};

use crate::core::config::{Config, DockPosition, SurfaceMaterial, format_clock};
use crate::core::runtime_state::{self, SurfaceState};
use crate::core::state::{
    AppEntry, AppState, FormFactor, NotificationEntry, ScreenOrientation, ThemeScheme, TrayItem,
    TrayMenuEntry,
};
use crate::core::store::AppStore;
use crate::core::theme::{ThemeManager, build_accent_css, resolve_theme_class};
use crate::protocol::{AppCommand, AppEvent, TouchNavAction};
use crate::ui::calendar_popup::CalendarPopup;
use crate::ui::center_panel::{CenterPage, CenterPanelUi};
use crate::ui::desktop_menu::{DesktopMenuUi, build_context_menu_item};
use crate::ui::dock::DockUi;
use crate::ui::metrics::CONTEXT_MENU_LIST_SPACING;
use crate::ui::power_menu::PowerMenuUi;
use crate::ui::rotation_fade::RotationFade;
use crate::ui::shutdown_splash::ShutdownSplashUi;
use crate::ui::start_menu::StartMenuUi;
use crate::ui::virtual_keyboard::VirtualKeyboardUi;
use crate::ui::wallpaper::WallpaperUi;

pub fn present(
    app: &gtk::Application,
    config: &Config,
    style_path: PathBuf,
    events: Receiver<AppEvent>,
    commands: Sender<AppCommand>,
) {
    if let Some(window) = app.active_window() {
        window.present();
        return;
    }
    let Some(display) = gtk::gdk::Display::default() else {
        warn!("未能取得默认显示，无法创建 TopBar");
        return;
    };

    let mut state = AppState::new(config.mode.policy, config.theme.scheme);
    state.auto_brightness = config.brightness.auto_enabled;
    let initial_height = topbar_height(config, state.form_factor);

    let window = gtk::ApplicationWindow::new(app);
    window.set_title(Some("PaPaPad TopBar"));
    window.set_resizable(false);
    window.set_decorated(false);
    window.set_default_size(1563, initial_height);
    window.add_css_class("papapad-surface");
    window.add_css_class("topbar-window");
    window.add_css_class(resolve_theme_class(config.theme.scheme));
    window.add_css_class(if state.use_light_text {
        "text-on-dark"
    } else {
        "text-on-light"
    });
    window.add_css_class(state.form_factor.css_class());

    let layer_shell = gtk4_layer_shell::is_supported();
    if layer_shell {
        window.init_layer_shell();
        window.set_namespace(Some("papapad-topbar"));
        window.set_layer(Layer::Top);
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Left, true);
        window.set_anchor(Edge::Right, true);
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_exclusive_zone(initial_height);
        info!("Wayland layer-shell TopBar 已启用（namespace=papapad-topbar）");
    } else {
        warn!("当前显示服务器不支持 wlr-layer-shell，TopBar 回退为普通窗口");
    }

    let theme = ThemeManager::new(&display, style_path.clone());
    let accent_provider = gtk::CssProvider::new();
    accent_provider.load_from_string(&build_accent_css(&config.theme.accent));
    gtk::style_context_add_provider_for_display(
        &display,
        &accent_provider,
        gtk::STYLE_PROVIDER_PRIORITY_USER,
    );
    let theme_class = resolve_theme_class(config.theme.scheme);
    let material_class = config.theme.material.css_class();
    let initial_dark = theme_class == "theme-dark";
    let contrast_target: Rc<RefCell<Option<std::rc::Weak<TopBarUi>>>> =
        Rc::new(RefCell::new(None));
    let wallpaper = {
        let target = Rc::clone(&contrast_target);
        WallpaperUi::new(app, initial_dark, move |light_text| {
            if let Some(weak) = target.borrow().as_ref() {
                if let Some(ui) = weak.upgrade() {
                    let _ = ui
                        .store
                        .borrow_mut()
                        .apply_event(&AppEvent::WallpaperContrastChanged { light_text });
                    ui.apply_contrast(light_text);
                    ui.dock.apply_contrast(light_text);
                    ui.battery_area.queue_draw();
                }
            }
        })
    };
    let center_panel =
        CenterPanelUi::new(app, commands.clone(), config.dock.position, theme_class);
    let calendar_popup = CalendarPopup::new(app, theme_class, config.dock.position);
    let rotation_fade = RotationFade::new(app);
    let start_menu = StartMenuUi::new(
        app,
        commands.clone(),
        config.dock.pinned_apps.clone(),
        config.dock.start_menu_layout,
        theme_class,
    );
    start_menu.set_reserved(
        config.topbar.desktop_height as i32,
        config.topbar.tablet_height as i32,
        config.dock.position,
    );
    let power_menu = PowerMenuUi::new(app, commands.clone(), theme_class);
    let desktop_menu = DesktopMenuUi::new(
        app,
        commands.clone(),
        Rc::clone(&start_menu),
        Rc::clone(&power_menu),
        theme_class,
        config.theme.material,
    );
    let shutdown_splash = ShutdownSplashUi::new(app, theme_class);
    let vkbd = VirtualKeyboardUi::new(app, commands.clone(), &config.vkbd, theme_class);
    let dock = DockUi::new(
        app,
        commands.clone(),
        Rc::clone(&start_menu),
        Rc::clone(&calendar_popup),
        Rc::clone(&center_panel),
        config,
        theme_class,
    );

    // ── 左簇：无背景系统托盘 + 消息图标区 ─────────────────────────────
    let tray_box = gtk::Box::new(gtk::Orientation::Horizontal, 1);
    tray_box.add_css_class("tray-cluster");
    tray_box.set_valign(gtk::Align::Center);
    tray_box.set_visible(false);

    let notif_box = gtk::Box::new(gtk::Orientation::Horizontal, 1);
    notif_box.add_css_class("notif-cluster");
    notif_box.set_valign(gtk::Align::Center);
    notif_box.set_visible(false);

    let cluster_separator = gtk::Separator::new(gtk::Orientation::Vertical);
    cluster_separator.add_css_class("topbar-cluster-separator");
    cluster_separator.set_valign(gtk::Align::Center);
    cluster_separator.set_halign(gtk::Align::Center);
    cluster_separator.set_size_request(1, 12);
    cluster_separator.set_visible(false);

    let start_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    start_box.set_valign(gtk::Align::Center);
    start_box.append(&tray_box);
    start_box.append(&cluster_separator);
    start_box.append(&notif_box);

    // ── 右簇：图标化网络 / 蓝牙 / 电量 + 时钟 ───────────────────────
    let wifi_icon = gtk::Image::from_icon_name("network-wireless-signal-none-symbolic");
    wifi_icon.set_pixel_size(16);
    wifi_icon.add_css_class("status-icon");
    wifi_icon.add_css_class("wifi-icon");

    let bt_connected = Rc::new(Cell::new(false));
    let bluetooth_area = gtk::DrawingArea::new();
    bluetooth_area.add_css_class("status-icon");
    bluetooth_area.add_css_class("bt-icon");
    bluetooth_area.set_content_width(18);
    bluetooth_area.set_content_height(16);
    bluetooth_area.set_valign(gtk::Align::Center);
    bluetooth_area.set_visible(false);
    {
        let connected = Rc::clone(&bt_connected);
        bluetooth_area.set_draw_func(move |area, cr, _width, _height| {
            draw_bluetooth_icon(area, cr, connected.get());
        });
    }

    let show_battery_pct = Rc::new(Cell::new(config.topbar.show_battery_percentage));
    let battery_pct = Rc::new(Cell::new(0u8));
    let battery_charging = Rc::new(Cell::new(false));
    let battery_area = gtk::DrawingArea::new();
    battery_area.add_css_class("status-icon");
    battery_area.add_css_class("battery-icon");
    battery_area.set_content_width(32);
    battery_area.set_content_height(16);
    battery_area.set_valign(gtk::Align::Center);
    {
        let show_pct = Rc::clone(&show_battery_pct);
        let pct_cell = Rc::clone(&battery_pct);
        let charging_cell = Rc::clone(&battery_charging);
        battery_area.set_draw_func(move |area, cr, _width, _height| {
            draw_battery_icon(
                area,
                cr,
                pct_cell.get(),
                charging_cell.get(),
                show_pct.get(),
            );
        });
    }

    let right_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    right_box.add_css_class("status-cluster");
    right_box.set_valign(gtk::Align::Center);
    right_box.append(&wifi_icon);
    right_box.append(&bluetooth_area);
    right_box.append(&battery_area);

    let clock_format = Rc::new(RefCell::new(config.topbar.clock_format.clone()));
    let clock_label = gtk::Label::new(Some(&clock_text(&clock_format.borrow())));
    clock_label.add_css_class("clock-label");
    clock_label.set_valign(gtk::Align::Center);

    let clock_button = gtk::Button::new();
    clock_button.add_css_class("topbar-button");
    clock_button.add_css_class("clock-trigger");
    clock_button.set_child(Some(&clock_label));
    clock_button.set_valign(gtk::Align::Center);
    clock_button.set_tooltip_text(Some("点击打开日历"));
    {
        let popup = Rc::clone(&calendar_popup);
        let cp = Rc::clone(&center_panel);
        let sm = Rc::clone(&start_menu);
        let pm = Rc::clone(&power_menu);
        clock_button.connect_clicked(move |_| {
            cp.close();
            sm.close();
            pm.close();
            popup.toggle();
        });
    }

    let tablet_close_btn = gtk::Button::from_icon_name("window-close-symbolic");
    tablet_close_btn.add_css_class("topbar-button");
    tablet_close_btn.add_css_class("tablet-close-btn");
    tablet_close_btn.set_valign(gtk::Align::Center);
    tablet_close_btn.set_tooltip_text(Some("关闭当前窗口"));
    tablet_close_btn.set_visible(false);
    {
        let cmds = commands.clone();
        tablet_close_btn.connect_clicked(move |_| {
            if let Err(error) = cmds.try_send(AppCommand::CloseWindow { id: None }) {
                warn!(%error, "顶栏关闭当前窗口失败");
            }
        });
    }

    let status_button = gtk::Button::new();
    status_button.add_css_class("topbar-button");
    status_button.add_css_class("status-trigger");
    status_button.set_child(Some(&right_box));
    status_button.set_valign(gtk::Align::Center);
    status_button.set_tooltip_text(Some("控制中心"));
    {
        let popup = Rc::clone(&calendar_popup);
        let cp = Rc::clone(&center_panel);
        let sm = Rc::clone(&start_menu);
        let pm = Rc::clone(&power_menu);
        status_button.connect_clicked(move |_| {
            popup.hide();
            sm.close();
            pm.close();
            cp.toggle(CenterPage::Control);
        });
    }

    let end_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    end_box.set_valign(gtk::Align::Center);
    end_box.append(&status_button);
    end_box.append(&clock_button);
    end_box.append(&tablet_close_btn);

    // ── 顶栏骨架 ──────────────────────────────────────────────────────
    let center_box = gtk::CenterBox::new();
    center_box.add_css_class("topbar-frame");
    center_box.set_hexpand(true);
    center_box.set_size_request(-1, initial_height);
    center_box.set_start_widget(Some(&start_box));
    center_box.set_end_widget(Some(&end_box));
    window.set_child(Some(&center_box));

    let initial_orientation = state.orientation;
    let ui = Rc::new(TopBarUi {
        window: window.clone(),
        root: center_box,
        store: RefCell::new(AppStore::new(state)),
        theme: RefCell::new(theme),
        config: RefCell::new(config.clone()),
        layer_shell,
        clock_label,
        clock_format,
        tablet_close_btn,
        tray_box,
        notif_box,
        tray_anchors: RefCell::new(HashMap::new()),
        tray_hidden_ids: RefCell::new(config.topbar.tray_hidden_ids.clone()),
        tray_order: RefCell::new(config.topbar.tray_order.clone()),
        cluster_separator,
        wifi_icon,
        bluetooth_area,
        bt_connected,
        battery_area,
        battery_pct,
        battery_charging,
        show_battery_percentage: show_battery_pct,
        last_form: Cell::new(None),
        commands: commands.clone(),
        accent_provider,
        dock,
        start_menu,
        power_menu,
        desktop_menu,
        shutdown_splash,
        vkbd,
        center_panel,
        calendar_popup,
        rotation_fade,
        wallpaper,
        last_orientation: Cell::new(initial_orientation),
    });
    *contrast_target.borrow_mut() = Some(Rc::downgrade(&ui));
    ui.wallpaper.apply_config(config, initial_dark);

    ui.refresh_status();
    ui.refresh_tablet_close_btn();
    ui.refresh_solid_chrome();
    let initial_state = ui.store.borrow().state().clone();
    ui.start_menu.set_form(initial_state.form_factor);
    ui.power_menu.set_form(initial_state.form_factor);
    ui.vkbd.set_form(initial_state.form_factor);
    ui.vkbd.set_orientation(initial_orientation);
    ui.dock.apply_contrast(initial_state.use_light_text);
    ui.apply_material(config.theme.material);
    let _ = material_class;
    ui.publish_surface_state();
    ui.dock.refresh(&initial_state);
    ui.start_menu.update_apps(&initial_state.apps);
    ui.center_panel.refresh(&initial_state);

    // 通知中心与控制中心统一通过点击对应按钮弹出、点击空白处或 Esc 关闭。

    // 时钟：每秒更新一次（同步更新 TopBar 与桌面模式 Dock 时钟）。
    {
        let weak = Rc::downgrade(&ui);
        let _ = gtk::glib::timeout_add_seconds_local(1, move || {
            if let Some(ui) = weak.upgrade() {
                let fmt = ui.clock_format.borrow().clone();
                ui.clock_label.set_text(&clock_text(&fmt));
                ui.dock.refresh_clock(&fmt);
                gtk::glib::ControlFlow::Continue
            } else {
                gtk::glib::ControlFlow::Break
            }
        });
    }

    // 后台事件 → GTK 主线程。
    let ui_for_events = Rc::clone(&ui);
    let _event_loop = gtk::glib::spawn_future_local(async move {
        while let Ok(event) = events.recv().await {
            ui_for_events.handle_event(event);
        }
        info!("事件通道关闭，TopBar 事件循环结束");
    });

    // 无指针真机截图验证用：设置该环境变量时自动打开全屏开始菜单。
    if std::env::var_os("PAPAPAD_SHOW_START_MENU").is_some() {
        ui.start_menu.toggle();
    }
    if let Ok(page) = std::env::var("PAPAPAD_SHOW_CENTER") {
        let page = if page == "control" {
            CenterPage::Control
        } else {
            CenterPage::Notifications
        };
        ui.toggle_center(page);
    }
    if std::env::var_os("PAPAPAD_SHOW_POWER_MENU").is_some() {
        ui.power_menu.open();
    }
    if std::env::var_os("PAPAPAD_SHOW_SHUTDOWN_SPLASH").is_some() {
        let ui_demo = Rc::clone(&ui);
        let _ = gtk::glib::timeout_add_local_once(Duration::from_millis(1500), move || {
            ui_demo.shutdown_splash.show("poweroff");
        });
    }

    let ui_for_present = Rc::clone(&ui);
    drop(ui);

    if initial_state.form_factor == FormFactor::Tablet {
        window.present();
    } else {
        if layer_shell {
            window.set_exclusive_zone(0);
        }
        window.set_visible(false);
    }
    ui_for_present.center_panel.set_form(initial_state.form_factor);
    ui_for_present.calendar_popup.set_form(initial_state.form_factor);
    ui_for_present.dock.set_form(initial_state.form_factor);
    info!(
        layer_shell,
        height = initial_height,
        style = %style_path.display(),
        "PaPaPad Phase 1 TopBar 已显示"
    );
}

/// 顶栏与 Dock 是否需要实体底色：仅当前工作区存在最大化贴边窗口时为 true，
/// 否则保持透明（桌面与平板一致；桌面模式下顶栏本身隐藏）。
fn needs_solid_chrome(st: &AppState) -> bool {
    let focused_ws = st
        .niri
        .workspaces
        .iter()
        .find(|ws| ws.is_focused)
        .map(|ws| ws.id);
    focused_ws.is_some_and(|ws_id| {
        st.niri
            .windows
            .iter()
            .filter(|window| window.workspace_id == Some(ws_id))
            .any(|window| window.is_maximized)
    })
}

struct TopBarUi {
    window: gtk::ApplicationWindow,
    root: gtk::CenterBox,
    store: RefCell<AppStore>,
    theme: RefCell<ThemeManager>,
    config: RefCell<Config>,
    layer_shell: bool,
    clock_label: gtk::Label,
    clock_format: Rc<RefCell<String>>,
    tablet_close_btn: gtk::Button,
    tray_box: gtk::Box,
    notif_box: gtk::Box,
    tray_anchors: RefCell<HashMap<String, gtk::Button>>,
    tray_hidden_ids: RefCell<Vec<String>>,
    tray_order: RefCell<Vec<String>>,
    cluster_separator: gtk::Separator,
    wifi_icon: gtk::Image,
    bluetooth_area: gtk::DrawingArea,
    bt_connected: Rc<Cell<bool>>,
    battery_area: gtk::DrawingArea,
    battery_pct: Rc<Cell<u8>>,
    battery_charging: Rc<Cell<bool>>,
    show_battery_percentage: Rc<Cell<bool>>,
    last_form: Cell<Option<FormFactor>>,
    commands: Sender<AppCommand>,
    accent_provider: gtk::CssProvider,
    dock: Rc<DockUi>,
    start_menu: Rc<StartMenuUi>,
    power_menu: Rc<PowerMenuUi>,
    desktop_menu: Rc<DesktopMenuUi>,
    shutdown_splash: ShutdownSplashUi,
    vkbd: Rc<VirtualKeyboardUi>,
    center_panel: Rc<CenterPanelUi>,
    calendar_popup: Rc<CalendarPopup>,
    rotation_fade: Rc<RotationFade>,
    wallpaper: Rc<WallpaperUi>,
    last_orientation: Cell<ScreenOrientation>,
}

impl TopBarUi {
    fn handle_event(self: &Rc<Self>, event: AppEvent) {
        let _dirty = self.store.borrow_mut().apply_event(&event);

        match event {
            AppEvent::BackendReady { pid } => {
                info!(pid, "TopBar 收到 BackendReady");
                if let Err(error) = self.commands.try_send(AppCommand::RequestStatus) {
                    warn!(%error, "启动自检发送 RequestStatus 失败");
                }
            }
            AppEvent::Uptime { .. } | AppEvent::StatusReport { .. } => {
                let state = self.store.borrow().state().clone();
                self.center_panel.refresh(&state);
            }
            AppEvent::StyleFileChanged => {
                let Some(display) = gtk::gdk::Display::default() else {
                    warn!("没有默认显示，无法重载样式");
                    return;
                };
                let result = self.theme.borrow_mut().reload(&display);
                match result {
                    Ok(reloads) => {
                        info!(reloads, "TopBar 样式热重载完成");
                    }
                    Err(error) => {
                        warn!(%error, "TopBar 样式解析失败，保留上一版");
                    }
                }
            }
            AppEvent::FormFactorChanged { .. } => {
                let form = self.store.borrow().state().form_factor;
                self.last_form.set(Some(form));
                self.apply_form_factor(form);
                self.publish_surface_state();
            }
            AppEvent::BatteryUpdated(_)
            | AppEvent::WifiUpdated(_)
            | AppEvent::BluetoothUpdated(_) => {
                self.refresh_status();
            }
            AppEvent::AudioChanged { .. }
            | AppEvent::BrightnessChanged { .. }
            | AppEvent::AutoBrightnessChanged { .. } => {
                let state = self.store.borrow().state().clone();
                self.center_panel.refresh(&state);
            }
            AppEvent::MprisUpdated(_) => {}
            AppEvent::OrientationChanged {
                orientation,
                rotation_locked,
                sensor_claimed,
            } => {
                info!(
                    ?orientation,
                    rotation_locked, sensor_claimed, "方向状态更新"
                );
                let state = self.store.borrow().state().clone();
                self.center_panel.refresh(&state);
                self.vkbd.set_orientation(orientation);
                if self.last_orientation.replace(orientation) != orientation {
                    self.rotation_fade.play();
                }
            }
            AppEvent::WallpaperContrastChanged { light_text } => {
                self.apply_contrast(light_text);
                self.dock.apply_contrast(light_text);
                self.battery_area.queue_draw();
            }
            AppEvent::SubsystemDegraded { module, ref reason } => {
                warn!(module, %reason, "子系统降级");
            }
            AppEvent::SubsystemRecovered { module } => {
                info!(module, "子系统恢复");
            }
            AppEvent::NiriStateChanged(_) => {
                let state = self.store.borrow().state().clone();
                self.dock.refresh(&state);
                self.refresh_tablet_close_btn();
                self.refresh_solid_chrome();
            }
            AppEvent::AppsUpdated(_) => {
                let state = self.store.borrow().state().clone();
                self.start_menu.update_apps(&state.apps);
                self.dock.refresh(&state);
                self.refresh_notifications();
            }
            AppEvent::PinnedAppsChanged(pinned) => {
                let state = self.store.borrow().state().clone();
                self.dock.set_pinned(pinned.clone());
                self.start_menu.set_pinned(pinned);
                self.dock.refresh(&state);
            }
            AppEvent::StartMenuLayoutChanged(layout) => {
                self.start_menu.set_layout(layout);
            }
            AppEvent::TextInputFocusChanged { focused } => {
                info!(focused, "收到 fcitx 焦点状态");
            }
            AppEvent::FcitxStateChanged(state) => {
                self.vkbd.update_fcitx_state(&state);
            }
            AppEvent::VkbdVisibilityChanged { visible } => {
                self.vkbd.set_visible_state(visible);
            }
            AppEvent::NotificationPosted(_) => {
                let state = self.store.borrow().state().clone();
                self.center_panel.refresh(&state);
                self.refresh_notifications();
            }
            AppEvent::NotificationClosed { .. }
            | AppEvent::NotificationsCleared
            | AppEvent::DndChanged { .. } => {
                let state = self.store.borrow().state().clone();
                self.center_panel.refresh(&state);
                self.refresh_notifications();
            }
            AppEvent::TrayItemsChanged(_) => {
                self.refresh_tray();
            }
            AppEvent::TrayMenuLoaded {
                key,
                bus_name,
                menu_path,
                items,
            } => {
                if self.store.borrow().state().form_factor == FormFactor::Desktop {
                    self.dock
                        .show_dbusmenu_popover(&key, &bus_name, &menu_path, &items);
                } else {
                    self.show_dbusmenu_popover(&key, &bus_name, &menu_path, &items);
                }
            }
            AppEvent::FiveFingerPinch => {
                if self.config.borrow().gestures.enable_five_finger_overview {
                    if let Err(error) = self.commands.try_send(AppCommand::ToggleOverview) {
                        warn!(%error, "五指捏合发送 ToggleOverview 失败");
                    }
                }
            }
            AppEvent::DockEdgeSwipe => {
                if self.config.borrow().gestures.enable_edge_swipe_dock
                    && self.store.borrow().state().form_factor == FormFactor::Tablet
                {
                    self.dock.reveal_temporarily();
                }
            }
            AppEvent::TouchNavigation(action) => {
                let is_tablet = self.store.borrow().state().form_factor == FormFactor::Tablet;
                let bottom_dock_revealed = self.dock.is_revealed()
                    && self.config.borrow().dock.position == DockPosition::Bottom;
                if !is_tablet || bottom_dock_revealed {
                    return;
                }
                let command = match action {
                    TouchNavAction::FocusColumnLeft => AppCommand::FocusColumnLeft,
                    TouchNavAction::FocusColumnRight => AppCommand::FocusColumnRight,
                };
                if let Err(error) = self.commands.try_send(command) {
                    warn!(%error, ?action, "底边横滑导航命令发送失败");
                }
            }
            AppEvent::DisplayResumed => {
                // 显示器上电 / 系统恢复后 layer-shell 表面可能丢失，主动重新 present Dock。
                self.dock.ensure_visible("显示器上电/系统恢复");
            }
            AppEvent::TopEdgeDrag { .. } | AppEvent::TopEdgeDragEnd { .. } => {}
            AppEvent::PowerMenuRequested => {
                self.center_panel.close();
                self.calendar_popup.hide();
                self.start_menu.close();
                self.power_menu.open();
            }
            AppEvent::ToggleStartMenu => {
                self.center_panel.close();
                self.calendar_popup.hide();
                self.power_menu.close();
                self.start_menu.toggle();
            }
            AppEvent::ShutdownSplash { action } => {
                self.center_panel.close();
                self.calendar_popup.hide();
                self.start_menu.close();
                self.power_menu.close();
                self.vkbd.set_visible_state(false);
                self.shutdown_splash.show(action);
            }
            AppEvent::ThemeChanged { scheme } => {
                self.config.borrow_mut().theme.scheme = scheme;
                self.apply_theme(scheme);
                self.publish_surface_state();
            }
            AppEvent::SurfaceMaterialChanged(material) => {
                self.config.borrow_mut().theme.material = material;
                self.apply_material(material);
                self.publish_surface_state();
            }
            AppEvent::AccentColorChanged(accent) => {
                self.config.borrow_mut().theme.accent = accent.clone();
                self.accent_provider.load_from_string(&build_accent_css(&accent));
                self.dock.queue_draw();
                self.start_menu.queue_draw();
                info!(accent = %accent, "主题强调色已切换");
                self.publish_surface_state();
            }
            AppEvent::ShowBatteryPercentageChanged(show) => {
                self.show_battery_percentage.set(show);
                self.battery_area.queue_draw();
                let state = self.store.borrow().state().clone();
                self.dock.refresh_status(&state, show);
                info!(show, "顶栏电量百分比显示已更新");
            }
            AppEvent::TrayHiddenIdsChanged(ids) => {
                *self.tray_hidden_ids.borrow_mut() = ids;
                self.refresh_tray();
                info!("顶栏托盘隐藏列表已更新");
            }
            AppEvent::TrayOrderChanged(order) => {
                *self.tray_order.borrow_mut() = order;
                self.refresh_tray();
                info!("系统托盘顺序已更新");
            }
            AppEvent::ClockFormatChanged(fmt) => {
                *self.clock_format.borrow_mut() = fmt.clone();
                self.clock_label.set_text(&clock_text(&fmt));
                self.dock.refresh_clock(&fmt);
                info!(format = %fmt, "顶栏时间格式已更新");
            }
            AppEvent::ConfigUpdated(new_cfg) => {
                let cfg = *new_cfg;
                *self.config.borrow_mut() = cfg.clone();
                self.apply_theme(cfg.theme.scheme);
                self.apply_material(cfg.theme.material);
                self.accent_provider
                    .load_from_string(&build_accent_css(&cfg.theme.accent));
                self.start_menu.set_layout(cfg.dock.start_menu_layout);
                self.start_menu.set_reserved(
                    cfg.topbar.desktop_height as i32,
                    cfg.topbar.tablet_height as i32,
                    cfg.dock.position,
                );
                self.show_battery_percentage
                    .set(cfg.topbar.show_battery_percentage);
                *self.tray_hidden_ids.borrow_mut() = cfg.topbar.tray_hidden_ids.clone();
                *self.tray_order.borrow_mut() = cfg.topbar.tray_order.clone();
                let fmt = if cfg.topbar.clock_format.trim().is_empty() {
                    crate::core::config::DEFAULT_CLOCK_FORMAT.to_string()
                } else {
                    cfg.topbar.clock_format.clone()
                };
                *self.clock_format.borrow_mut() = fmt.clone();
                self.clock_label.set_text(&clock_text(&fmt));
                self.dock.apply_config(&cfg);
                self.dock.refresh_clock(&fmt);
                self.center_panel.set_dock_position(cfg.dock.position);
                self.calendar_popup.set_dock_position(cfg.dock.position);
                let form = self.store.borrow().state().form_factor;
                let height = topbar_height(&cfg, form);
                self.root.set_size_request(-1, height);
                if self.layer_shell && form == FormFactor::Tablet {
                    self.window.set_exclusive_zone(height);
                }
                self.calendar_popup.set_form(form);
                self.vkbd.apply_config(&cfg.vkbd);
                let dark = resolve_theme_class(cfg.theme.scheme) == "theme-dark";
                self.wallpaper.apply_config(&cfg, dark);
                let state = self.store.borrow().state().clone();
                self.dock.refresh(&state);
                self.refresh_status();
                self.refresh_tray();
                self.publish_surface_state();
                info!("全量配置已实时热生效");
            }
            AppEvent::CommandFailed { command, message } => {
                warn!(command, %message, "后台命令失败");
            }
        }
    }

    fn apply_form_factor(self: &Rc<Self>, form: FormFactor) {
        self.window.remove_css_class("mode-desktop");
        self.window.remove_css_class("mode-tablet");
        self.window.add_css_class(form.css_class());
        let height = topbar_height(&self.config.borrow(), form);
        self.root.set_size_request(-1, height);
        match form {
            FormFactor::Desktop => {
                if self.layer_shell {
                    self.window.set_exclusive_zone(0);
                }
                self.window.set_visible(false);
            }
            FormFactor::Tablet => {
                if self.layer_shell {
                    self.window.set_exclusive_zone(height);
                }
                self.window.set_visible(true);
                self.window.present();
            }
        }
        self.center_panel.set_form(form);
        self.calendar_popup.set_form(form);
        self.refresh_status();
        self.refresh_tray();
        self.refresh_notifications();
        let state = self.store.borrow().state().clone();
        self.dock.set_form(form);
        self.desktop_menu.set_form(form);
        self.start_menu.set_form(form);
        self.power_menu.set_form(form);
        self.vkbd.set_form(form);
        self.dock.refresh(&state);
        self.center_panel.refresh(&state);
        self.refresh_tablet_close_btn();
        self.refresh_solid_chrome();
    }

    fn refresh_tablet_close_btn(&self) {
        let state = self.store.borrow();
        let st = state.state();
        let show = st.form_factor == FormFactor::Tablet
            && st.niri.windows.iter().any(|w| w.is_focused);
        self.tablet_close_btn.set_visible(show);
    }

    fn refresh_solid_chrome(&self) {
        let state = self.store.borrow();
        let solid = needs_solid_chrome(state.state());
        if solid {
            self.window.add_css_class("has-solid-bg");
        } else {
            self.window.remove_css_class("has-solid-bg");
        }
        self.battery_area.queue_draw();
        self.dock.set_solid_bg(solid);
    }

    fn toggle_center(&self, page: CenterPage) {
        let state = self.store.borrow().state().clone();
        self.center_panel.refresh(&state);
        self.center_panel.toggle(page);
    }

    fn apply_contrast(&self, light_text: bool) {
        self.window.remove_css_class("text-on-dark");
        self.window.remove_css_class("text-on-light");
        self.window.add_css_class(if light_text {
            "text-on-dark"
        } else {
            "text-on-light"
        });
    }

    fn apply_theme(&self, scheme: ThemeScheme) {
        let class = resolve_theme_class(scheme);
        self.window.remove_css_class("theme-light");
        self.window.remove_css_class("theme-dark");
        self.window.add_css_class(class);
        self.center_panel.set_theme_class(class);
        self.calendar_popup.set_theme_class(class);
        self.start_menu.set_theme_class(class);
        self.power_menu.set_theme_class(class);
        self.desktop_menu.set_theme_class(class);
        self.shutdown_splash.set_theme_class(class);
        self.vkbd.set_theme_class(class);
        self.dock.set_theme_class(class);
        let cfg = self.config.borrow().clone();
        self.wallpaper.apply_config(&cfg, class == "theme-dark");
        info!(?scheme, class, "主题方案已切换");
    }

    fn apply_material(&self, material: SurfaceMaterial) {
        let class = material.css_class();
        self.window.remove_css_class("material-glass");
        self.window.remove_css_class("material-mica");
        self.window.add_css_class(class);
        self.center_panel.set_material_class(class);
        self.start_menu.set_material_class(class);
        self.power_menu.set_material_class(class);
        self.desktop_menu.set_material_class(material);
        self.dock.set_material_class(class);
        info!(?material, class, "表面材质已切换");
    }

    /// 把当前双态 / 主题 / 强调色发布给同一用户的独立 PaPaPad 辅助进程，
    /// 并异步镜像到系统级 greeter 共享目录（目录不存在或不可写时静默跳过）。
    fn publish_surface_state(&self) {
        let form = self.store.borrow().state().form_factor;
        let cfg = self.config.borrow().clone();
        let surface_state = SurfaceState::from_shell(
            form,
            cfg.theme.scheme,
            cfg.theme.material,
            &cfg.theme.accent,
        );
        runtime_state::publish(&surface_state);
        runtime_state::sync_greeter_mirror_async(cfg, surface_state);
    }

    fn refresh_status(&self) {
        let state = self.store.borrow().state().clone();

        self.wifi_icon.remove_css_class("status-icon-dim");
        if state.wifi.wired_connected {
            self.wifi_icon.set_visible(true);
            self.wifi_icon.set_icon_name(Some("network-wired-symbolic"));
            self.wifi_icon.set_tooltip_text(Some("有线网络已连接"));
        } else if let Some(ssid) = &state.wifi.connected_ssid {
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

        self.battery_pct.set(state.battery.pct);
        self.battery_charging.set(state.battery.charging);
        self.battery_area.queue_draw();
        self.battery_area.set_tooltip_text(Some(&format!(
            "{}% · {} · {}",
            state.battery.pct, state.battery.status, state.battery.power_profile
        )));
        self.dock
            .refresh_status(&state, self.show_battery_percentage.get());
    }

    fn refresh_notifications(self: &Rc<Self>) {
        while let Some(child) = self.notif_box.first_child() {
            self.notif_box.remove(&child);
        }

        let (form, groups, total_count) = {
            let store = self.store.borrow();
            let state = store.state();
            if state.notifications.is_empty() {
                self.dock.refresh_notifications(0);
                self.notif_box.set_visible(false);
                self.update_cluster_separator();
                return;
            }
            (
                state.form_factor,
                group_notifications(&state.notifications, &state.apps),
                state.notifications.len(),
            )
        };
        self.dock.refresh_notifications(total_count);

        self.notif_box.set_visible(true);
        let max_inline = match form {
            FormFactor::Desktop => 3,
            FormFactor::Tablet => 1,
        };
        let (inline, overflow) = if groups.len() > max_inline {
            groups.split_at(max_inline)
        } else {
            (groups.as_slice(), &[][..])
        };

        for group in inline {
            let btn = gtk::Button::new();
            btn.add_css_class("topbar-button");
            btn.add_css_class("notif-icon-button");
            btn.set_valign(gtk::Align::Center);
            btn.set_tooltip_text(Some(&format!(
                "{}（{} 条）：{}",
                group.name, group.count, group.summary
            )));
            let icon_widget: gtk::Widget = if let Some(icon_str) = group.icon.as_deref() {
                let path = std::path::Path::new(icon_str);
                if path.is_file() {
                    build_scaled_file_icon(path, 16).upcast()
                } else {
                    let img = gtk::Image::from_icon_name(icon_str);
                    img.set_pixel_size(16);
                    img.set_halign(gtk::Align::Center);
                    img.set_valign(gtk::Align::Center);
                    img.upcast()
                }
            } else {
                build_mini_start_icon().upcast()
            };
            if group.count > 1 {
                let overlay = gtk::Overlay::new();
                overlay.set_size_request(20, 18);
                overlay.set_halign(gtk::Align::Center);
                overlay.set_valign(gtk::Align::Center);
                icon_widget.set_halign(gtk::Align::Start);
                icon_widget.set_valign(gtk::Align::Center);
                icon_widget.set_margin_start(1);
                icon_widget.set_margin_end(3);
                icon_widget.set_margin_top(1);
                overlay.set_child(Some(&icon_widget));
                let text = if group.count > 99 {
                    "99+".to_string()
                } else {
                    group.count.to_string()
                };
                let count_label = gtk::Label::new(Some(&text));
                count_label.add_css_class("notif-count-badge");
                count_label.set_xalign(0.5);
                count_label.set_yalign(0.5);
                if group.count < 10 {
                    count_label.set_size_request(9, 9);
                } else {
                    count_label.add_css_class("notif-count-badge-wide");
                }
                count_label.set_halign(gtk::Align::End);
                count_label.set_valign(gtk::Align::Start);
                overlay.add_overlay(&count_label);
                btn.set_child(Some(&overlay));
            } else {
                btn.set_child(Some(&icon_widget));
            }
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.toggle_center(CenterPage::Notifications);
                }
            });
            self.notif_box.append(&btn);
        }

        if !overflow.is_empty() {
            let extra_count: usize = overflow.iter().map(|g| g.count).sum();
            let badge = gtk::Button::with_label(&format!("+{extra_count}"));
            badge.add_css_class("topbar-button");
            badge.add_css_class("notif-overflow-badge");
            badge.set_valign(gtk::Align::Center);
            badge.set_tooltip_text(Some(&format!("还有 {extra_count} 条通知，点击查看")));
            let weak = Rc::downgrade(self);
            badge.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.toggle_center(CenterPage::Notifications);
                }
            });
            self.notif_box.append(&badge);
        }
        self.update_cluster_separator();
    }

    fn refresh_tray(&self) {
        while let Some(child) = self.tray_box.first_child() {
            self.tray_box.remove(&child);
        }
        self.tray_anchors.borrow_mut().clear();

        let (form, visible_items) = {
            let store = self.store.borrow();
            let state = store.state();
            let hidden_ids = self.tray_hidden_ids.borrow();
            let tray_order = self.tray_order.borrow();
            self.dock.refresh_tray(
                &state.tray_items,
                hidden_ids.as_slice(),
                tray_order.as_slice(),
            );
            let mut items: Vec<TrayItem> = state
                .tray_items
                .iter()
                .filter(|item| {
                    item.status != "Passive"
                        && !tray_item_is_hidden(&item.id, hidden_ids.as_slice())
                })
                .cloned()
                .collect();
            sort_tray_items(&mut items, tray_order.as_slice());
            (state.form_factor, items)
        };

        if visible_items.is_empty() {
            self.tray_box.set_visible(false);
            self.update_cluster_separator();
            return;
        }
        self.tray_box.set_visible(true);
        let all_visible_ids: Vec<String> =
            visible_items.iter().map(|item| item.id.clone()).collect();

        match form {
            FormFactor::Desktop => {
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
                    let overflow_btn = gtk::Button::from_icon_name("pan-down-symbolic");
                    overflow_btn.add_css_class("topbar-button");
                    overflow_btn.add_css_class("tray-overflow-button");
                    overflow_btn.set_valign(gtk::Align::Center);
                    overflow_btn
                        .set_tooltip_text(Some(&format!("更多托盘项（{}）", overflow.len())));
                    for item in overflow {
                        self.tray_anchors
                            .borrow_mut()
                            .insert(item.key.clone(), overflow_btn.clone());
                    }
                    let items = overflow.to_vec();
                    let ids = all_visible_ids.clone();
                    let commands = self.commands.clone();
                    let anchor = overflow_btn.clone();
                    overflow_btn.connect_clicked(move |_| {
                        show_tray_popover(&anchor, &items, &ids, commands.clone());
                    });
                    self.tray_box.append(&overflow_btn);
                }
            }
            FormFactor::Tablet => {
                let pill = gtk::Button::from_icon_name("pan-down-symbolic");
                pill.add_css_class("topbar-button");
                pill.add_css_class("tray-overflow-pill");
                pill.set_valign(gtk::Align::Center);
                pill.set_tooltip_text(Some(&format!("系统托盘（{}）", visible_items.len())));
                for item in &visible_items {
                    self.tray_anchors
                        .borrow_mut()
                        .insert(item.key.clone(), pill.clone());
                }
                let ids = all_visible_ids.clone();
                let commands = self.commands.clone();
                let anchor = pill.clone();
                pill.connect_clicked(move |_| {
                    show_tray_popover(&anchor, &visible_items, &ids, commands.clone());
                });
                self.tray_box.append(&pill);
            }
        }
        self.update_cluster_separator();
    }

    fn update_cluster_separator(&self) {
        self.cluster_separator
            .set_visible(self.tray_box.is_visible() && self.notif_box.is_visible());
    }

    fn show_dbusmenu_popover(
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
}

pub(crate) fn sort_tray_items(items: &mut [TrayItem], order: &[String]) {
    if order.is_empty() {
        return;
    }
    items.sort_by_key(|item| {
        let id = item.id.trim();
        order
            .iter()
            .position(|entry| entry.trim().eq_ignore_ascii_case(id))
            .unwrap_or(usize::MAX)
    });
}

pub(crate) fn reorder_tray_ids(
    current_ids: &[String],
    src_id: &str,
    dst_id: &str,
) -> Option<Vec<String>> {
    if src_id.eq_ignore_ascii_case(dst_id) {
        return None;
    }
    let src_idx = current_ids
        .iter()
        .position(|id| id.eq_ignore_ascii_case(src_id))?;
    let dst_idx = current_ids
        .iter()
        .position(|id| id.eq_ignore_ascii_case(dst_id))?;
    let mut next = current_ids.to_vec();
    let moved = next.remove(src_idx);
    next.insert(dst_idx, moved);
    Some(next)
}

pub(crate) fn build_tray_button(
    item: &TrayItem,
    all_visible_ids: &[String],
    commands: Sender<AppCommand>,
) -> gtk::Button {
    let button = gtk::Button::new();
    button.add_css_class("topbar-button");
    button.add_css_class("tray-button");
    button.set_valign(gtk::Align::Center);
    button.set_tooltip_text(Some(&item.title));
    button.set_child(Some(&build_tray_icon(item, 16)));

    let bus_left = item.bus_name.clone();
    let path_left = item.object_path.clone();
    let cmds_left = commands.clone();
    button.connect_clicked(move |_| {
        let _ = cmds_left.try_send(AppCommand::TrayActivate {
            bus_name: bus_left.clone(),
            object_path: path_left.clone(),
            x: 0,
            y: 0,
        });
    });

    let right_click = gtk::GestureClick::new();
    right_click.set_button(3);
    let key_right = item.key.clone();
    let bus_right = item.bus_name.clone();
    let path_right = item.object_path.clone();
    let menu_right = item.menu_path.clone();
    let cmds_right = commands.clone();
    right_click.connect_pressed(move |_, _, x, y| {
        if let Some(ref menu_path) = menu_right {
            let _ = cmds_right.try_send(AppCommand::RequestTrayMenu {
                key: key_right.clone(),
                bus_name: bus_right.clone(),
                menu_path: menu_path.clone(),
            });
        } else {
            let _ = cmds_right.try_send(AppCommand::TrayContextMenu {
                bus_name: bus_right.clone(),
                object_path: path_right.clone(),
                x: x as i32,
                y: y as i32,
            });
        }
    });
    button.add_controller(right_click);

    // 平板触屏长按托盘图标也能打开 DBusMenu / 上下文菜单。
    let long_press = gtk::GestureLongPress::new();
    let key_lp = item.key.clone();
    let bus_lp = item.bus_name.clone();
    let path_lp = item.object_path.clone();
    let menu_lp = item.menu_path.clone();
    let cmds_lp = commands.clone();
    long_press.connect_pressed(move |gesture, x, y| {
        gesture.set_state(gtk::EventSequenceState::Claimed);
        if let Some(ref menu_path) = menu_lp {
            let _ = cmds_lp.try_send(AppCommand::RequestTrayMenu {
                key: key_lp.clone(),
                bus_name: bus_lp.clone(),
                menu_path: menu_path.clone(),
            });
        } else {
            let _ = cmds_lp.try_send(AppCommand::TrayContextMenu {
                bus_name: bus_lp.clone(),
                object_path: path_lp.clone(),
                x: x as i32,
                y: y as i32,
            });
        }
    });
    button.add_controller(long_press);

    // 拖拽调整托盘图标顺序
    let drag_source = gtk::DragSource::new();
    drag_source.set_actions(gtk::gdk::DragAction::MOVE);
    let drag_id = item.id.clone();
    drag_source.connect_prepare(move |_, _, _| {
        Some(gtk::gdk::ContentProvider::for_value(&drag_id.to_value()))
    });
    button.add_controller(drag_source);

    let drop_target = gtk::DropTarget::new(String::static_type(), gtk::gdk::DragAction::MOVE);
    let target_id = item.id.clone();
    let current_ids = all_visible_ids.to_vec();
    let cmds_drop = commands;
    drop_target.connect_drop(move |_, value, _, _| {
        if let Ok(src_id) = value.get::<String>() {
            if let Some(next_order) = reorder_tray_ids(&current_ids, &src_id, &target_id) {
                let _ = cmds_drop.try_send(AppCommand::SetTrayOrder(next_order));
                return true;
            }
        }
        false
    });
    button.add_controller(drop_target);

    button
}

pub(crate) fn tray_item_is_hidden(id: &str, hidden_ids: &[String]) -> bool {
    let id = id.trim();
    !id.is_empty()
        && hidden_ids
            .iter()
            .any(|hidden| hidden.trim().eq_ignore_ascii_case(id))
}

pub(crate) fn populate_dbusmenu_box(
    container: &gtk::Box,
    items: &[TrayMenuEntry],
    bus_name: &str,
    menu_path: &str,
    popover: &gtk::Popover,
    commands: &Sender<AppCommand>,
) {
    for entry in items {
        if entry.is_separator {
            let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
            sep.add_css_class("context-menu-separator");
            container.append(&sep);
            continue;
        }
        let prefix = match (entry.toggle_type.as_str(), entry.toggle_state) {
            ("checkmark", 1) => "✓ ",
            ("radio", 1) => "● ",
            ("radio", _) => "○ ",
            _ => "",
        };
        if !entry.children.is_empty() {
            let text = format!("{prefix}{} ▸", entry.label);
            let btn = build_context_menu_item(None, &text);
            btn.set_sensitive(entry.enabled);
            let revealer = gtk::Revealer::new();
            revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
            revealer.set_reveal_child(false);
            let sub = gtk::Box::new(gtk::Orientation::Vertical, CONTEXT_MENU_LIST_SPACING);
            sub.add_css_class("context-menu-submenu");
            populate_dbusmenu_box(&sub, &entry.children, bus_name, menu_path, popover, commands);
            revealer.set_child(Some(&sub));
            let rev_toggle = revealer.clone();
            btn.connect_clicked(move |_| {
                rev_toggle.set_reveal_child(!rev_toggle.reveals_child());
            });
            container.append(&btn);
            container.append(&revealer);
        } else {
            let text = format!("{prefix}{}", entry.label);
            let btn = build_context_menu_item(None, &text);
            btn.set_sensitive(entry.enabled);
            let cmds = commands.clone();
            let bus = bus_name.to_string();
            let menu = menu_path.to_string();
            let item_id = entry.id;
            let pop = popover.clone();
            btn.connect_clicked(move |_| {
                let _ = cmds.try_send(AppCommand::TrayMenuClick {
                    bus_name: bus.clone(),
                    menu_path: menu.clone(),
                    item_id,
                });
                pop.popdown();
            });
            container.append(&btn);
        }
    }
}

pub(crate) fn show_tray_popover(
    anchor: &gtk::Button,
    items: &[TrayItem],
    all_visible_ids: &[String],
    commands: Sender<AppCommand>,
) {
    let popover = gtk::Popover::new();
    popover.add_css_class("tray-overflow-popover");
    popover.set_has_arrow(false);
    popover.set_autohide(true);
    popover.set_parent(anchor);

    let grid = gtk::Grid::new();
    grid.add_css_class("tray-overflow-grid");
    grid.set_column_spacing(4);
    grid.set_row_spacing(4);
    grid.set_column_homogeneous(true);

    const COLS: usize = 3;
    for (idx, item) in items.iter().enumerate() {
        let btn = build_tray_button(item, all_visible_ids, commands.clone());
        btn.add_css_class("tray-overflow-item");
        let pop = popover.clone();
        btn.connect_clicked(move |_| {
            pop.popdown();
        });
        let col = (idx % COLS) as i32;
        let row = (idx / COLS) as i32;
        grid.attach(&btn, col, row, 1, 1);
    }

    popover.set_child(Some(&grid));
    popover.connect_closed(|popover| {
        popover.unparent();
    });
    popover.popup();
}

fn build_scaled_file_icon(path: &std::path::Path, size: i32) -> gtk::Image {
    let image = match gtk::gdk::Texture::from_filename(path) {
        Ok(texture) => gtk::Image::from_paintable(Some(&texture)),
        Err(_) => gtk::Image::from_file(path),
    };
    image.set_pixel_size(size);
    image.set_size_request(size, size);
    image.set_halign(gtk::Align::Center);
    image.set_valign(gtk::Align::Center);
    image
}

fn build_tray_icon(item: &TrayItem, size: i32) -> gtk::Widget {
    if let Some((width, height, ref rgba)) = item.icon_pixmap {
        if width > 0 && height > 0 {
            let stride = (width as usize).saturating_mul(4);
            let bytes = gtk::glib::Bytes::from(rgba);
            let texture = gtk::gdk::MemoryTexture::new(
                width,
                height,
                gtk::gdk::MemoryFormat::R8g8b8a8,
                &bytes,
                stride,
            );
            let image = gtk::Image::from_paintable(Some(&texture));
            image.set_pixel_size(size);
            return image.upcast();
        }
    }

    if !item.icon_name.is_empty() {
        let icon_path = std::path::Path::new(&item.icon_name);
        if icon_path.is_file() {
            return build_scaled_file_icon(icon_path, size).upcast();
        }
        if !item.icon_theme_path.is_empty() {
            if let Some(display) = gtk::gdk::Display::default() {
                let theme = gtk::IconTheme::for_display(&display);
                let paths = theme.search_path();
                let wanted = PathBuf::from(&item.icon_theme_path);
                if !paths.iter().any(|p| p == &wanted) {
                    theme.add_search_path(&wanted);
                }
            }
        }
        let image = gtk::Image::from_icon_name(&item.icon_name);
        image.set_pixel_size(size);
        return image.upcast();
    }

    let ch = item
        .title
        .chars()
        .next()
        .or_else(|| item.id.chars().next())
        .unwrap_or('•')
        .to_uppercase()
        .to_string();
    let label = gtk::Label::new(Some(&ch));
    label.add_css_class("tray-fallback-label");
    label.upcast()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NotificationGroup {
    name: String,
    count: usize,
    summary: String,
    icon: Option<String>,
}

fn group_notifications(
    notifications: &[NotificationEntry],
    apps: &[AppEntry],
) -> Vec<NotificationGroup> {
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, NotificationGroup> = HashMap::new();
    for entry in notifications {
        let matched_icon = resolve_notification_icon(&entry.app_name, &entry.app_icon, apps);
        let key = match matched_icon.as_deref() {
            None => "__system__".to_string(),
            Some(icon) => {
                let name_key = entry.app_name.trim().to_ascii_lowercase();
                if name_key.is_empty() {
                    icon.to_string()
                } else {
                    name_key
                }
            }
        };
        if let Some(group) = map.get_mut(&key) {
            group.count += 1;
            group.summary = entry.summary.clone();
        } else {
            let display_name = if entry.app_name.trim().is_empty() {
                "PaPaPad".to_string()
            } else {
                entry.app_name.trim().to_string()
            };
            order.push(key.clone());
            map.insert(
                key,
                NotificationGroup {
                    name: display_name,
                    count: 1,
                    summary: entry.summary.clone(),
                    icon: matched_icon,
                },
            );
        }
    }
    order
        .into_iter()
        .filter_map(|k| map.remove(&k))
        .collect()
}

fn resolve_notification_icon(app_name: &str, app_icon: &str, apps: &[AppEntry]) -> Option<String> {
    let lower_name = app_name.trim().to_ascii_lowercase();
    if lower_name.is_empty()
        || lower_name == "papapad"
        || lower_name == "system"
        || lower_name == "notify-send"
    {
        return None;
    }

    let trimmed_icon = app_icon.trim();
    if !trimmed_icon.is_empty() {
        let icon_path = std::path::Path::new(trimmed_icon);
        if icon_path.is_file() {
            return Some(trimmed_icon.to_string());
        }
        if let Some(display) = gtk::gdk::Display::default() {
            if gtk::IconTheme::for_display(&display).has_icon(trimmed_icon) {
                return Some(trimmed_icon.to_string());
            }
        }
    }

    for app in apps {
        let stem = app
            .desktop_id
            .strip_suffix(".desktop")
            .unwrap_or(&app.desktop_id);
        let wm = app.startup_wm_class.as_deref().unwrap_or("");
        if app.name.eq_ignore_ascii_case(app_name)
            || stem.eq_ignore_ascii_case(app_name)
            || (!wm.is_empty() && wm.eq_ignore_ascii_case(app_name))
        {
            if let Some(icon) = app.icon.as_deref().filter(|s| !s.is_empty()) {
                return Some(icon.to_string());
            }
        }
    }

    None
}

/// 14×14 迷你开始菜单「P」图标（D · 切角弹跳 P），用于系统消息与未知来源通知。
fn build_mini_start_icon() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(14);
    area.set_content_height(14);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.set_draw_func(|area, cr, width, height| {
        let color = area.color();
        let scale = (width.min(height) as f64) / 24.0;
        let _ = cr.save();
        cr.translate(
            (width as f64 - 24.0 * scale) / 2.0,
            (height as f64 - 24.0 * scale) / 2.0,
        );
        cr.scale(scale, scale);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        cr.set_source_rgba(
            color.red() as f64,
            color.green() as f64,
            color.blue() as f64,
            color.alpha() as f64,
        );
        cr.set_line_width(3.0);
        cr.move_to(8.4, 2.4);
        cr.line_to(5.2, 21.6);
        let _ = cr.stroke();

        cr.set_line_width(2.8);
        cr.move_to(5.2, 5.0);
        cr.line_to(19.2, 2.0);
        cr.curve_to(20.4, 6.8, 18.8, 12.2, 14.0, 13.4);
        cr.line_to(4.6, 13.2);
        let _ = cr.stroke();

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

/// 绘制蓝牙矢量符号；当有设备连接时在左右两侧各绘制一个实心圆点。
pub(crate) fn draw_bluetooth_icon(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    connected: bool,
) {
    let color = area.color();
    cr.set_source_rgba(
        f64::from(color.red()),
        f64::from(color.green()),
        f64::from(color.blue()),
        f64::from(color.alpha()),
    );
    cr.set_line_width(1.4);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.set_line_join(gtk::cairo::LineJoin::Round);

    // 居中蓝牙 B-rune (18×16 画布)
    let cx = 9.0;
    cr.move_to(cx, 2.5);
    cr.line_to(cx, 13.5);
    cr.line_to(cx + 3.6, 10.6);
    cr.line_to(cx - 3.2, 5.2);
    cr.stroke().ok();

    cr.move_to(cx, 2.5);
    cr.line_to(cx + 3.6, 5.4);
    cr.line_to(cx - 3.2, 10.8);
    cr.stroke().ok();

    if connected {
        cr.arc(2.6, 8.0, 1.35, 0.0, std::f64::consts::TAU);
        cr.fill().ok();
        cr.arc(15.4, 8.0, 1.35, 0.0, std::f64::consts::TAU);
        cr.fill().ok();
    }
}

/// 绘制横向圆角电池图标（支持内部百分比数字开关 + 充电态着色 + 低电告警色）。
pub(crate) fn draw_battery_icon(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    pct: u8,
    charging: bool,
    show_percentage: bool,
) {
    let fg = area.color();
    let r = fg.red() as f64;
    let g = fg.green() as f64;
    let b = fg.blue() as f64;
    let a = fg.alpha() as f64;

    let bx = 1.0;
    let by = 1.5;
    let bw = 26.5;
    let bh = 13.0;
    let radius = 3.2;

    let rounded_rect = |x: f64, y: f64, w: f64, h: f64, rad: f64| {
        let rad = rad.min(w / 2.0).min(h / 2.0);
        cr.new_sub_path();
        cr.arc(x + w - rad, y + rad, rad, -std::f64::consts::FRAC_PI_2, 0.0);
        cr.arc(x + w - rad, y + h - rad, rad, 0.0, std::f64::consts::FRAC_PI_2);
        cr.arc(x + rad, y + h - rad, rad, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
        cr.arc(x + rad, y + rad, rad, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
        cr.close_path();
    };

    rounded_rect(bx, by, bw, bh, radius);
    cr.set_line_width(1.2);
    cr.set_source_rgba(r, g, b, a * 0.85);
    let _ = cr.stroke();

    rounded_rect(bx + bw + 1.2, by + 4.0, 2.0, 5.0, 1.0);
    cr.set_source_rgba(r, g, b, a * 0.65);
    let _ = cr.fill();

    let clamped = pct.min(100) as f64;
    let pad = 2.0;
    let inner_max_w = bw - pad * 2.0;
    let inner_h = bh - pad * 2.0;
    let fill_w = (inner_max_w * (clamped / 100.0)).max(if pct > 0 { 2.0 } else { 0.0 });
    if fill_w > 0.0 {
        rounded_rect(bx + pad, by + pad, fill_w, inner_h, 1.6);
        let fill_alpha = if show_percentage { 0.34 } else { 0.92 };
        if charging {
            cr.set_source_rgba(0.063, 0.725, 0.506, if show_percentage { 0.55 } else { 0.95 });
        } else if pct <= 15 {
            cr.set_source_rgba(0.882, 0.114, 0.282, if show_percentage { 0.55 } else { 0.95 });
        } else {
            cr.set_source_rgba(r, g, b, a * fill_alpha);
        }
        let _ = cr.fill();
    }

    let center_y = by + bh / 2.0;
    let bolt_width = 4.2;
    let bolt_gap = 1.2;

    if show_percentage && pct > 0 {
        let text = format!("{pct}");
        cr.select_font_face(
            "Sans",
            gtk::cairo::FontSlant::Normal,
            gtk::cairo::FontWeight::Bold,
        );
        cr.set_font_size(8.4);
        if let Ok(ext) = cr.text_extents(&text) {
            // 充电时把闪电放在百分比左侧，两者作为一组水平居中。
            let leading = if charging { bolt_width + bolt_gap } else { 0.0 };
            let content_left = bx + (bw - ext.width() - leading) / 2.0;
            if charging {
                draw_charging_bolt(cr, content_left + bolt_width / 2.0, center_y);
            }
            let tx = content_left + leading - ext.x_bearing();
            let ty = by + (bh - ext.height()) / 2.0 - ext.y_bearing();
            cr.set_source_rgba(r, g, b, a);
            cr.move_to(tx, ty);
            let _ = cr.show_text(&text);
        } else if charging {
            draw_charging_bolt(cr, bx + bw / 2.0, center_y);
        }
    } else if charging {
        draw_charging_bolt(cr, bx + bw / 2.0, center_y);
    }
}

fn draw_charging_bolt(cr: &gtk::cairo::Context, cx: f64, cy: f64) {
    cr.new_path();
    cr.move_to(cx + 1.4, cy - 3.6);
    cr.line_to(cx - 2.1, cy + 0.4);
    cr.line_to(cx + 0.3, cy + 0.4);
    cr.line_to(cx - 1.4, cy + 3.6);
    cr.line_to(cx + 2.1, cy - 0.4);
    cr.line_to(cx - 0.3, cy - 0.4);
    cr.close_path();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
    let _ = cr.fill();
}

fn topbar_height(config: &Config, form: FormFactor) -> i32 {
    match form {
        FormFactor::Desktop => config.topbar.desktop_height as i32,
        FormFactor::Tablet => config.topbar.tablet_height as i32,
    }
}

fn clock_text(pattern: &str) -> String {
    format_clock(pattern, &chrono::Local::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::state::{ModePolicy, NiriState, NiriWindow, NiriWorkspace};

    fn state_with_window(form: FormFactor, is_maximized: bool) -> AppState {
        let mut st = AppState::new(ModePolicy::Auto, ThemeScheme::Auto);
        st.form_factor = form;
        st.niri = NiriState {
            workspaces: vec![NiriWorkspace {
                id: 1,
                idx: 1,
                name: None,
                is_focused: true,
            }],
            windows: vec![NiriWindow {
                id: 10,
                title: "test".to_string(),
                app_id: "test".to_string(),
                workspace_id: Some(1),
                is_focused: true,
                is_maximized,
                pos_in_layout: None,
            }],
        };
        st
    }

    #[test]
    fn topbar_and_dock_stay_transparent_for_unmaximized_window() {
        assert!(!needs_solid_chrome(&state_with_window(
            FormFactor::Tablet,
            false
        )));
        assert!(!needs_solid_chrome(&state_with_window(
            FormFactor::Desktop,
            false
        )));
    }

    #[test]
    fn solid_chrome_requires_maximized_window() {
        assert!(needs_solid_chrome(&state_with_window(
            FormFactor::Tablet,
            true
        )));
        assert!(needs_solid_chrome(&state_with_window(
            FormFactor::Desktop,
            true
        )));
    }

    #[test]
    fn tray_item_is_hidden_matches_trimmed_sni_ids_case_insensitively() {
        let hidden = vec!["nm-applet".to_string(), " blueman ".to_string()];
        assert!(tray_item_is_hidden("nm-applet", &hidden));
        assert!(tray_item_is_hidden("BLUEMAN", &hidden));
        assert!(!tray_item_is_hidden("Fcitx", &hidden));
        assert!(!tray_item_is_hidden("", &hidden));
        assert!(!tray_item_is_hidden("nm-applet", &[]));
        assert!(!tray_item_is_hidden("nm-applet", &["".to_string()]));
    }

    #[test]
    fn reorder_tray_ids_moves_item_to_target_position() {
        let ids = vec!["a".to_string(), "b".to_string(), "c".to_string(), "d".to_string()];
        assert_eq!(
            reorder_tray_ids(&ids, "a", "c"),
            Some(vec!["b".to_string(), "c".to_string(), "a".to_string(), "d".to_string()])
        );
        assert_eq!(
            reorder_tray_ids(&ids, "d", "b"),
            Some(vec!["a".to_string(), "d".to_string(), "b".to_string(), "c".to_string()])
        );
        assert_eq!(reorder_tray_ids(&ids, "b", "b"), None);
        assert_eq!(reorder_tray_ids(&ids, "x", "b"), None);
    }

    #[test]
    fn group_notifications_merges_system_and_same_app_entries() {
        let entry = |id: u32, app_name: &str, summary: &str| NotificationEntry {
            id,
            app_name: app_name.to_string(),
            app_icon: String::new(),
            summary: summary.to_string(),
            body: String::new(),
            time: String::new(),
            desktop_entry: None,
            has_default_action: false,
        };
        let list = vec![
            entry(1, "PaPaPad", "first"),
            entry(2, "notify-send", "second"),
            entry(3, "", "third"),
        ];
        let groups = group_notifications(&list, &[]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].count, 3);
        assert_eq!(groups[0].summary, "third");
        assert!(groups[0].icon.is_none());
    }
}

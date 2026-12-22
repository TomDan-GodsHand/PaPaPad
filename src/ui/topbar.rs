//! Phase 1：顶部状态栏 + 中央灵动岛 + 系统状态簇 + 旋转/OSD 通知。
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

use crate::core::config::{Config, SurfaceMaterial, format_clock};
use crate::core::state::{
    AppEntry, AppState, FormFactor, MprisTrackState, NotificationEntry, ScreenOrientation,
    ThemeScheme, TrayItem, TrayMenuEntry,
};
use crate::core::store::AppStore;
use crate::core::theme::{ThemeManager, build_accent_css, resolve_theme_class};
use crate::protocol::{AppCommand, AppEvent};
use crate::ui::calendar_popup::CalendarPopup;
use crate::ui::center_panel::{CenterPage, CenterPanelUi};
use crate::ui::desktop_menu::DesktopMenuUi;
use crate::ui::dock::DockUi;
use crate::ui::island_card::IslandCardUi;
use crate::ui::power_menu::PowerMenuUi;
use crate::ui::rotation_fade::RotationFade;
use crate::ui::shutdown_splash::ShutdownSplashUi;
use crate::ui::start_menu::StartMenuUi;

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

    let state = AppState::new(config.mode.policy, config.theme.scheme);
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
    let center_panel = CenterPanelUi::new(app, commands.clone(), theme_class);
    let calendar_popup = CalendarPopup::new(app, theme_class, config.dock.position);
    let rotation_fade = RotationFade::new(app);
    let start_menu = StartMenuUi::new(
        app,
        commands.clone(),
        config.dock.pinned_apps.clone(),
        config.dock.start_menu_layout,
        theme_class,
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
    let island_card = IslandCardUi::new(app, commands.clone(), theme_class);
    let shutdown_splash = ShutdownSplashUi::new(app, theme_class);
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

    // ── 中央：灵动岛 ──────────────────────────────────────────────────
    let island_stack = gtk::Stack::new();
    island_stack.add_css_class("island-stack");
    island_stack.set_hhomogeneous(false);
    island_stack.set_vhomogeneous(true);

    let idle_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    idle_box.add_css_class("island-idle-bar");
    idle_box.set_halign(gtk::Align::Center);
    idle_box.set_valign(gtk::Align::Center);
    island_stack.add_named(&idle_box, Some("idle"));

    let osd_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    osd_box.add_css_class("island-osd");
    let osd_label = gtk::Label::new(Some("音量 40%"));
    osd_label.add_css_class("osd-label");
    let osd_progress = gtk::LevelBar::new();
    osd_progress.add_css_class("osd-progress");
    osd_progress.set_min_value(0.0);
    osd_progress.set_max_value(100.0);
    osd_progress.set_value(40.0);
    osd_progress.set_valign(gtk::Align::Center);
    osd_box.append(&osd_label);
    osd_box.append(&osd_progress);
    island_stack.add_named(&osd_box, Some("osd"));

    let toast_label = gtk::Label::new(Some(""));
    toast_label.add_css_class("toast-label");
    let toast_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    toast_box.add_css_class("island-toast");
    toast_box.append(&toast_label);
    island_stack.add_named(&toast_box, Some("toast"));

    let mpris_label = gtk::Label::new(Some(""));
    mpris_label.add_css_class("mpris-label");
    mpris_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    mpris_label.set_max_width_chars(38);
    let mpris_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    mpris_box.add_css_class("island-mpris");
    mpris_box.append(&mpris_label);
    island_stack.add_named(&mpris_box, Some("mpris"));

    let alert_label = gtk::Label::new(Some("⚠ 电量极低"));
    alert_label.add_css_class("alert-label");
    let alert_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    alert_box.add_css_class("island-alert");
    alert_box.append(&alert_label);
    island_stack.add_named(&alert_box, Some("alert"));

    island_stack.set_visible_child_name("idle");

    let island_button = gtk::Button::new();
    island_button.add_css_class("topbar-button");
    island_button.add_css_class("dynamic-island");
    island_button.set_child(Some(&island_stack));
    island_button.set_valign(gtk::Align::Center);
    island_button.set_tooltip_text(Some("点击展开媒体卡片"));

    // ── 右簇：图标化 Wi-Fi / 蓝牙 / 电量 + 时钟 ───────────────────────
    let wifi_icon = gtk::Image::from_icon_name("network-wireless-signal-none-symbolic");
    wifi_icon.set_pixel_size(16);
    wifi_icon.add_css_class("status-icon");
    wifi_icon.add_css_class("wifi-icon");

    let bluetooth_icon = gtk::Image::from_icon_name("bluetooth-disabled-symbolic");
    bluetooth_icon.set_pixel_size(16);
    bluetooth_icon.add_css_class("status-icon");
    bluetooth_icon.add_css_class("bt-icon");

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
    right_box.append(&bluetooth_icon);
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
        let ic = Rc::clone(&island_card);
        let pm = Rc::clone(&power_menu);
        clock_button.connect_clicked(move |_| {
            cp.close();
            sm.close();
            ic.close();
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

    let end_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    end_box.set_valign(gtk::Align::Center);
    end_box.append(&right_box);
    end_box.append(&clock_button);
    end_box.append(&tablet_close_btn);

    // ── 顶栏骨架 ──────────────────────────────────────────────────────
    let center_box = gtk::CenterBox::new();
    center_box.add_css_class("topbar-frame");
    center_box.set_hexpand(true);
    center_box.set_size_request(-1, initial_height);
    center_box.set_start_widget(Some(&start_box));
    center_box.set_center_widget(Some(&island_button));
    center_box.set_end_widget(Some(&end_box));
    window.set_child(Some(&center_box));

    let initial_orientation = state.orientation;
    let ui = Rc::new(TopBarUi {
        window: window.clone(),
        root: center_box,
        store: RefCell::new(AppStore::new(state)),
        theme: RefCell::new(theme),
        config: config.clone(),
        layer_shell,
        clock_label,
        clock_format,
        tablet_close_btn,
        tray_box,
        notif_box,
        tray_anchors: RefCell::new(HashMap::new()),
        tray_hidden_ids: RefCell::new(config.topbar.tray_hidden_ids.clone()),
        cluster_separator,
        wifi_icon,
        bluetooth_icon,
        battery_area,
        battery_pct,
        battery_charging,
        show_battery_percentage: show_battery_pct,
        island_stack,
        island_button: island_button.clone(),
        osd_label,
        osd_progress,
        toast_label,
        mpris_label,
        alert_label,
        transient_page: RefCell::new(None),
        generation: Cell::new(0),
        alert_active: Cell::new(false),
        last_form: Cell::new(None),
        commands: commands.clone(),
        accent_provider,
        dock,
        start_menu,
        power_menu,
        desktop_menu,
        island_card,
        shutdown_splash,
        center_panel,
        calendar_popup,
        rotation_fade,
        last_orientation: Cell::new(initial_orientation),
    });

    ui.refresh_status();
    ui.refresh_island();
    ui.refresh_tablet_close_btn();
    ui.refresh_solid_chrome();
    let initial_state = ui.store.borrow().state().clone();
    ui.start_menu.set_form(initial_state.form_factor);
    ui.power_menu.set_form(initial_state.form_factor);
    ui.island_card.set_form(initial_state.form_factor);
    ui.island_card.set_track(initial_state.mpris.as_ref());
    ui.dock.apply_contrast(initial_state.use_light_text);
    ui.apply_material(config.theme.material);
    let _ = material_class;
    ui.dock.refresh(&initial_state);
    ui.start_menu.update_apps(&initial_state.apps);
    ui.center_panel.refresh(&initial_state);
    {
        let weak = Rc::downgrade(&ui);
        ui.island_button.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.island_card.toggle();
            }
        });
    }

    // 桌面模式鼠标/触控板入口：从顶栏按住向下拖（触屏仍由 evdev 手势引擎处理）。
    {
        let start_x = Rc::new(Cell::new(0.0));
        let allowed = Rc::new(Cell::new(false));
        let max_progress = Rc::new(Cell::new(0.0f64));
        let reversed = Rc::new(Cell::new(false));
        let drag = gtk::GestureDrag::new();
        drag.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let start_x = Rc::clone(&start_x);
            let allowed = Rc::clone(&allowed);
            let max_progress = Rc::clone(&max_progress);
            let reversed = Rc::clone(&reversed);
            drag.connect_drag_begin(move |gesture, x, _| {
                let ok = gesture
                    .device()
                    .map(|device| {
                        matches!(
                            device.source(),
                            gtk::gdk::InputSource::Mouse
                                | gtk::gdk::InputSource::Touchpad
                                | gtk::gdk::InputSource::Pen
                        )
                    })
                    .unwrap_or(false);
                allowed.set(ok);
                start_x.set(x);
                max_progress.set(0.0);
                reversed.set(false);
            });
        }
        {
            let start_x = Rc::clone(&start_x);
            let allowed = Rc::clone(&allowed);
            let max_progress = Rc::clone(&max_progress);
            let reversed = Rc::clone(&reversed);
            let weak = Rc::downgrade(&ui);
            drag.connect_drag_update(move |_, _offset_x, offset_y| {
                if !allowed.get() {
                    return;
                }
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                if offset_y <= 0.0 && !ui.center_panel.is_top_dragging() {
                    return;
                }
                let progress = (offset_y / monitor_height()).clamp(0.0, 1.0);
                if progress > max_progress.get() {
                    max_progress.set(progress);
                    reversed.set(false);
                } else if max_progress.get() - progress >= 0.02 {
                    reversed.set(true);
                }
                let left = start_x.get() < f64::from(ui.window.width()) / 2.0;
                ui.center_panel.begin_top_drag(progress, left);
            });
        }
        {
            let start_x = Rc::clone(&start_x);
            let allowed = Rc::clone(&allowed);
            let reversed = Rc::clone(&reversed);
            let weak = Rc::downgrade(&ui);
            drag.connect_drag_end(move |_, _offset_x, offset_y| {
                if !allowed.get() {
                    return;
                }
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                let progress = (offset_y / monitor_height()).clamp(0.0, 1.0);
                let left = start_x.get() < f64::from(ui.window.width()) / 2.0;
                let open = !reversed.get() && progress >= 0.01;
                ui.center_panel.end_top_drag(open, left);
            });
        }
        ui.root.add_controller(drag);
    }

    // 面板入口改为纯手势：evdev 手势引擎从屏幕顶边左半/右半向下滑 → TopEdgeSwipe；
    // 桌面模式也可从顶栏向下拖拽。状态栏与时间栏不响应点击。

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
        if let Ok(fraction) = std::env::var("PAPAPAD_CENTER_FRACTION") {
            if let Ok(fraction) = fraction.parse::<f64>() {
                ui.center_panel.debug_set_reveal(fraction);
            }
        }
    }
    if std::env::var_os("PAPAPAD_SHOW_POWER_MENU").is_some() {
        ui.power_menu.open();
    }
    if std::env::var_os("PAPAPAD_SHOW_ISLAND_CARD").is_some() {
        // 等启动阶段后端的 MprisUpdated(None) 事件过去后再注入演示曲目，便于截图。
        let ui_demo = Rc::clone(&ui);
        let _ = gtk::glib::timeout_add_local_once(Duration::from_millis(1500), move || {
            let demo = MprisTrackState {
                player_name: "PaPaPad".into(),
                title: "灵动岛媒体卡片".into(),
                artist: "PaPaPad 自研桌面".into(),
                playing: true,
            };
            ui_demo.island_card.set_track(Some(&demo));
            ui_demo.island_card.open();
        });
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
    ui_for_present.calendar_popup.set_form(initial_state.form_factor);
    ui_for_present.dock.set_form(initial_state.form_factor);
    info!(
        layer_shell,
        height = initial_height,
        style = %style_path.display(),
        "PaPaPad Phase 1 TopBar 已显示"
    );
}

struct TopBarUi {
    window: gtk::ApplicationWindow,
    root: gtk::CenterBox,
    store: RefCell<AppStore>,
    theme: RefCell<ThemeManager>,
    config: Config,
    layer_shell: bool,
    clock_label: gtk::Label,
    clock_format: Rc<RefCell<String>>,
    tablet_close_btn: gtk::Button,
    tray_box: gtk::Box,
    notif_box: gtk::Box,
    tray_anchors: RefCell<HashMap<String, gtk::Button>>,
    tray_hidden_ids: RefCell<Vec<String>>,
    cluster_separator: gtk::Separator,
    wifi_icon: gtk::Image,
    bluetooth_icon: gtk::Image,
    battery_area: gtk::DrawingArea,
    battery_pct: Rc<Cell<u8>>,
    battery_charging: Rc<Cell<bool>>,
    show_battery_percentage: Rc<Cell<bool>>,
    island_stack: gtk::Stack,
    island_button: gtk::Button,
    osd_label: gtk::Label,
    osd_progress: gtk::LevelBar,
    toast_label: gtk::Label,
    mpris_label: gtk::Label,
    alert_label: gtk::Label,
    transient_page: RefCell<Option<&'static str>>,
    generation: Cell<u64>,
    alert_active: Cell<bool>,
    last_form: Cell<Option<FormFactor>>,
    commands: Sender<AppCommand>,
    accent_provider: gtk::CssProvider,
    dock: Rc<DockUi>,
    start_menu: Rc<StartMenuUi>,
    power_menu: Rc<PowerMenuUi>,
    desktop_menu: Rc<DesktopMenuUi>,
    island_card: Rc<IslandCardUi>,
    shutdown_splash: ShutdownSplashUi,
    center_panel: Rc<CenterPanelUi>,
    calendar_popup: Rc<CalendarPopup>,
    rotation_fade: Rc<RotationFade>,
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
                        self.show_transient("toast", "main.css 已热重载".into(), None, 1200);
                    }
                    Err(error) => {
                        warn!(%error, "TopBar 样式解析失败，保留上一版");
                        self.show_transient(
                            "toast",
                            "main.css 解析失败，已保留上一版样式".into(),
                            None,
                            2200,
                        );
                    }
                }
            }
            AppEvent::FormFactorChanged { .. } => {
                let form = self.store.borrow().state().form_factor;
                let first = self.last_form.get().is_none();
                let changed = self.last_form.get() != Some(form);
                self.last_form.set(Some(form));
                self.apply_form_factor(form);
                if changed && !first {
                    let text = format!("已切换至{}模式", form.label());
                    self.show_transient("toast", text, None, 1800);
                }
            }
            AppEvent::BatteryUpdated(_) => {
                self.update_alert();
                self.refresh_status();
            }
            AppEvent::WifiUpdated(_) | AppEvent::BluetoothUpdated(_) => {
                self.refresh_status();
            }
            AppEvent::AudioChanged {
                volume_pct,
                muted,
                trigger_osd,
            } => {
                if trigger_osd {
                    let text = if muted {
                        "静音".to_string()
                    } else {
                        format!("音量 {volume_pct}%")
                    };
                    self.show_transient("osd", text, Some(f64::from(volume_pct)), 1500);
                }
                let state = self.store.borrow().state().clone();
                self.center_panel.refresh(&state);
            }
            AppEvent::BrightnessChanged { pct, trigger_osd } => {
                if trigger_osd {
                    self.show_transient("osd", format!("亮度 {pct}%"), Some(f64::from(pct)), 1500);
                }
                let state = self.store.borrow().state().clone();
                self.center_panel.refresh(&state);
            }
            AppEvent::MprisUpdated(_) => {
                self.refresh_island();
                let mpris = self.store.borrow().state().mpris.clone();
                self.island_card.set_track(mpris.as_ref());
            }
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
                let count = self.store.borrow().state().degraded.len();
                self.show_transient(
                    "toast",
                    format!("⚠ {module} 降级（共 {count} 项）"),
                    None,
                    2500,
                );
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
            AppEvent::NotificationPosted(_) => {
                let state = self.store.borrow().state().clone();
                self.center_panel.refresh(&state);
                self.refresh_notifications();
                if !state.dnd {
                    if let Some(notification) = state.notifications.first() {
                        let body = notification
                            .body
                            .replace('\n', " ")
                            .chars()
                            .take(36)
                            .collect::<String>();
                        let text = if body.trim().is_empty() {
                            notification.summary.clone()
                        } else {
                            format!("{}：{}", notification.summary, body.trim())
                        };
                        let text = text.chars().take(64).collect::<String>();
                        self.show_transient("toast", text, None, 2800);
                    }
                }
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
                if let Err(error) = self.commands.try_send(AppCommand::ToggleOverview) {
                    warn!(%error, "五指捏合发送 ToggleOverview 失败");
                }
            }
            AppEvent::DockEdgeSwipe => {
                if self.store.borrow().state().form_factor == FormFactor::Tablet {
                    self.dock.reveal_temporarily();
                }
            }
            AppEvent::TopEdgeDrag { progress, left } => {
                self.island_card.close();
                self.center_panel.begin_top_drag(progress, left);
            }
            AppEvent::TopEdgeDragEnd { open, left } => {
                self.center_panel.end_top_drag(open, left);
            }
            AppEvent::PowerMenuRequested => {
                self.center_panel.close();
                self.calendar_popup.hide();
                self.start_menu.close();
                self.island_card.close();
                self.power_menu.open();
            }
            AppEvent::ToggleStartMenu => {
                self.center_panel.close();
                self.calendar_popup.hide();
                self.island_card.close();
                self.power_menu.close();
                self.start_menu.toggle();
            }
            AppEvent::ShutdownSplash { action } => {
                self.center_panel.close();
                self.calendar_popup.hide();
                self.start_menu.close();
                self.island_card.close();
                self.power_menu.close();
                self.shutdown_splash.show(action);
            }
            AppEvent::ThemeChanged { scheme } => {
                self.apply_theme(scheme);
            }
            AppEvent::SurfaceMaterialChanged(material) => {
                self.apply_material(material);
            }
            AppEvent::AccentColorChanged(accent) => {
                self.accent_provider.load_from_string(&build_accent_css(&accent));
                self.dock.queue_draw();
                self.start_menu.queue_draw();
                info!(accent = %accent, "主题强调色已切换");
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
            AppEvent::ClockFormatChanged(fmt) => {
                *self.clock_format.borrow_mut() = fmt.clone();
                self.clock_label.set_text(&clock_text(&fmt));
                self.dock.refresh_clock(&fmt);
                info!(format = %fmt, "顶栏时间格式已更新");
            }
            AppEvent::CommandFailed { command, message } => {
                warn!(command, %message, "后台命令失败");
                let short: String = message.chars().take(48).collect();
                self.show_transient("toast", format!("操作失败：{short}"), None, 2200);
            }
        }
    }

    fn apply_form_factor(self: &Rc<Self>, form: FormFactor) {
        self.window.remove_css_class("mode-desktop");
        self.window.remove_css_class("mode-tablet");
        self.window.add_css_class(form.css_class());
        let height = topbar_height(&self.config, form);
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
        self.calendar_popup.set_form(form);
        self.refresh_status();
        self.refresh_tray();
        self.refresh_notifications();
        self.refresh_island();
        let state = self.store.borrow().state().clone();
        self.dock.set_form(form);
        self.start_menu.set_form(form);
        self.power_menu.set_form(form);
        self.island_card.set_form(form);
        self.dock.refresh(&state);
        self.center_panel.refresh(&state);
        self.refresh_tablet_close_btn();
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
        let st = state.state();
        let focused_ws = st
            .niri
            .workspaces
            .iter()
            .find(|ws| ws.is_focused)
            .map(|ws| ws.id);
        let solid = focused_ws.is_some_and(|ws_id| {
            let ws_windows = st.niri.windows.iter().filter(|w| w.workspace_id == Some(ws_id));
            if st.form_factor == FormFactor::Tablet {
                ws_windows.count() > 0
            } else {
                ws_windows.into_iter().any(|w| w.is_maximized)
            }
        });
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
        self.island_card.set_theme_class(class);
        self.shutdown_splash.set_theme_class(class);
        self.dock.set_theme_class(class);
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
        self.island_card.set_material_class(class);
        self.dock.set_material_class(class);
        info!(?material, class, "表面材质已切换");
    }

    fn refresh_status(&self) {
        let state = self.store.borrow().state().clone();
        self.island_button
            .set_tooltip_text(Some(&format!("形态策略：{}", state.mode_policy.label())));

        self.wifi_icon.remove_css_class("status-icon-dim");
        let (wifi_icon_name, wifi_dim, wifi_tip) = if !state.wifi.enabled {
            (
                "network-wireless-offline-symbolic",
                true,
                "Wi-Fi 已关闭".to_string(),
            )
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
            (icon, false, format!("{ssid} · {}%", state.wifi.signal_pct))
        } else {
            (
                "network-wireless-signal-none-symbolic",
                true,
                "Wi-Fi 未连接".to_string(),
            )
        };
        self.wifi_icon.set_icon_name(Some(wifi_icon_name));
        if wifi_dim {
            self.wifi_icon.add_css_class("status-icon-dim");
        }
        self.wifi_icon.set_tooltip_text(Some(&wifi_tip));

        self.bluetooth_icon.remove_css_class("status-icon-dim");
        self.bluetooth_icon.remove_css_class("status-icon-accent");
        if !state.bluetooth.powered {
            self.bluetooth_icon
                .set_icon_name(Some("bluetooth-disabled-symbolic"));
            self.bluetooth_icon.add_css_class("status-icon-dim");
            self.bluetooth_icon.set_tooltip_text(Some("蓝牙已关闭"));
        } else if state.bluetooth.connected_devices > 0 {
            self.bluetooth_icon
                .set_icon_name(Some("bluetooth-active-symbolic"));
            self.bluetooth_icon.add_css_class("status-icon-accent");
            self.bluetooth_icon.set_tooltip_text(Some(&format!(
                "蓝牙已开启 · 已连接 {} 台",
                state.bluetooth.connected_devices
            )));
        } else {
            self.bluetooth_icon
                .set_icon_name(Some("bluetooth-active-symbolic"));
            self.bluetooth_icon.set_tooltip_text(Some("蓝牙已开启"));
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

        let (form, groups) = {
            let store = self.store.borrow();
            let state = store.state();
            if state.notifications.is_empty() {
                self.notif_box.set_visible(false);
                self.update_cluster_separator();
                return;
            }
            (
                state.form_factor,
                group_notifications(&state.notifications, &state.apps),
            )
        };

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
            self.dock.refresh_tray(&state.tray_items, hidden_ids.as_slice());
            let items: Vec<TrayItem> = state
                .tray_items
                .iter()
                .filter(|item| {
                    item.status != "Passive"
                        && !tray_item_is_hidden(&item.id, hidden_ids.as_slice())
                })
                .cloned()
                .collect();
            (state.form_factor, items)
        };

        if visible_items.is_empty() {
            self.tray_box.set_visible(false);
            self.update_cluster_separator();
            return;
        }
        self.tray_box.set_visible(true);

        match form {
            FormFactor::Desktop => {
                const MAX_INLINE: usize = 4;
                let (inline, overflow) = if visible_items.len() > MAX_INLINE {
                    visible_items.split_at(MAX_INLINE)
                } else {
                    (visible_items.as_slice(), &[][..])
                };
                for item in inline {
                    let btn = build_tray_button(item, self.commands.clone());
                    self.tray_anchors
                        .borrow_mut()
                        .insert(item.key.clone(), btn.clone());
                    self.tray_box.append(&btn);
                }
                if !overflow.is_empty() {
                    let overflow_btn = gtk::Button::with_label("⌄");
                    overflow_btn.add_css_class("topbar-button");
                    overflow_btn.add_css_class("tray-overflow-button");
                    overflow_btn.set_valign(gtk::Align::Center);
                    overflow_btn.set_tooltip_text(Some(&format!("更多托盘项（{}）", overflow.len())));
                    let items = overflow.to_vec();
                    let commands = self.commands.clone();
                    let anchor = overflow_btn.clone();
                    overflow_btn.connect_clicked(move |_| {
                        show_tray_popover(&anchor, &items, commands.clone());
                    });
                    self.tray_box.append(&overflow_btn);
                }
            }
            FormFactor::Tablet => {
                let pill = gtk::Button::with_label(&format!("• {}", visible_items.len()));
                pill.add_css_class("topbar-button");
                pill.add_css_class("tray-overflow-pill");
                pill.set_valign(gtk::Align::Center);
                pill.set_tooltip_text(Some("系统托盘"));
                let commands = self.commands.clone();
                let anchor = pill.clone();
                pill.connect_clicked(move |_| {
                    show_tray_popover(&anchor, &visible_items, commands.clone());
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

        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        list.set_margin_top(4);
        list.set_margin_bottom(4);
        list.set_margin_start(4);
        list.set_margin_end(4);
        populate_dbusmenu_box(&list, items, bus_name, menu_path, &popover, &self.commands);

        scroll.set_child(Some(&list));
        popover.set_child(Some(&scroll));
        popover.connect_closed(|p| {
            p.unparent();
        });
        popover.popup();
    }

    fn update_alert(&self) {
        let alert = {
            let store = self.store.borrow();
            let battery = &store.state().battery;
            battery.pct > 0 && battery.pct <= 12 && !battery.charging
        };
        if alert != self.alert_active.get() {
            self.alert_active.set(alert);
            self.refresh_island();
        }
    }

    fn refresh_island(&self) {
        if self.alert_active.get() {
            let pct = self.store.borrow().state().battery.pct;
            self.alert_label.set_text(&format!("⚠ 电量极低 {pct}%"));
            self.show_island(Some("alert"));
            return;
        }
        if let Some(page) = *self.transient_page.borrow() {
            self.show_island(Some(page));
            return;
        }
        let mpris = self.store.borrow().state().mpris.clone();
        if let Some(track) = mpris {
            if let Some(text) = mpris_text(&track) {
                self.mpris_label.set_text(&text);
                self.show_island(Some("mpris"));
                return;
            }
        }
        self.show_island(None);
    }

    fn show_island(&self, page: Option<&str>) {
        match page {
            Some(page) => {
                self.island_stack.set_visible_child_name(page);
                self.island_button.set_visible(true);
            }
            None => {
                self.island_button.set_visible(false);
            }
        }
    }

    fn show_transient(
        self: &Rc<Self>,
        page: &'static str,
        text: String,
        value: Option<f64>,
        duration_ms: u64,
    ) {
        match page {
            "osd" => {
                self.osd_label.set_text(&text);
                if let Some(value) = value {
                    self.osd_progress.set_value(value);
                }
            }
            "toast" => self.toast_label.set_text(&text),
            _ => {}
        }
        *self.transient_page.borrow_mut() = Some(page);
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.refresh_island();

        let weak = Rc::downgrade(self);
        let _ = gtk::glib::timeout_add_local_once(Duration::from_millis(duration_ms), move || {
            if let Some(ui) = weak.upgrade() {
                if ui.generation.get() == generation {
                    *ui.transient_page.borrow_mut() = None;
                    ui.refresh_island();
                }
            }
        });
    }
}

pub(crate) fn build_tray_button(item: &TrayItem, commands: Sender<AppCommand>) -> gtk::Button {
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
    right_click.connect_pressed(move |_, _, x, y| {
        if let Some(ref menu_path) = menu_right {
            let _ = commands.try_send(AppCommand::RequestTrayMenu {
                key: key_right.clone(),
                bus_name: bus_right.clone(),
                menu_path: menu_path.clone(),
            });
        } else {
            let _ = commands.try_send(AppCommand::TrayContextMenu {
                bus_name: bus_right.clone(),
                object_path: path_right.clone(),
                x: x as i32,
                y: y as i32,
            });
        }
    });
    button.add_controller(right_click);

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
            let btn = gtk::Button::with_label(&text);
            btn.add_css_class("context-menu-item");
            btn.set_sensitive(entry.enabled);
            let revealer = gtk::Revealer::new();
            revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
            revealer.set_reveal_child(false);
            let sub = gtk::Box::new(gtk::Orientation::Vertical, 2);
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
            let btn = gtk::Button::with_label(&text);
            btn.add_css_class("context-menu-item");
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

pub(crate) fn show_tray_popover(anchor: &gtk::Button, items: &[TrayItem], commands: Sender<AppCommand>) {
    let popover = gtk::Popover::new();
    popover.add_css_class("papapad-context-menu");
    popover.set_has_arrow(false);
    popover.set_autohide(true);
    popover.set_parent(anchor);

    let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
    list.set_margin_top(6);
    list.set_margin_bottom(6);
    list.set_margin_start(6);
    list.set_margin_end(6);

    for item in items {
        let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row_box.append(&build_tray_icon(item, 18));
        let label = gtk::Label::new(Some(&item.title));
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_max_width_chars(24);
        row_box.append(&label);

        let btn = gtk::Button::new();
        btn.add_css_class("context-menu-item");
        btn.add_css_class("tray-popover-row");
        btn.set_child(Some(&row_box));

        let bus_left = item.bus_name.clone();
        let path_left = item.object_path.clone();
        let cmds_left = commands.clone();
        let pop = popover.clone();
        btn.connect_clicked(move |_| {
            let _ = cmds_left.try_send(AppCommand::TrayActivate {
                bus_name: bus_left.clone(),
                object_path: path_left.clone(),
                x: 0,
                y: 0,
            });
            pop.popdown();
        });

        let right_click = gtk::GestureClick::new();
        right_click.set_button(3);
        let key_right = item.key.clone();
        let bus_right = item.bus_name.clone();
        let path_right = item.object_path.clone();
        let menu_right = item.menu_path.clone();
        let cmds_right = commands.clone();
        let pop_right = popover.clone();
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
            pop_right.popdown();
        });
        btn.add_controller(right_click);

        let long_press = gtk::GestureLongPress::new();
        let key_lp = item.key.clone();
        let bus_lp = item.bus_name.clone();
        let path_lp = item.object_path.clone();
        let menu_lp = item.menu_path.clone();
        let cmds_lp = commands.clone();
        let pop_lp = popover.clone();
        long_press.connect_pressed(move |_, x, y| {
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
            pop_lp.popdown();
        });
        btn.add_controller(long_press);

        list.append(&btn);
    }

    popover.set_child(Some(&list));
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

fn mpris_text(track: &MprisTrackState) -> Option<String> {
    if track.title.is_empty() && track.artist.is_empty() {
        return None;
    }
    let title = if track.title.is_empty() {
        "未知曲目"
    } else {
        track.title.as_str()
    };
    let mut text = if track.artist.is_empty() {
        format!("♪ {title}")
    } else {
        format!("♪ {title} — {}", track.artist)
    };
    if !track.playing {
        text.push_str("（暂停）");
    }
    Some(text)
}

fn clock_text(pattern: &str) -> String {
    format_clock(pattern, &chrono::Local::now())
}

fn monitor_height() -> f64 {
    gtk::gdk::Display::default()
        .and_then(|display| display.monitors().item(0))
        .and_downcast::<gtk::gdk::Monitor>()
        .map(|monitor| f64::from(monitor.geometry().height()))
        .filter(|height| *height > 0.0)
        .unwrap_or(1042.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mpris_text_handles_empty_and_paused() {
        assert_eq!(mpris_text(&MprisTrackState::default()), None);
        let track = MprisTrackState {
            player_name: "spotify".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            playing: true,
        };
        assert_eq!(mpris_text(&track).unwrap(), "♪ Song — Artist");
        let paused = MprisTrackState {
            playing: false,
            ..track
        };
        assert!(mpris_text(&paused).unwrap().ends_with("（暂停）"));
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
    fn group_notifications_merges_system_and_same_app_entries() {
        let entry = |id: u32, app_name: &str, summary: &str| NotificationEntry {
            id,
            app_name: app_name.to_string(),
            app_icon: String::new(),
            summary: summary.to_string(),
            body: String::new(),
            time: String::new(),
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

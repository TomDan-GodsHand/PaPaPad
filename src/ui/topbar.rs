//! Phase 1：顶部状态栏 + 中央灵动岛 + 系统状态簇 + 旋转/OSD 通知。
//!
//! 所有 GTK 控件只在 GLib 主线程创建/更新；后台事件经 async_channel 进入
//! `glib::spawn_future_local` 的异步循环。

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use async_channel::Receiver;
use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::{info, warn};

use crate::core::config::Config;
use crate::core::state::{AppState, FormFactor, MprisTrackState, ScreenOrientation, ThemeScheme};
use crate::core::store::AppStore;
use crate::core::theme::{ThemeManager, resolve_theme_class};
use crate::protocol::{AppCommand, AppEvent};
use crate::ui::center_panel::{CenterPage, CenterPanelUi};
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
    let theme_class = resolve_theme_class(config.theme.scheme);
    let center_panel = CenterPanelUi::new(app, commands.clone(), theme_class);
    let rotation_fade = RotationFade::new(app);
    let start_menu = StartMenuUi::new(app, commands.clone(), theme_class);
    let power_menu = PowerMenuUi::new(app, commands.clone(), theme_class);
    let island_card = IslandCardUi::new(app, commands.clone(), theme_class);
    let shutdown_splash = ShutdownSplashUi::new(app, theme_class);
    let dock = DockUi::new(
        app,
        commands.clone(),
        Rc::clone(&start_menu),
        config,
        theme_class,
    );

    // ── 左簇：时钟 ────────────────────────────────────────────────────
    let clock_label = gtk::Label::new(Some(&clock_text()));
    clock_label.add_css_class("clock-label");
    let clock_button = gtk::Button::new();
    clock_button.add_css_class("topbar-button");
    clock_button.add_css_class("clock-trigger");
    clock_button.set_child(Some(&clock_label));
    clock_button.set_valign(gtk::Align::Center);
    clock_button.set_tooltip_text(Some("触屏从顶部左侧下滑；鼠标点击时钟打开通知中心"));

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

    // ── 右簇：Wi-Fi + 蓝牙 + 电量（不显示形态文字，降级改为灵动岛通知） ──
    let wifi_label = gtk::Label::new(Some("Wi-Fi …"));
    wifi_label.add_css_class("status-item");
    wifi_label.add_css_class("wifi-indicator");
    let bluetooth_label = gtk::Label::new(Some("蓝牙 …"));
    bluetooth_label.add_css_class("status-item");
    bluetooth_label.add_css_class("bt-indicator");
    let battery_label = gtk::Label::new(Some("电量 …"));
    battery_label.add_css_class("status-item");
    battery_label.add_css_class("battery-indicator");
    let right_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    right_box.add_css_class("status-cluster");
    right_box.append(&wifi_label);
    right_box.append(&bluetooth_label);
    right_box.append(&battery_label);

    let control_button = gtk::Button::new();
    control_button.add_css_class("topbar-button");
    control_button.add_css_class("control-trigger");
    control_button.set_child(Some(&right_box));
    control_button.set_valign(gtk::Align::Center);
    control_button.set_tooltip_text(Some("触屏从顶部右侧下滑；鼠标点击状态簇打开控制中心"));

    // ── 顶栏骨架 ──────────────────────────────────────────────────────
    let center_box = gtk::CenterBox::new();
    center_box.add_css_class("topbar-frame");
    center_box.set_hexpand(true);
    center_box.set_size_request(-1, initial_height);
    center_box.set_start_widget(Some(&clock_button));
    center_box.set_center_widget(Some(&island_button));
    center_box.set_end_widget(Some(&control_button));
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
        wifi_label,
        bluetooth_label,
        battery_label,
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
        dock,
        start_menu,
        power_menu,
        island_card,
        shutdown_splash,
        center_panel,
        rotation_fade,
        last_orientation: Cell::new(initial_orientation),
    });

    ui.refresh_status();
    ui.refresh_island();
    let initial_state = ui.store.borrow().state().clone();
    ui.start_menu.set_form(initial_state.form_factor);
    ui.power_menu.set_form(initial_state.form_factor);
    ui.island_card.set_form(initial_state.form_factor);
    ui.island_card.set_track(initial_state.mpris.as_ref());
    ui.dock.apply_contrast(initial_state.use_light_text);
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

    // 桌面模式鼠标/触控板便利入口：轻点时钟（左）或右侧状态簇 → 对应面板。
    // 触屏仍保持“只下拉、不点击”的 iPad/Android 形式。
    for (button, page) in [
        (&clock_button, CenterPage::Notifications),
        (&control_button, CenterPage::Control),
    ] {
        let click = gtk::GestureClick::new();
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&ui);
        click.connect_released(move |gesture, _, _, _| {
            let is_pointer = gesture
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
            if !is_pointer {
                return;
            }
            if let Some(ui) = weak.upgrade() {
                ui.toggle_center(page);
            }
        });
        button.add_controller(click);
    }

    // 面板入口改为纯手势：evdev 手势引擎从屏幕顶边左半/右半向下滑 → TopEdgeSwipe。
    // 顶栏按钮不再响应点击（iPadOS/Android 的形式：顶部边缘下拉，而不是点状态栏）。

    // 时钟：每秒更新一次（只改文本；下一次刷新在整秒后）。
    {
        let weak = Rc::downgrade(&ui);
        let _ = gtk::glib::timeout_add_seconds_local(1, move || {
            if let Some(ui) = weak.upgrade() {
                ui.clock_label.set_text(&clock_text());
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

    window.present();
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
    wifi_label: gtk::Label,
    bluetooth_label: gtk::Label,
    battery_label: gtk::Label,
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
    dock: Rc<DockUi>,
    start_menu: Rc<StartMenuUi>,
    power_menu: Rc<PowerMenuUi>,
    island_card: Rc<IslandCardUi>,
    shutdown_splash: ShutdownSplashUi,
    center_panel: Rc<CenterPanelUi>,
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
            }
            AppEvent::AppsUpdated(_) => {
                let state = self.store.borrow().state().clone();
                self.start_menu.update_apps(&state.apps);
                self.dock.refresh(&state);
            }
            AppEvent::TextInputFocusChanged { focused } => {
                info!(focused, "收到 fcitx 焦点状态");
            }
            AppEvent::NotificationPosted(_) => {
                let state = self.store.borrow().state().clone();
                self.center_panel.refresh(&state);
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
                self.start_menu.close();
                self.island_card.close();
                self.power_menu.open();
            }
            AppEvent::ShutdownSplash { action } => {
                self.center_panel.close();
                self.start_menu.close();
                self.island_card.close();
                self.power_menu.close();
                self.shutdown_splash.show(action);
            }
            AppEvent::ThemeChanged { scheme } => {
                self.apply_theme(scheme);
            }
            AppEvent::CommandFailed { command, message } => {
                warn!(command, %message, "后台命令失败");
                let short: String = message.chars().take(48).collect();
                self.show_transient("toast", format!("操作失败：{short}"), None, 2200);
            }
        }
    }

    fn apply_form_factor(&self, form: FormFactor) {
        self.window.remove_css_class("mode-desktop");
        self.window.remove_css_class("mode-tablet");
        self.window.add_css_class(form.css_class());
        let height = topbar_height(&self.config, form);
        self.root.set_size_request(-1, height);
        if self.layer_shell {
            self.window.set_exclusive_zone(height);
        }
        self.refresh_status();
        self.refresh_island();
        let state = self.store.borrow().state().clone();
        self.dock.set_form(form);
        self.start_menu.set_form(form);
        self.power_menu.set_form(form);
        self.island_card.set_form(form);
        self.dock.refresh(&state);
        self.center_panel.refresh(&state);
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
        self.start_menu.set_theme_class(class);
        self.power_menu.set_theme_class(class);
        self.island_card.set_theme_class(class);
        self.shutdown_splash.set_theme_class(class);
        self.dock.set_theme_class(class);
        info!(?scheme, class, "主题方案已切换");
    }

    fn refresh_status(&self) {
        let state = self.store.borrow().state().clone();
        self.island_button
            .set_tooltip_text(Some(&format!("形态策略：{}", state.mode_policy.label())));

        let wifi_text = if !state.wifi.enabled {
            "Wi-Fi 关".to_string()
        } else if let Some(ssid) = &state.wifi.connected_ssid {
            format!("Wi-Fi {ssid} {}%", state.wifi.signal_pct)
        } else {
            "Wi-Fi 未连接".to_string()
        };
        self.wifi_label.set_text(&wifi_text);

        let bluetooth_text = if !state.bluetooth.powered {
            "蓝牙关".to_string()
        } else if state.bluetooth.connected_devices > 0 {
            format!("蓝牙 {}", state.bluetooth.connected_devices)
        } else {
            "蓝牙".to_string()
        };
        self.bluetooth_label.set_text(&bluetooth_text);

        let battery_text = if state.battery.pct == 0 {
            "电量 …".to_string()
        } else if state.battery.charging {
            format!("充电 {}%", state.battery.pct)
        } else {
            format!("{}%", state.battery.pct)
        };
        self.battery_label.set_text(&battery_text);
        self.battery_label.set_tooltip_text(Some(&format!(
            "{} · {} · {}",
            state.battery.pct, state.battery.status, state.battery.power_profile
        )));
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

fn clock_text() -> String {
    use chrono::{Datelike, Local, Timelike};
    let now = Local::now();
    let weekday = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"]
        [now.weekday().num_days_from_monday() as usize];
    format!(
        "{}月{}日 {} {:02}:{:02}",
        now.month(),
        now.day(),
        weekday,
        now.hour(),
        now.minute()
    )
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
}

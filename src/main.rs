//! PaPaPad（帕帕平板）— Surface Pro 7+ 的原生平板桌面外壳。
//!
//! Phase 0：搭建工程骨架、tokio ↔ GTK 双向通道、配置读取与 CSS 热重载。

mod backend;
mod boot_splash;
mod core;
mod protocol;
mod touch_watchdog;
mod ui;

use std::path::PathBuf;

use gtk4::gio::prelude::*;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::core::config::Config;
use crate::protocol::{AppCommand, AppEvent};

const APP_ID: &str = "io.github.tomdan.papapad";

fn main() {
    init_logging();

    if std::env::args().skip(1).any(|arg| arg == "--boot-splash") {
        std::process::exit(boot_splash::run());
    }
    if std::env::args()
        .skip(1)
        .any(|arg| arg == "--shutdown-splash")
    {
        std::process::exit(boot_splash::run_shutdown());
    }
    if std::env::args().skip(1).any(|arg| arg == "--lock") {
        ui::lock_screen::run();
        return;
    }
    if std::env::args()
        .skip(1)
        .any(|arg| arg == "--polkit-agent")
    {
        ui::polkit_agent::run();
        return;
    }
    if std::env::args().skip(1).any(|arg| arg == "--settings") {
        let mut args = std::env::args().skip(1);
        let mut initial_page: Option<String> = None;
        while let Some(arg) = args.next() {
            if arg == "--page" {
                initial_page = args.next();
            }
        }
        ui::settings::run(initial_page);
        return;
    }
    if std::env::args().skip(1).any(|arg| arg == "--calendar") {
        ui::calendar_app::run();
        return;
    }
    if std::env::args().skip(1).any(|arg| arg == "--store") {
        ui::store_app::run();
        return;
    }
    if std::env::args().skip(1).any(|arg| arg == "--greeter") {
        ui::greeter::run();
        return;
    }
    if std::env::args()
        .skip(1)
        .any(|arg| arg == "--sync-greeter")
    {
        let config_path = core::config::config_path();
        let config = load_config(&config_path);
        let state = core::runtime_state::read()
            .unwrap_or_else(|| core::runtime_state::SurfaceState::fallback_from_config(&config));
        core::runtime_state::sync_greeter_mirror_blocking(&config, &state);
        return;
    }
    if std::env::args().skip(1).any(|arg| arg == "--touch-watchdog") {
        std::process::exit(touch_watchdog::run());
    }
    let config_path = core::config::config_path();
    let config = load_config(&config_path);
    log_config_summary(&config);

    let style_path = core::config::style_path();

    // 后台 → 界面：有界事件通道；界面 → 后台：有界命令通道。
    // 容量与背压约定见 docs/component-architecture.md §三。
    let (event_tx, event_rx) = async_channel::bounded::<AppEvent>(256);
    let (command_tx, command_rx) = tokio::sync::mpsc::channel::<AppCommand>(128);

    backend::spawn(event_tx.clone(), command_rx, config.clone());
    backend::control::spawn(command_tx.clone());

    let _style_watcher = if config.theme.css_hot_reload {
        match core::theme::watch_style(&style_path, event_tx.clone()) {
            Ok(watcher) => {
                info!(path = %style_path.display(), "CSS 热重载监听已启动");
                Some(watcher)
            }
            Err(error) => {
                warn!("CSS 热重载监听启动失败：{error:#}");
                None
            }
        }
    } else {
        info!("CSS 热重载已在配置中关闭");
        None
    };

    let app = gtk4::Application::new(Some(APP_ID), gtk4::gio::ApplicationFlags::empty());
    app.connect_activate(move |app| {
        ui::present(
            app,
            &config,
            style_path.clone(),
            event_rx.clone(),
            command_tx.clone(),
        );
    });

    let _exit_code = app.run();
}

fn init_logging() {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("papapad=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();
}

fn load_config(path: &PathBuf) -> Config {
    if !path.exists() {
        info!(path = %path.display(), "未找到配置文件，使用默认配置");
        return Config::default();
    }
    match Config::load_from(path) {
        Ok(config) => {
            info!(path = %path.display(), "配置文件已加载");
            config
        }
        Err(error) => {
            warn!("配置文件读取失败，使用默认配置：{error:#}");
            Config::default()
        }
    }
}

fn log_config_summary(config: &Config) {
    info!(
        policy = ?config.mode.policy,
        restore_landscape = config.mode.desktop_restore_landscape,
        scheme = ?config.theme.scheme,
        css_hot_reload = config.theme.css_hot_reload,
        topbar_desktop = config.topbar.desktop_height,
        topbar_tablet = config.topbar.tablet_height,
        dock = config.dock.position.label(),
        dock_scope = config.dock.window_scope.label(),
        pinned_apps = config.dock.pinned_apps.len(),
        tablet_edge_threshold_px = config.dock.tablet_edge_threshold_px,
        five_finger_overview = config.gestures.enable_five_finger_overview,
        edge_swipe_dock = config.gestures.enable_edge_swipe_dock,
        bottom_edge_window_swipe = config.gestures.enable_bottom_edge_window_swipe,
        natural_direction = config.gestures.natural_direction,
        vkbd_auto_popup = config.vkbd.auto_popup_in_tablet,
        vkbd_landscape = config.vkbd.landscape_height,
        vkbd_portrait = config.vkbd.portrait_height,
        wallpaper_enabled = config.wallpaper.enabled,
        wallpaper_light = %config.wallpaper.light,
        wallpaper_dark = %config.wallpaper.dark,
        wallpaper_transition = %config.wallpaper.transition,
        "配置摘要"
    );
}

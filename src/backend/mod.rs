//! 后台 tokio 运行时与各适配器监管入口。
//!
//! Phase 1 已接入：mode / sensor / brightness / audio+MPRIS / battery / network / bluetooth。
//! 所有 I/O 都在此运行时里；GTK 线程只收发 AppEvent / AppCommand。

pub mod apps;
pub mod audio;
pub mod battery;
pub mod bluetooth;
pub mod brightness;
pub mod control;
pub mod face;
pub mod focus;
pub mod gesture;
pub mod idle;
pub mod keyring;
pub mod mode;
pub mod network;
pub mod niri;
pub mod niri_state;
pub mod notify;
pub mod pkg;
pub mod polkit;
pub mod sensor;
pub mod tray;
pub mod vkbd;
pub mod wallpaper;

use std::process;
use std::thread;
use std::time::{Duration, Instant};

use async_channel::Sender;
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};

use crate::core::config::Config;
use crate::core::state::{FormFactor, MprisAction, ScreenOrientation, ThemeScheme};
use crate::protocol::{AppCommand, AppEvent};

/// 在独立线程上启动 tokio 运行时，绝不占用 GTK 主线程。
pub fn spawn(events: Sender<AppEvent>, commands: mpsc::Receiver<AppCommand>, config: Config) {
    let builder = thread::Builder::new().name("papapad-backend".into());
    let result = builder.spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("papapad-tokio")
            .build();
        match runtime {
            Ok(runtime) => runtime.block_on(run(events, commands, config)),
            Err(error) => error!(%error, "创建 tokio 运行时失败"),
        }
    });
    if let Err(error) = result {
        error!(%error, "启动后台线程失败");
    }
}

async fn run(events: Sender<AppEvent>, mut commands: mpsc::Receiver<AppCommand>, config: Config) {
    let pid = process::id();
    let started = Instant::now();
    info!(pid, "后台事件总线已启动");

    if events.send(AppEvent::BackendReady { pid }).await.is_err() {
        return;
    }

    let (mode_tx, mode_rx) = mpsc::channel(16);
    let (form_factor_tx, form_factor_rx) = watch::channel(FormFactor::Desktop);
    mode::spawn(events.clone(), mode_rx, form_factor_tx, config.clone());

    let (sensor_tx, sensor_rx) = mpsc::channel(16);
    let (orientation_tx, orientation_rx) = watch::channel(ScreenOrientation::Normal);
    sensor::spawn(
        events.clone(),
        form_factor_rx.clone(),
        sensor_rx,
        orientation_tx,
        config.clone(),
    );
    let (config_tx, config_rx) = watch::channel(config.clone());
    let (focus_tx, focus_rx) = watch::channel(false);
    let (vkbd_tx, vkbd_rx) = mpsc::channel(64);
    vkbd::spawn(
        events.clone(),
        form_factor_rx.clone(),
        focus_rx,
        vkbd_rx,
        config_rx.clone(),
    );

    let (brightness_tx, brightness_rx) = mpsc::channel(32);
    brightness::spawn(events.clone(), brightness_rx, config_rx.clone());

    let (audio_tx, audio_rx) = mpsc::channel(64);
    audio::spawn(events.clone(), audio_rx);

    let (niri_tx, niri_rx) = mpsc::channel(32);
    niri_state::spawn(events.clone(), niri_rx);
    let (tray_tx, tray_rx) = mpsc::channel(32);
    tray::spawn(events.clone(), tray_rx);
    apps::spawn(events.clone());
    focus::spawn(events.clone(), focus_tx);
    notify::spawn(events.clone());
    gesture::spawn(events.clone(), config_rx.clone(), orientation_rx);
    idle::spawn(events.clone(), config_rx.clone());

    battery::spawn(events.clone());
    network::spawn(events.clone());
    bluetooth::spawn(events.clone());

    let mut pinned_apps = config.dock.pinned_apps.clone();
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await; // 第一次 tick 立即完成，先消费掉

    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(AppCommand::RequestStatus) => {
                    let uptime_secs = started.elapsed().as_secs();
                    info!(uptime_secs, "收到 RequestStatus，回报运行状态");
                    if events.send(AppEvent::StatusReport { uptime_secs }).await.is_err() {
                        break;
                    }
                }
                Some(AppCommand::ReloadStyle) => {
                    info!("收到 ReloadStyle，请求主线程重新加载样式");
                    if events.send(AppEvent::StyleFileChanged).await.is_err() {
                        break;
                    }
                }
                Some(AppCommand::SetModePolicy(policy)) => {
                    if let Err(error) = mode_tx.send(mode::ModeCommand::SetPolicy(policy)).await {
                        send_failure(&events, "SetModePolicy", &error).await;
                    }
                }
                Some(AppCommand::SetRotationLock { locked }) => {
                    if let Err(error) = sensor_tx
                        .send(sensor::SensorCommand::SetRotationLock { locked })
                        .await
                    {
                        send_failure(&events, "SetRotationLock", &error).await;
                    }
                }
                Some(AppCommand::SetBrightness(pct)) => {
                    if let Err(error) = brightness_tx
                        .send(brightness::BrightnessCommand::Set(pct))
                        .await
                    {
                        send_failure(&events, "SetBrightness", &error).await;
                    }
                }
                Some(AppCommand::SetAutoBrightness { enabled }) => {
                    if let Err(error) = brightness_tx
                        .send(brightness::BrightnessCommand::SetAutoEnabled(enabled))
                        .await
                    {
                        send_failure(&events, "SetAutoBrightness", &error).await;
                    }
                    let path = crate::core::config::config_path();
                    let mut cfg = if path.is_file() {
                        Config::load_from(&path).unwrap_or_else(|_| config.clone())
                    } else {
                        config.clone()
                    };
                    cfg.brightness.auto_enabled = enabled;
                    if let Ok(text) = toml::to_string_pretty(&cfg) {
                        if let Some(parent) = path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if let Err(error) = std::fs::write(&path, text) {
                            warn!(path = %path.display(), %error, "写入 auto_enabled 配置失败");
                        }
                    }
                }
                Some(AppCommand::SetVolume { pct }) => {
                    if let Err(error) = audio_tx.send(audio::AudioCommand::SetVolume(pct)).await {
                        send_failure(&events, "SetVolume", &error).await;
                    }
                }
                Some(AppCommand::AdjustVolume { delta }) => {
                    if let Err(error) = audio_tx
                        .send(audio::AudioCommand::AdjustVolume(delta))
                        .await
                    {
                        send_failure(&events, "AdjustVolume", &error).await;
                    }
                }
                Some(AppCommand::ToggleMute) => {
                    if let Err(error) = audio_tx.send(audio::AudioCommand::ToggleMute).await {
                        send_failure(&events, "ToggleMute", &error).await;
                    }
                }
                Some(AppCommand::MprisControl(action)) => {
                    let action: MprisAction = action;
                    if let Err(error) = audio_tx
                        .send(audio::AudioCommand::Mpris(action))
                        .await
                    {
                        send_failure(&events, "MprisControl", &error).await;
                    }
                }
                Some(command @ (AppCommand::FocusWindow { .. }
                    | AppCommand::CloseWindow { .. }
                    | AppCommand::MaximizeWindow { .. }
                    | AppCommand::FullscreenWindow { .. }
                    | AppCommand::FocusWorkspace { .. }
                    | AppCommand::FocusColumnLeft
                    | AppCommand::FocusColumnRight
                    | AppCommand::MoveWindowToWorkspaceUp { .. }
                    | AppCommand::MoveWindowToWorkspaceDown { .. }
                    | AppCommand::ReorderWindowsInWorkspace { .. }
                    | AppCommand::MoveWindowsToWorkspace { .. }
                    | AppCommand::ToggleOverview)) => {
                    if let Some(niri_command) = niri_state::to_niri_command(&command) {
                        if let Err(error) = niri_tx.send(niri_command).await {
                            send_failure(&events, "niri", &error).await;
                        }
                    }
                }
                Some(AppCommand::LaunchApp { desktop_id }) => {
                    if let Err(error) = apps::launch(&desktop_id).await {
                        send_failure(&events, "LaunchApp", &error).await;
                    }
                }
                Some(AppCommand::TogglePinApp { desktop_id }) => {
                    if pinned_apps.iter().any(|id| id == &desktop_id) {
                        pinned_apps.retain(|id| id != &desktop_id);
                        info!(desktop_id = %desktop_id, "已从 Dock 取消固定");
                    } else {
                        pinned_apps.push(desktop_id.clone());
                        info!(desktop_id = %desktop_id, "已固定到 Dock");
                    }
                    let path = crate::core::config::config_path();
                    let mut cfg = if path.is_file() {
                        Config::load_from(&path).unwrap_or_else(|_| config.clone())
                    } else {
                        config.clone()
                    };
                    cfg.dock.pinned_apps = pinned_apps.clone();
                    match toml::to_string_pretty(&cfg) {
                        Ok(text) => {
                            if let Some(parent) = path.parent() {
                                let _ = std::fs::create_dir_all(parent);
                            }
                            if let Err(error) = std::fs::write(&path, text) {
                                warn!(path = %path.display(), %error, "写入 pinned_apps 配置失败");
                            }
                        }
                        Err(error) => warn!(%error, "序列化 config.toml 失败"),
                    }
                    let _ = events
                        .send(AppEvent::PinnedAppsChanged(pinned_apps.clone()))
                        .await;
                }
                Some(AppCommand::SetPinnedApps(order)) => {
                    pinned_apps = order.clone();
                    info!(count = pinned_apps.len(), "已更新 Dock 固定应用顺序");
                    let path = crate::core::config::config_path();
                    let mut cfg = if path.is_file() {
                        Config::load_from(&path).unwrap_or_else(|_| config.clone())
                    } else {
                        config.clone()
                    };
                    cfg.dock.pinned_apps = pinned_apps.clone();
                    match toml::to_string_pretty(&cfg) {
                        Ok(text) => {
                            if let Some(parent) = path.parent() {
                                let _ = std::fs::create_dir_all(parent);
                            }
                            if let Err(error) = std::fs::write(&path, text) {
                                warn!(path = %path.display(), %error, "写入 pinned_apps 配置失败");
                            }
                        }
                        Err(error) => warn!(%error, "序列化 config.toml 失败"),
                    }
                    let _ = events
                        .send(AppEvent::PinnedAppsChanged(pinned_apps.clone()))
                        .await;
                }
                Some(AppCommand::CloseNotification { id }) => {
                    let _ = events.send(AppEvent::NotificationClosed { id }).await;
                    notify::notify_closed(id, 2).await;
                }
                Some(AppCommand::InvokeNotificationAction { id }) => {
                    notify::invoke_default_action(id).await;
                }
                Some(AppCommand::ClearNotifications) => {
                    let ids = notify::clear_all(2).await;
                    info!(count = ids.len(), "收到 ClearNotifications");
                    for id in ids {
                        let _ = events.send(AppEvent::NotificationClosed { id }).await;
                    }
                    let _ = events.send(AppEvent::NotificationsCleared).await;
                }
                Some(AppCommand::SetDnd { enabled }) => {
                    let _ = events.send(AppEvent::DndChanged { enabled }).await;
                }
                Some(AppCommand::SetWifiEnabled { enabled }) => {
                    if let Err(error) = network::set_wifi_enabled(enabled).await {
                        send_failure(&events, "SetWifiEnabled", &error).await;
                    }
                }
                Some(AppCommand::SetBluetoothEnabled { enabled }) => {
                    if let Err(error) = bluetooth::set_bluetooth_enabled(enabled).await {
                        send_failure(&events, "SetBluetoothEnabled", &error).await;
                    }
                }
                Some(AppCommand::SetPowerProfile { profile }) => {
                    if let Err(error) = battery::set_power_profile(&profile).await {
                        send_failure(&events, "SetPowerProfile", &error).await;
                    }
                }
                Some(AppCommand::ToggleVkbd) => {
                    if let Err(error) = vkbd_tx.send(vkbd::VkbdCommand::Toggle).await {
                        send_failure(&events, "ToggleVkbd", &error).await;
                    }
                }
                Some(AppCommand::VkbdHide) => {
                    if let Err(error) = vkbd_tx.send(vkbd::VkbdCommand::HideByUser).await {
                        send_failure(&events, "VkbdHide", &error).await;
                    }
                }
                Some(AppCommand::VkbdKey { code, shift, ctrl }) => {
                    if let Err(error) = vkbd_tx
                        .send(vkbd::VkbdCommand::SendKey { code, shift, ctrl })
                        .await
                    {
                        send_failure(&events, "VkbdKey", &error).await;
                    }
                }
                Some(AppCommand::VkbdToggleIm) => {
                    if let Err(error) = vkbd_tx.send(vkbd::VkbdCommand::ToggleIm).await {
                        send_failure(&events, "VkbdToggleIm", &error).await;
                    }
                }
                Some(AppCommand::VkbdSelectCandidate(idx)) => {
                    if let Err(error) = vkbd_tx
                        .send(vkbd::VkbdCommand::SelectCandidate(idx))
                        .await
                    {
                        send_failure(&events, "VkbdSelectCandidate", &error).await;
                    }
                }
                Some(AppCommand::VkbdPageCandidates { next }) => {
                    if let Err(error) = vkbd_tx
                        .send(vkbd::VkbdCommand::PageCandidates { next })
                        .await
                    {
                        send_failure(&events, "VkbdPageCandidates", &error).await;
                    }
                }
                Some(AppCommand::SetAuthKeyboardVisible(visible)) => {
                    if let Err(error) = vkbd_tx
                        .send(vkbd::VkbdCommand::SetAuthVisible(visible))
                        .await
                    {
                        send_failure(&events, "SetAuthKeyboardVisible", &error).await;
                    }
                }
                Some(AppCommand::LockSession) => {
                    if let Err(error) = spawn_lock_process() {
                        send_failure(&events, "LockSession", &error).await;
                    }
                }
                Some(AppCommand::Suspend) => {
                    info!("收到 Suspend，执行 systemctl suspend");
                    if let Err(error) =
                        run_system_command("systemctl", &["--no-ask-password", "suspend"]).await
                    {
                        send_failure(&events, "Suspend", &error).await;
                    }
                }
                Some(AppCommand::Hibernate) => {
                    info!("收到 Hibernate，执行 systemctl hibernate");
                    if let Err(error) =
                        run_system_command("systemctl", &["--no-ask-password", "hibernate"]).await
                    {
                        send_failure(&events, "Hibernate", &error).await;
                    }
                }
                Some(AppCommand::Logout) => {
                    info!("收到 Logout，退出 niri 会话");
                    let result = run_system_command(
                        "niri",
                        &["msg", "action", "quit", "--skip-confirmation"],
                    )
                    .await;
                    if let Err(error) = result {
                        warn!(%error, "注销：退出 niri 会话失败");
                    }
                }
                Some(AppCommand::Reboot) => {
                    info!("收到 Reboot，播放过渡画面并执行 systemctl reboot");
                    let _ = events
                        .send(AppEvent::ShutdownSplash { action: "reboot" })
                        .await;
                    tokio::time::sleep(Duration::from_millis(1100)).await;
                    if let Err(error) =
                        run_system_command("systemctl", &["--no-ask-password", "reboot"]).await
                    {
                        send_failure(&events, "Reboot", &error).await;
                    }
                }
                Some(AppCommand::PowerOff) => {
                    info!("收到 PowerOff，播放过渡画面并执行 systemctl poweroff");
                    let _ = events
                        .send(AppEvent::ShutdownSplash { action: "poweroff" })
                        .await;
                    tokio::time::sleep(Duration::from_millis(1100)).await;
                    if let Err(error) =
                        run_system_command("systemctl", &["--no-ask-password", "poweroff"]).await
                    {
                        send_failure(&events, "PowerOff", &error).await;
                    }
                }
                Some(AppCommand::SetThemeScheme(scheme)) => {
                    let scheme: ThemeScheme = scheme;
                    if events.send(AppEvent::ThemeChanged { scheme }).await.is_err() {
                        break;
                    }
                }
                Some(AppCommand::SetStartMenuLayout(layout)) => {
                    if events
                        .send(AppEvent::StartMenuLayoutChanged(layout))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Some(AppCommand::SetSurfaceMaterial(material)) => {
                    if events
                        .send(AppEvent::SurfaceMaterialChanged(material))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Some(AppCommand::SetAccentColor(accent)) => {
                    if events
                        .send(AppEvent::AccentColorChanged(accent))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Some(AppCommand::SetShowBatteryPercentage(show)) => {
                    if events
                        .send(AppEvent::ShowBatteryPercentageChanged(show))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Some(AppCommand::SetTrayHiddenIds(ids)) => {
                    if events
                        .send(AppEvent::TrayHiddenIdsChanged(ids))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Some(AppCommand::SetTrayOrder(order)) => {
                    let path = crate::core::config::config_path();
                    let mut cfg = if path.is_file() {
                        Config::load_from(&path).unwrap_or_else(|_| config.clone())
                    } else {
                        config.clone()
                    };
                    cfg.topbar.tray_order = order.clone();
                    if let Ok(text) = toml::to_string_pretty(&cfg) {
                        if let Some(parent) = path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if let Err(error) = std::fs::write(&path, text) {
                            warn!(path = %path.display(), %error, "写入 tray_order 配置失败");
                        }
                    }
                    if events.send(AppEvent::TrayOrderChanged(order)).await.is_err() {
                        break;
                    }
                }
                Some(AppCommand::SetClockFormat(fmt)) => {
                    if events.send(AppEvent::ClockFormatChanged(fmt)).await.is_err() {
                        break;
                    }
                }
                Some(AppCommand::ApplyConfig(new_cfg)) => {
                    pinned_apps = new_cfg.dock.pinned_apps.clone();
                    config_tx.send_replace(*new_cfg.clone());
                    let _ = mode_tx.send(mode::ModeCommand::SetPolicy(new_cfg.mode.policy)).await;
                    if events
                        .send(AppEvent::ConfigUpdated(new_cfg))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Some(AppCommand::TrayActivate {
                    bus_name,
                    object_path,
                    x,
                    y,
                }) => {
                    if let Err(error) = tray_tx
                        .send(tray::TrayCommand::Activate {
                            bus_name,
                            object_path,
                            x,
                            y,
                        })
                        .await
                    {
                        send_failure(&events, "TrayActivate", &error).await;
                    }
                }
                Some(AppCommand::TrayContextMenu {
                    bus_name,
                    object_path,
                    x,
                    y,
                }) => {
                    if let Err(error) = tray_tx
                        .send(tray::TrayCommand::ContextMenu {
                            bus_name,
                            object_path,
                            x,
                            y,
                        })
                        .await
                    {
                        send_failure(&events, "TrayContextMenu", &error).await;
                    }
                }
                Some(AppCommand::RequestTrayMenu {
                    key,
                    bus_name,
                    menu_path,
                }) => {
                    if let Err(error) = tray_tx
                        .send(tray::TrayCommand::FetchMenu {
                            key,
                            bus_name,
                            menu_path,
                        })
                        .await
                    {
                        send_failure(&events, "RequestTrayMenu", &error).await;
                    }
                }
                Some(AppCommand::TrayMenuClick {
                    bus_name,
                    menu_path,
                    item_id,
                }) => {
                    if let Err(error) = tray_tx
                        .send(tray::TrayCommand::MenuClick {
                            bus_name,
                            menu_path,
                            item_id,
                        })
                        .await
                    {
                        send_failure(&events, "TrayMenuClick", &error).await;
                    }
                }
                None => {
                    info!("命令通道关闭，后台事件总线停止");
                    break;
                }
            },
            _ = ticker.tick() => {
                let seconds = started.elapsed().as_secs();
                if events.send(AppEvent::Uptime { seconds }).await.is_err() {
                    break;
                }
            }
        }
    }
}

async fn run_system_command(program: &str, args: &[&str]) -> Result<(), String> {
    let output = tokio::process::Command::new(program)
        .args(args)
        .output()
        .await
        .map_err(|error| format!("执行 {program} 失败：{error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{program} 返回错误：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn spawn_lock_process() -> Result<(), String> {
    // 优先走仓库启动脚本：即使当前二进制已被重新编译覆盖，脚本仍能启动新二进制。
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("scripts")
        .join("papapad-lock.sh");
    let mut command = if script.is_file() {
        tokio::process::Command::new(script)
    } else {
        let exe = std::env::current_exe().map_err(|error| format!("获取程序路径失败：{error}"))?;
        let mut command = tokio::process::Command::new(exe);
        command.arg("--lock");
        match std::fs::File::create("/tmp/papapad-lock.log") {
            Ok(file) => match file.try_clone() {
                Ok(err_file) => {
                    command.stdout(process::Stdio::from(file));
                    command.stderr(process::Stdio::from(err_file));
                }
                Err(_) => {
                    command
                        .stdout(process::Stdio::null())
                        .stderr(process::Stdio::null());
                }
            },
            Err(_) => {
                command
                    .stdout(process::Stdio::null())
                    .stderr(process::Stdio::null());
            }
        }
        command
    };
    command.stdin(process::Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|error| format!("启动锁屏进程失败：{error}"))?;
    info!(pid = child.id(), "已启动自研锁屏进程");
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    Ok(())
}

async fn send_failure(
    events: &Sender<AppEvent>,
    command: &'static str,
    error: &dyn std::fmt::Display,
) {
    warn!(command, %error, "命令转发失败");
    let _ = events
        .send(AppEvent::CommandFailed {
            command,
            message: error.to_string(),
        })
        .await;
}

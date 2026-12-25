//! 自研 idle 监视：直接用 evdev 读所有输入设备的活动；不再依赖 swayidle。
//!
//! 空闲 300s → 自研锁屏（papapad --lock）；
//! 空闲 480s → niri power-off-monitors；
//! 任何输入活动 → 重置空闲；若显示器被空闲关闭，则 power-on-monitors。
//! 另监听 logind PrepareForSleep 信号，在系统睡眠前触发自研锁屏。

use std::fs::File;
use std::os::fd::AsRawFd;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use async_channel::Sender;
use evdev::{Device, EventSummary, KeyCode};
use futures_util::StreamExt;
use tracing::{info, warn};

use crate::backend::battery::external_power_online;
use crate::core::config::IdleConfig;
use crate::protocol::AppEvent;

const RESCAN_INTERVAL: Duration = Duration::from_secs(5);

struct InputDevice {
    device: Device,
}

pub fn spawn(
    events: Sender<AppEvent>,
    config_rx: tokio::sync::watch::Receiver<crate::core::config::Config>,
) {
    let watcher_events = events.clone();
    let _ = std::thread::Builder::new()
        .name("papapad-idle".into())
        .spawn(move || run_idle(events, config_rx));
    spawn_sleep_watcher(watcher_events);
}

fn run_idle(
    events: Sender<AppEvent>,
    config_rx: tokio::sync::watch::Receiver<crate::core::config::Config>,
) {
    let mut external_power = external_power_online();
    let (lock_after, off_after, sleep_after, hibernate_after) =
        active_timeouts(&config_rx.borrow().idle, external_power);
    // 接管电源键：否则 logind 默认 HandlePowerKey=poweroff 会把“按电源键唤醒”变成关机，
    // 表现为屏幕亮一下又黑。抑制后由本进程 evdev idle 把电源键当普通活动唤醒显示器。
    let mut power_inhibitor = spawn_power_key_inhibitor();
    let mut last_inhibitor_attempt = Instant::now();
    let mut devices = collect_devices();
    info!(
        count = devices.len(),
        external_power,
        profile = if external_power { "ac" } else { "battery" },
        lock_after_secs = lock_after.as_secs(),
        off_after_secs = off_after.as_secs(),
        sleep_after_secs = sleep_after.map(|d| d.as_secs()).unwrap_or(0),
        hibernate_after_secs = hibernate_after.map(|d| d.as_secs()).unwrap_or(0),
        modern_standby = "s2idle",
        "自研 idle 监视已启动"
    );

    let mut last_scan = Instant::now();
    let mut last_activity = Instant::now();
    let mut lock_triggered = false;
    let mut monitors_off = false;
    let mut sleep_triggered = false;
    let mut power_down = false;
    let mut volume_up_down = false;
    let mut volume_down_down = false;
    let mut combo_started: Option<Instant> = None;
    let mut combo_triggered = false;
    let mut suppress_power_release = false;
    let mut meta_tap_started: Option<Instant> = None;
    loop {
        if let Some(child) = power_inhibitor.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if last_inhibitor_attempt.elapsed() >= Duration::from_secs(10) {
                        warn!(%status, "handle-power-key 抑制进程退出，重新建立");
                        power_inhibitor = spawn_power_key_inhibitor();
                        last_inhibitor_attempt = Instant::now();
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    if last_inhibitor_attempt.elapsed() >= Duration::from_secs(10) {
                        power_inhibitor = spawn_power_key_inhibitor();
                        last_inhibitor_attempt = Instant::now();
                    }
                }
            }
        }
        if last_scan.elapsed() >= RESCAN_INTERVAL {
            devices = collect_devices();
            last_scan = Instant::now();
        }
        let mut activity = false;
        let mut power_pressed = false;
        let mut power_released = false;
        let mut toggle_start_menu = false;
        if devices.is_empty() {
            std::thread::sleep(Duration::from_millis(250));
        } else {
            let mut fds = devices
                .iter()
                .map(|entry| libc::pollfd {
                    fd: entry.device.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                })
                .collect::<Vec<_>>();
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 1000) };
            if ready < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() != std::io::ErrorKind::Interrupted {
                    warn!(%error, "idle poll 失败");
                    std::thread::sleep(Duration::from_millis(200));
                }
            } else if ready > 0 {
                for (index, fd) in fds.iter().enumerate() {
                    if fd.revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) == 0 {
                        continue;
                    }
                    let Some(entry) = devices.get_mut(index) else {
                        continue;
                    };
                    match entry.device.fetch_events() {
                        Ok(events) => {
                            for event in events {
                                if let EventSummary::Key(_, code, value) = event.destructure() {
                                    match code {
                                        KeyCode::KEY_POWER => {
                                            match value {
                                                1 => {
                                                    power_down = true;
                                                    power_pressed = true;
                                                }
                                                0 => {
                                                    power_down = false;
                                                    power_released = true;
                                                }
                                                _ => {}
                                            }
                                            continue;
                                        }
                                        KeyCode::KEY_VOLUMEUP => {
                                            if value == 1 {
                                                volume_up_down = true;
                                            } else if value == 0 {
                                                volume_up_down = false;
                                            }
                                        }
                                        KeyCode::KEY_VOLUMEDOWN => {
                                            if value == 1 {
                                                volume_down_down = true;
                                            } else if value == 0 {
                                                volume_down_down = false;
                                            }
                                        }
                                        KeyCode::KEY_LEFTMETA | KeyCode::KEY_RIGHTMETA => {
                                            if value == 1 {
                                                meta_tap_started = Some(Instant::now());
                                            } else if value == 0 {
                                                if let Some(started) = meta_tap_started.take() {
                                                    if started.elapsed()
                                                        < Duration::from_millis(450)
                                                        && !monitors_off
                                                        && !lock_triggered
                                                    {
                                                        info!("Super 键轻按 → ToggleStartMenu");
                                                        toggle_start_menu = true;
                                                    }
                                                }
                                            }
                                        }
                                        _ => {
                                            if value == 1 {
                                                meta_tap_started = None;
                                            }
                                        }
                                    }
                                } else if matches!(
                                    event.destructure(),
                                    EventSummary::RelativeAxis(..)
                                ) {
                                    meta_tap_started = None;
                                }
                                if is_activity(&event) {
                                    activity = true;
                                }
                            }
                        }
                        Err(error) => {
                            // 设备被拔出/重建：下轮 rescan 会重新枚举。
                            let _ = &error;
                        }
                    }
                }
            }
        }

        if toggle_start_menu {
            let _ = events.try_send(AppEvent::ToggleStartMenu);
        }

        let combo_held = power_down && (volume_up_down || volume_down_down);
        if combo_held {
            if combo_started.is_none() {
                combo_started = Some(Instant::now());
            }
        } else {
            combo_started = None;
            combo_triggered = false;
        }

        let woke_by_power = power_pressed && monitors_off;
        if activity || woke_by_power {
            last_activity = Instant::now();
            sleep_triggered = false;
            if woke_by_power {
                info!("电源键（屏幕关闭）→ 唤醒显示器（锁屏保持）");
                // 这次电源按下只用于唤醒；松开时不再触发锁屏/关闭显示器。
                suppress_power_release = true;
            }
            if !power_pressed && lock_triggered {
                info!("检测到输入活动，重新武装 idle 锁定");
                lock_triggered = false;
            }
            if monitors_off {
                set_monitors_power(true);
                monitors_off = false;
                // 显示器重新上电：通知 UI 做表面自愈（例如重新 present Dock）。
                let _ = events.try_send(AppEvent::DisplayResumed);
            }
        }

        if combo_held && !combo_triggered {
            if let Some(started) = combo_started {
                if started.elapsed() >= Duration::from_secs(3) {
                    combo_triggered = true;
                    suppress_power_release = true;
                    if lock_triggered {
                        info!("电源键+音量键长按 3 秒：当前为锁屏状态，忽略电源菜单");
                    } else {
                        info!("电源键+音量键长按 3 秒 → 打开电源菜单");
                        if events.try_send(AppEvent::PowerMenuRequested).is_err() {
                            warn!("发送电源菜单事件失败（UI 通道已满/关闭）");
                        }
                    }
                }
            }
        }

        if power_released {
            if suppress_power_release {
                suppress_power_release = false;
            } else if !monitors_off && !lock_triggered {
                // 单按电源键（没有和音量键组成长按组合）：锁屏并关闭显示器。
                info!("电源键（屏幕亮着）→ 启动自研锁屏并关闭显示器");
                match spawn_lock() {
                    Ok(mut child) => {
                        info!(pid = child.id(), "电源键已启动锁屏进程");
                        std::thread::spawn(move || {
                            let _ = child.wait();
                        });
                    }
                    Err(_) => {}
                }
                lock_triggered = true;
                set_monitors_power(false);
                monitors_off = true;
            } else if !monitors_off && lock_triggered {
                info!("电源键（已锁屏）→ 关闭显示器");
                set_monitors_power(false);
                monitors_off = true;
            }
        }

        // 供电状态实时切换空闲策略：通电用 [idle.ac]，拔电用 [idle.battery]。
        let current_external_power = external_power_online();
        if current_external_power != external_power {
            external_power = current_external_power;
            let switched = active_timeouts(&config_rx.borrow().idle, external_power);
            info!(
                external_power,
                profile = if external_power { "ac" } else { "battery" },
                lock_after_secs = switched.0.as_secs(),
                off_after_secs = switched.1.as_secs(),
                sleep_after_secs = switched.2.map(|d| d.as_secs()).unwrap_or(0),
                hibernate_after_secs = switched.3.map(|d| d.as_secs()).unwrap_or(0),
                "电源状态变化 → 切换空闲策略"
            );
        }
        let idle_cfg = config_rx.borrow().idle.clone();
        let (lock_after, off_after, sleep_after, hibernate_after) =
            active_timeouts(&idle_cfg, external_power);
        let idle = last_activity.elapsed();
        if idle >= lock_after && !lock_triggered {
            info!(idle_secs = idle.as_secs(), "空闲超时 → 启动自研锁屏");
            match spawn_lock() {
                Ok(mut child) => {
                    info!(pid = child.id(), "自研 idle 已启动锁屏进程");
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
                Err(_) => {}
            }
            lock_triggered = true;
        }
        if idle >= off_after && !monitors_off {
            info!(idle_secs = idle.as_secs(), "空闲超时 → 关闭显示器");
            set_monitors_power(false);
            monitors_off = true;
        }
        if let Some(sleep_after) = sleep_after {
            if idle >= sleep_after && !sleep_triggered {
                let then_hibernate = hibernate_after.is_some();
                info!(
                    idle_secs = idle.as_secs(),
                    hibernate_delay_secs = hibernate_after.map(|d| d.as_secs()).unwrap_or(0),
                    "空闲超时 → Modern Standby（s2idle{}）",
                    if then_hibernate {
                        "，之后按 HibernateDelaySec 转休眠"
                    } else {
                        ""
                    }
                );
                spawn_modern_standby(then_hibernate);
                sleep_triggered = true;
            }
        }
    }
}

/// 当前电源来源对应的空闲阈值（先归一化，再应用调试环境变量覆盖）。
fn active_timeouts(
    idle: &IdleConfig,
    external_power: bool,
) -> (Duration, Duration, Option<Duration>, Option<Duration>) {
    let profile = idle.profile(external_power).normalized();
    (
        env_secs("PAPAPAD_IDLE_LOCK_SECS", profile.lock_after_secs),
        env_secs("PAPAPAD_IDLE_OFF_SECS", profile.display_off_after_secs),
        env_secs_opt("PAPAPAD_IDLE_SLEEP_SECS", profile.sleep_after_secs),
        env_secs_opt("PAPAPAD_IDLE_HIBERNATE_SECS", profile.hibernate_after_secs),
    )
}

fn env_secs(name: &str, default: u64) -> Duration {
    let secs = std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(default);
    Duration::from_secs(secs.max(1))
}

fn env_secs_opt(name: &str, default: u64) -> Option<Duration> {
    let secs = std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(default);
    if secs == 0 {
        None
    } else {
        Some(Duration::from_secs(secs))
    }
}

fn collect_devices() -> Vec<InputDevice> {
    let mut devices = Vec::new();
    for (_path, device) in evdev::enumerate() {
        devices.push(InputDevice { device });
    }
    devices
}

fn is_activity(event: &evdev::InputEvent) -> bool {
    matches!(
        event.destructure(),
        EventSummary::Key(..)
            | EventSummary::RelativeAxis(..)
            | EventSummary::AbsoluteAxis(..)
            | EventSummary::Switch(..)
    )
}

fn set_monitors_power(on: bool) {
    let action = if on {
        "power-on-monitors"
    } else {
        "power-off-monitors"
    };
    match Command::new("niri")
        .args(["msg", "action", action])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(status) if status.success() => info!(action, "niri 显示器电源操作完成"),
        Ok(status) => warn!(action, %status, "niri 显示器电源操作失败"),
        Err(error) => warn!(action, %error, "执行 niri 失败"),
    }
}

fn spawn_power_key_inhibitor() -> Option<Child> {
    match Command::new("systemd-inhibit")
        .args([
            "--what=handle-power-key",
            "--who=PaPaPad",
            "--why=PaPaPad 自研 idle 接管电源键唤醒",
            "--mode=block",
            "sleep",
            "infinity",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => {
            info!(pid = child.id(), "已持有 handle-power-key 抑制锁");
            Some(child)
        }
        Err(error) => {
            warn!(%error, "创建 handle-power-key 抑制失败");
            None
        }
    }
}

fn spawn_modern_standby(then_hibernate: bool) {
    std::thread::spawn(move || {
        let verb = if then_hibernate {
            "suspend-then-hibernate"
        } else {
            "suspend"
        };
        info!(verb, "执行 systemctl Modern Standby（Linux s2idle）");
        match Command::new("systemctl")
            .arg(verb)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            Ok(status) if status.success() => {
                info!(verb, "systemctl Modern Standby 已返回（唤醒/完成）");
            }
            Ok(status) => {
                warn!(%status, verb, "systemctl Modern Standby 失败");
            }
            Err(error) => warn!(%error, verb, "执行 systemctl Modern Standby 失败"),
        }
    });
}

fn spawn_lock() -> Result<Child, String> {
    // 优先走仓库启动脚本：即使当前进程的旧二进制已被重新编译覆盖（current_exe 路径
    // 可能变成 ENOENT），脚本仍能启动新二进制；脚本自带日志重定向。
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("scripts")
        .join("papapad-lock.sh");
    let mut command = if script.is_file() {
        Command::new(script)
    } else {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        let mut command = Command::new(exe);
        command.arg("--lock");
        match File::create("/tmp/papapad-lock.log") {
            Ok(file) => match file.try_clone() {
                Ok(stderr) => {
                    command.stdout(Stdio::from(file));
                    command.stderr(Stdio::from(stderr));
                }
                Err(_) => {
                    command.stdout(Stdio::null()).stderr(Stdio::null());
                }
            },
            Err(_) => {
                command.stdout(Stdio::null()).stderr(Stdio::null());
            }
        }
        command
    };
    command.stdin(Stdio::null());
    let child = command.spawn().map_err(|error| {
        let message = format!("启动锁屏失败：{error}");
        warn!(%message);
        message
    })?;
    info!(pid = child.id(), "已启动自研锁屏进程（idle/睡眠触发）");
    Ok(child)
}

// ── logind PrepareForSleep：睡眠前自动锁定 ────────────────────────────────

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Login1Manager {
    #[zbus(signal)]
    async fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
}

fn spawn_sleep_watcher(events: Sender<AppEvent>) {
    tokio::spawn(async move {
        loop {
            match watch_sleep(&events).await {
                Ok(()) => {
                    warn!("logind PrepareForSleep 信号流结束，稍后重连");
                }
                Err(error) => {
                    warn!(%error, "监听 logind PrepareForSleep 失败");
                }
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}

async fn watch_sleep(events: &Sender<AppEvent>) -> Result<(), String> {
    let connection = zbus::Connection::system()
        .await
        .map_err(|error| format!("连接系统总线失败：{error}"))?;
    let proxy = Login1ManagerProxy::new(&connection)
        .await
        .map_err(|error| format!("创建 logind 代理失败：{error}"))?;
    let mut stream = proxy
        .receive_prepare_for_sleep()
        .await
        .map_err(|error| format!("订阅 PrepareForSleep 失败：{error}"))?;
    info!("已订阅 logind PrepareForSleep（睡眠前自研锁屏）");
    while let Some(signal) = stream.next().await {
        let Ok(args) = signal.args() else {
            continue;
        };
        if args.start {
            info!("logind PrepareForSleep(start=true) → 启动自研锁屏");
            if let Ok(mut child) = spawn_lock() {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
        } else {
            info!("logind PrepareForSleep(start=false)：系统恢复");
            // 系统恢复：通知 UI 做表面自愈（例如重新 present Dock）。
            let _ = events.try_send(AppEvent::DisplayResumed);
        }
    }
    Ok(())
}

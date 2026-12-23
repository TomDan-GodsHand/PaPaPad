//! BrightnessAdapter：读取 /sys/class/backlight/intel_backlight，调光优先 zbus logind，回退 brightnessctl。
//!
//! 同时集成 iio-sensor-proxy (`net.hadess.SensorProxy`) 硬件环境光传感器（ALS）自动亮度：
//! - 持有持久 D-Bus 连接执行 `ClaimLight`，避免连接断开导致传感器释放；
//! - 采用对数感知曲线 + EMA 平滑 + 迟滞防抖 + 渐进坡道调光；
//! - 用户手动调节亮度时记录自适应偏移量（manual_offset_pct），不与用户抢滑块。
//!
//! 面板断电（DPMS off / 锁屏关屏 / 睡眠）期间必须完全停手：
//! 此时内核 `actual_brightness` 会读成 0，一旦把它当成 1% 的真实亮度继续调光，
//! 就会把“关屏”误判成用户手动调光，污染 `manual_offset_pct`，亮屏后目标被永久压到 `min_pct`。

use std::time::Duration;

use async_channel::Sender;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::core::config::Config;
use crate::protocol::AppEvent;

const BACKLIGHT: &str = "intel_backlight";
const BACKLIGHT_DIR: &str = "/sys/class/backlight/intel_backlight";
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const SENSOR_SERVICE: &str = "net.hadess.SensorProxy";
const SENSOR_PATH: &str = "/net/hadess/SensorProxy";
const SENSOR_INTERFACE: &str = "net.hadess.SensorProxy";

const LOGIN1_SERVICE: &str = "org.freedesktop.login1";
const LOGIN1_SESSION_INTERFACE: &str = "org.freedesktop.login1.Session";

const EMA_ALPHA: f64 = 0.35;
const HYSTERESIS_POLLS: u8 = 2;
const NO_SENSOR_RECHECK: Duration = Duration::from_secs(10);
const CLAIM_RETRY_BACKOFF: Duration = Duration::from_secs(5);
const DEBUG_LOG_INTERVAL: Duration = Duration::from_secs(30);

pub enum BrightnessCommand {
    Set(u8),
    SetAutoEnabled(bool),
}

struct LogindClient {
    connection: Option<zbus::Connection>,
    session_path: Option<String>,
}

impl LogindClient {
    fn new() -> Self {
        Self {
            connection: None,
            session_path: None,
        }
    }

    async fn set_brightness_raw(&mut self, raw: u32) -> Result<(), String> {
        // 首次尝试使用缓存的连接与会话路径；若失败则刷新会话路径再试一次。
        for attempt in 0..2 {
            if self.connection.is_none() {
                let conn = zbus::Connection::system()
                    .await
                    .map_err(|error| format!("连接系统 D-Bus 失败：{error}"))?;
                self.connection = Some(conn);
            }
            if self.session_path.is_none() {
                self.session_path = Some(
                    active_seat_session_path()
                        .await
                        .unwrap_or_else(|| "/org/freedesktop/login1/session/auto".to_string()),
                );
            }
            let (Some(conn), Some(path)) = (self.connection.as_ref(), self.session_path.as_deref())
            else {
                return Err("logind 客户端状态异常".into());
            };
            match conn
                .call_method(
                    Some(LOGIN1_SERVICE),
                    path,
                    Some(LOGIN1_SESSION_INTERFACE),
                    "SetBrightness",
                    &("backlight", BACKLIGHT, raw),
                )
                .await
            {
                Ok(_) => return Ok(()),
                Err(error) => {
                    if attempt == 0 {
                        debug!(%error, path, "logind SetBrightness 首次调用失败，刷新会话后重试");
                        self.session_path = None;
                        self.connection = None;
                    } else {
                        return Err(format!("logind SetBrightness 失败：{error}"));
                    }
                }
            }
        }
        Err("logind SetBrightness 失败".into())
    }
}

pub fn spawn(
    events: Sender<AppEvent>,
    mut commands: mpsc::Receiver<BrightnessCommand>,
    mut config_rx: watch::Receiver<Config>,
) {
    tokio::spawn(async move {
        let initial_cfg = config_rx.borrow().brightness.clone();
        let mut auto_enabled = initial_cfg.auto_enabled;
        let mut min_pct = initial_cfg.min_pct.clamp(1, 100);
        let mut max_pct = initial_cfg.max_pct.clamp(min_pct, 100);
        let mut hysteresis_pct = initial_cfg.hysteresis_pct;
        let mut step_interval_ms = initial_cfg.step_interval_ms.clamp(15, 500);

        let mut last_sent: Option<u8> = None;
        let mut last_applied_by_us: Option<u8> = None;
        let mut brightness_degraded = false;

        let mut logind = LogindClient::new();

        // 光感（ALS）状态
        let mut light_conn: Option<zbus::Connection> = None;
        let mut has_sensor = false;
        let mut auto_degraded = false;
        let mut next_claim_attempt = Instant::now();
        let mut smoothed_lux: Option<f64> = None;
        let mut last_logged_lux: Option<f64> = None;
        let mut last_emitted_lux: Option<f64> = None;
        let mut last_debug_log = Instant::now();
        let mut last_curve_pct: Option<u8> = None;
        let mut manual_offset_pct: i16 = 0;
        let mut pending_target: Option<u8> = None;
        let mut pending_hits: u8 = 0;
        let mut ramp_target: Option<u8> = None;
        // 面板是否已被断电（bl_power != 0 或 actual_brightness == 0）。
        let mut panel_off = false;
        // 亮屏后的第一次读数只做状态重新同步，不参与“外部手动调光”判定。
        let mut suppress_offset_once = false;

        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;

        let mut ramp_ticker = tokio::time::interval(Duration::from_millis(step_interval_ms));
        ramp_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ramp_ticker.tick().await;

        // 通知 UI 初始自动亮度开关状态
        let _ = events
            .send(AppEvent::AutoBrightnessChanged {
                enabled: auto_enabled,
                has_sensor,
                lux: None,
            })
            .await;

        loop {
            tokio::select! {
                maybe_command = commands.recv() => {
                    match maybe_command {
                        Some(BrightnessCommand::Set(pct)) => {
                            let clamped = pct.clamp(1, 100);
                            ramp_target = None;
                            pending_target = None;
                            pending_hits = 0;
                            match set_brightness(&mut logind, clamped).await {
                                Ok(()) => {
                                    last_applied_by_us = Some(clamped);
                                    if last_sent != Some(clamped) {
                                        last_sent = Some(clamped);
                                        let _ = events.send(AppEvent::BrightnessChanged {
                                            pct: clamped,
                                            trigger_osd: false,
                                        }).await;
                                    }
                                    if auto_enabled && !panel_off {
                                        if let Some(curve) = last_curve_pct {
                                            manual_offset_pct = (i16::from(clamped) - i16::from(curve)).clamp(-60, 60);
                                            debug!(clamped, curve, manual_offset_pct, "手动调光，更新自适应偏移量");
                                        }
                                    }
                                }
                                Err(error) => {
                                    warn!(%error, pct = clamped, "设置亮度失败");
                                    let _ = events.send(AppEvent::CommandFailed {
                                        command: "SetBrightness",
                                        message: error,
                                    }).await;
                                }
                            }
                        }
                        Some(BrightnessCommand::SetAutoEnabled(next)) => {
                            if auto_enabled != next {
                                auto_enabled = next;
                                manual_offset_pct = 0;
                                pending_target = None;
                                pending_hits = 0;
                                ramp_target = None;
                                if !auto_enabled {
                                    if light_conn.is_some() {
                                        release_light(&light_conn).await;
                                        light_conn = None;
                                        info!("已 ReleaseLight，自动亮度监听已停止");
                                    }
                                    smoothed_lux = None;
                                    last_logged_lux = None;
                                    last_emitted_lux = None;
                                    last_curve_pct = None;
                                    if auto_degraded {
                                        auto_degraded = false;
                                        let _ = events.send(AppEvent::SubsystemRecovered { module: "auto_brightness" }).await;
                                    }
                                    let _ = events.send(AppEvent::AutoBrightnessChanged {
                                        enabled: false,
                                        has_sensor,
                                        lux: None,
                                    }).await;
                                } else {
                                    next_claim_attempt = Instant::now();
                                    let _ = events.send(AppEvent::AutoBrightnessChanged {
                                        enabled: true,
                                        has_sensor,
                                        lux: last_emitted_lux,
                                    }).await;
                                }
                            }
                        }
                        None => break,
                    }
                }
                changed = config_rx.changed() => {
                    if changed.is_ok() {
                        let cfg = config_rx.borrow().brightness.clone();
                        min_pct = cfg.min_pct.clamp(1, 100);
                        max_pct = cfg.max_pct.clamp(min_pct, 100);
                        hysteresis_pct = cfg.hysteresis_pct;
                        let new_step = cfg.step_interval_ms.clamp(15, 500);
                        if new_step != step_interval_ms {
                            step_interval_ms = new_step;
                            ramp_ticker = tokio::time::interval(Duration::from_millis(step_interval_ms));
                            ramp_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                            ramp_ticker.tick().await;
                        }
                        if cfg.auto_enabled != auto_enabled {
                            auto_enabled = cfg.auto_enabled;
                            manual_offset_pct = 0;
                            pending_target = None;
                            pending_hits = 0;
                            ramp_target = None;
                            if !auto_enabled {
                                if light_conn.is_some() {
                                    release_light(&light_conn).await;
                                    light_conn = None;
                                    info!("配置热重载：已 ReleaseLight");
                                }
                                smoothed_lux = None;
                                last_logged_lux = None;
                                last_emitted_lux = None;
                                last_curve_pct = None;
                                if auto_degraded {
                                    auto_degraded = false;
                                    let _ = events.send(AppEvent::SubsystemRecovered { module: "auto_brightness" }).await;
                                }
                            } else {
                                next_claim_attempt = Instant::now();
                            }
                            let _ = events.send(AppEvent::AutoBrightnessChanged {
                                enabled: auto_enabled,
                                has_sensor,
                                lux: if auto_enabled { last_emitted_lux } else { None },
                            }).await;
                        }
                    }
                }
                _ = ramp_ticker.tick(), if ramp_target.is_some() => {
                    // 面板已断电时绝不写亮度：内核会照单全收，等亮屏后就是错的亮度。
                    if panel_off || read_bl_power().await.unwrap_or(0) != 0 {
                        ramp_target = None;
                        continue;
                    }
                    if let (Some(target), Some(current)) = (ramp_target, last_sent) {
                        let diff = current.abs_diff(target);
                        if diff == 0 {
                            ramp_target = None;
                        } else {
                            let step = if diff > 20 { 2 } else { 1 };
                            let next = if target > current {
                                current.saturating_add(step).min(target)
                            } else {
                                current.saturating_sub(step).max(target)
                            }
                            .clamp(1, 100);
                            match set_brightness(&mut logind, next).await {
                                Ok(()) => {
                                    last_applied_by_us = Some(next);
                                    last_sent = Some(next);
                                    if events.send(AppEvent::BrightnessChanged {
                                        pct: next,
                                        trigger_osd: false,
                                    }).await.is_err() {
                                        break;
                                    }
                                    if next == target {
                                        ramp_target = None;
                                    }
                                }
                                Err(error) => {
                                    warn!(%error, next, "自动亮度渐进调节失败");
                                    ramp_target = None;
                                }
                            }
                        }
                    } else {
                        ramp_target = None;
                    }
                }
                _ = ticker.tick() => {
                    // 1) 轮询当前背光亮度
                    match read_backlight().await {
                        Ok((powered_on, pct)) => {
                            if !powered_on {
                                // 关屏/睡眠：暂停一切自动调光，且不把内核的 0 读数当成真实亮度。
                                if !panel_off {
                                    panel_off = true;
                                    ramp_target = None;
                                    pending_target = None;
                                    pending_hits = 0;
                                    info!("背光面板已断电（关屏/睡眠），暂停自动亮度调节");
                                }
                                continue;
                            }
                            if panel_off {
                                panel_off = false;
                                // 亮屏后丢弃关屏期间的陈旧状态，重新同步；
                                // 否则内核恢复出来的亮度会被误判成用户手动调光。
                                last_sent = None;
                                last_applied_by_us = None;
                                smoothed_lux = None;
                                last_curve_pct = None;
                                ramp_target = None;
                                pending_target = None;
                                pending_hits = 0;
                                suppress_offset_once = true;
                                info!("背光面板恢复点亮，重新同步自动亮度状态");
                            }
                            if brightness_degraded {
                                brightness_degraded = false;
                                let _ = events.send(AppEvent::SubsystemRecovered { module: "brightness" }).await;
                            }
                            if last_sent != Some(pct) {
                                let trigger_osd = last_sent.is_some() && ramp_target.is_none();
                                // 如果是外部按键或命令改变亮度（非本模块坡道），同步更新自适应偏移量
                                if ramp_target.is_none()
                                    && last_applied_by_us != Some(pct)
                                    && auto_enabled
                                    && !suppress_offset_once
                                {
                                    if let Some(curve) = last_curve_pct {
                                        manual_offset_pct = (i16::from(pct) - i16::from(curve)).clamp(-60, 60);
                                        debug!(pct, curve, manual_offset_pct, "检测到外部调光，更新自适应偏移量");
                                    }
                                }
                                last_sent = Some(pct);
                                if events.send(AppEvent::BrightnessChanged { pct, trigger_osd }).await.is_err() {
                                    break;
                                }
                            }
                            // 亮屏后的第一次读数只用于重新同步，不参与“外部手动调光”判定。
                            suppress_offset_once = false;
                        }
                        Err(error) => {
                            if !brightness_degraded {
                                brightness_degraded = true;
                                warn!(%error, "读取背光失败");
                                let _ = events.send(AppEvent::SubsystemDegraded {
                                    module: "brightness",
                                    reason: error,
                                }).await;
                            }
                        }
                    }

                    // 2) 自动亮度：按需 ClaimLight 并轮询环境光读数
                    if !auto_enabled {
                        continue;
                    }

                    if light_conn.is_none() && Instant::now() >= next_claim_attempt {
                        match probe_and_claim_light().await {
                            Ok(Some(conn)) => {
                                has_sensor = true;
                                light_conn = Some(conn);
                                info!("已 ClaimLight，自动亮度监听已启动");
                                if auto_degraded {
                                    auto_degraded = false;
                                    let _ = events.send(AppEvent::SubsystemRecovered { module: "auto_brightness" }).await;
                                }
                                let _ = events.send(AppEvent::AutoBrightnessChanged {
                                    enabled: true,
                                    has_sensor: true,
                                    lux: None,
                                }).await;
                            }
                            Ok(None) => {
                                has_sensor = false;
                                next_claim_attempt = Instant::now() + NO_SENSOR_RECHECK;
                                debug!("未检测到环境光传感器（HasAmbientLight=false）");
                                let _ = events.send(AppEvent::AutoBrightnessChanged {
                                    enabled: true,
                                    has_sensor: false,
                                    lux: None,
                                }).await;
                            }
                            Err(error) => {
                                next_claim_attempt = Instant::now() + CLAIM_RETRY_BACKOFF;
                                warn!(%error, "ClaimLight 失败");
                                if !auto_degraded {
                                    auto_degraded = true;
                                    let _ = events.send(AppEvent::SubsystemDegraded {
                                        module: "auto_brightness",
                                        reason: error,
                                    }).await;
                                }
                            }
                        }
                    }

                    if let Some(conn) = light_conn.as_ref() {
                        match read_light_level(conn).await {
                            Ok((raw_lux, unit)) => {
                                let smoothed = match smoothed_lux {
                                    Some(prev) => prev * (1.0 - EMA_ALPHA) + raw_lux * EMA_ALPHA,
                                    None => raw_lux,
                                };
                                smoothed_lux = Some(smoothed);

                                let curve_pct = lux_to_brightness_pct(smoothed, min_pct, max_pct);
                                last_curve_pct = Some(curve_pct);
                                let target_pct = (i16::from(curve_pct) + manual_offset_pct)
                                    .clamp(i16::from(min_pct), i16::from(max_pct))
                                    as u8;
                                let current_pct = last_sent.unwrap_or(target_pct);

                                let lux_changed_for_log = match last_logged_lux {
                                    None => true,
                                    Some(prev) => (raw_lux - prev).abs() > 0.5,
                                };
                                if lux_changed_for_log {
                                    last_logged_lux = Some(raw_lux);
                                    info!(raw_lux, smoothed_lux = smoothed, unit = %unit, target_pct, current_pct, "环境光读数更新");
                                } else if last_debug_log.elapsed() >= DEBUG_LOG_INTERVAL {
                                    last_debug_log = Instant::now();
                                    debug!(raw_lux, smoothed_lux = smoothed, unit = %unit, target_pct, current_pct, "环境光周期读数");
                                }

                                let lux_changed_for_ui = match last_emitted_lux {
                                    None => true,
                                    Some(prev) => (raw_lux - prev).abs() >= 1.0,
                                };
                                if lux_changed_for_ui {
                                    last_emitted_lux = Some(raw_lux);
                                    let _ = events.send(AppEvent::AutoBrightnessChanged {
                                        enabled: true,
                                        has_sensor: true,
                                        lux: Some(raw_lux),
                                    }).await;
                                }

                                if target_pct.abs_diff(current_pct) >= hysteresis_pct {
                                    match pending_target {
                                        Some(prev_target) if prev_target.abs_diff(target_pct) <= 2 => {
                                            pending_hits = pending_hits.saturating_add(1);
                                        }
                                        _ => {
                                            pending_target = Some(target_pct);
                                            pending_hits = 1;
                                        }
                                    }
                                    if pending_hits >= HYSTERESIS_POLLS {
                                        pending_hits = 0;
                                        pending_target = None;
                                        ramp_target = Some(target_pct);
                                    }
                                } else {
                                    pending_target = None;
                                    pending_hits = 0;
                                }
                            }
                            Err(error) => {
                                warn!(%error, "读取 LightLevel 失败，释放连接以便重连");
                                light_conn = None;
                                next_claim_attempt = Instant::now() + CLAIM_RETRY_BACKOFF;
                                if !auto_degraded {
                                    auto_degraded = true;
                                    let _ = events.send(AppEvent::SubsystemDegraded {
                                        module: "auto_brightness",
                                        reason: error,
                                    }).await;
                                }
                            }
                        }
                    }
                }
            }
        }

        if light_conn.is_some() {
            release_light(&light_conn).await;
        }
        info!("BrightnessAdapter 停止");
    });
}

/// 对数感知曲线：将环境光（lux）映射到 `[min_pct, max_pct]`。
pub fn lux_to_brightness_pct(lux: f64, min_pct: u8, max_pct: u8) -> u8 {
    let min_p = min_pct.clamp(1, 100);
    let max_p = max_pct.clamp(min_p, 100);
    if !lux.is_finite() || lux <= 0.0 {
        return min_p;
    }
    let norm = ((lux + 1.0).log10() / 4001.0_f64.log10()).clamp(0.0, 1.0);
    let mapped = f64::from(min_p) + norm * f64::from(max_p - min_p);
    mapped.round().clamp(f64::from(min_p), f64::from(max_p)) as u8
}

async fn probe_and_claim_light() -> Result<Option<zbus::Connection>, String> {
    let connection = zbus::Connection::system()
        .await
        .map_err(|error| format!("连接系统 D-Bus 失败：{error}"))?;
    let proxy = zbus::Proxy::new(&connection, SENSOR_SERVICE, SENSOR_PATH, SENSOR_INTERFACE)
        .await
        .map_err(|error| format!("创建传感器代理失败：{error}"))?;
    let has_light: bool = proxy
        .get_property("HasAmbientLight")
        .await
        .map_err(|error| format!("读取 HasAmbientLight 失败：{error}"))?;
    if !has_light {
        return Ok(None);
    }
    connection
        .call_method(
            Some(SENSOR_SERVICE),
            SENSOR_PATH,
            Some(SENSOR_INTERFACE),
            "ClaimLight",
            &(),
        )
        .await
        .map_err(|error| format!("ClaimLight 失败：{error}"))?;
    Ok(Some(connection))
}

async fn release_light(connection: &Option<zbus::Connection>) {
    let Some(connection) = connection else {
        return;
    };
    if let Err(error) = connection
        .call_method(
            Some(SENSOR_SERVICE),
            SENSOR_PATH,
            Some(SENSOR_INTERFACE),
            "ReleaseLight",
            &(),
        )
        .await
    {
        warn!(%error, "ReleaseLight 失败");
    }
}

async fn read_light_level(connection: &zbus::Connection) -> Result<(f64, String), String> {
    let proxy = zbus::Proxy::new(connection, SENSOR_SERVICE, SENSOR_PATH, SENSOR_INTERFACE)
        .await
        .map_err(|error| format!("创建传感器代理失败：{error}"))?;
    let level: f64 = proxy
        .get_property("LightLevel")
        .await
        .map_err(|error| format!("读取 LightLevel 失败：{error}"))?;
    let unit: String = proxy
        .get_property("LightLevelUnit")
        .await
        .unwrap_or_else(|_| "lux".to_string());
    Ok((level, unit))
}

/// 面板是否处于点亮状态：`bl_power != 0`（DPMS off）或 `actual_brightness == 0` 都视为已断电。
fn panel_powered_on(bl_power: Option<u64>, actual_brightness: u64) -> bool {
    bl_power.unwrap_or(0) == 0 && actual_brightness > 0
}

async fn read_bl_power() -> Option<u64> {
    tokio::fs::read_to_string(format!("{BACKLIGHT_DIR}/bl_power"))
        .await
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
}

/// 返回（面板是否点亮, 亮度百分比）。
async fn read_backlight() -> Result<(bool, u8), String> {
    let bl_power = read_bl_power().await;
    let actual = read_u64(&format!("{BACKLIGHT_DIR}/actual_brightness")).await?;
    let max = read_u64(&format!("{BACKLIGHT_DIR}/max_brightness")).await?;
    if max == 0 {
        return Err("max_brightness 为 0".into());
    }
    let powered_on = panel_powered_on(bl_power, actual);
    let pct = (actual.saturating_mul(100) + max / 2) / max;
    Ok((powered_on, (pct.clamp(1, 100)) as u8))
}

async fn read_u64(path: &str) -> Result<u64, String> {
    tokio::fs::read_to_string(path)
        .await
        .map_err(|error| format!("读取 {path} 失败：{error}"))?
        .trim()
        .parse::<u64>()
        .map_err(|error| format!("解析 {path} 失败：{error}"))
}

async fn set_brightness(logind: &mut LogindClient, pct: u8) -> Result<(), String> {
    let max = read_u64(&format!("{BACKLIGHT_DIR}/max_brightness")).await?;
    let raw = ((u64::from(pct) * max + 50) / 100).clamp(1, max);

    if let Ok(()) = logind.set_brightness_raw(raw as u32).await {
        debug!(pct, raw, "通过 zbus logind 设置亮度");
        return Ok(());
    }

    let output = Command::new("brightnessctl")
        .args(["-d", BACKLIGHT, "set", &raw.to_string()])
        .output()
        .await
        .map_err(|error| format!("执行 brightnessctl 失败：{error}"))?;
    if output.status.success() {
        info!(pct, raw, "通过 brightnessctl 回退设置亮度");
        Ok(())
    } else {
        Err(format!(
            "logind 与 brightnessctl 都无法设置亮度：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

async fn active_seat_session_path() -> Option<String> {
    let listing = Command::new("loginctl")
        .args(["list-sessions", "--no-legend"])
        .output()
        .await
        .ok()?;
    if !listing.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&listing.stdout);
    for line in text.lines() {
        let Some(id) = line.split_whitespace().next() else {
            continue;
        };
        let Ok(show) = Command::new("loginctl")
            .args([
                "show-session",
                id,
                "-p",
                "Seat",
                "-p",
                "State",
                "-p",
                "Type",
            ])
            .output()
            .await
        else {
            continue;
        };
        let props = String::from_utf8_lossy(&show.stdout);
        if props.contains("Seat=seat0")
            && props.contains("State=active")
            && props.contains("Type=wayland")
        {
            // logind 对象路径把会话 id 字符串按字节转成十六进制：3 -> _33。
            let hex: String = id.bytes().map(|byte| format!("{byte:02x}")).collect();
            return Some(format!("/org/freedesktop/login1/session/_{hex}"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_power_state_detection() {
        // 正常点亮：bl_power=0 且 actual_brightness>0
        assert!(panel_powered_on(Some(0), 66240));
        // DPMS off：bl_power=4
        assert!(!panel_powered_on(Some(4), 66240));
        // 关屏后内核把 actual_brightness 读成 0
        assert!(!panel_powered_on(Some(0), 0));
        assert!(!panel_powered_on(Some(4), 0));
        // 内核没有 bl_power 时退回 actual_brightness 判定
        assert!(panel_powered_on(None, 1));
        assert!(!panel_powered_on(None, 0));
    }

    #[test]
    fn lux_curve_handles_edge_cases_and_monotonicity() {
        assert_eq!(lux_to_brightness_pct(0.0, 12, 100), 12);
        assert_eq!(lux_to_brightness_pct(-10.0, 12, 100), 12);
        assert_eq!(lux_to_brightness_pct(f64::NAN, 12, 100), 12);
        assert_eq!(lux_to_brightness_pct(f64::INFINITY, 12, 100), 12);

        let b10 = lux_to_brightness_pct(10.0, 12, 100);
        let b100 = lux_to_brightness_pct(100.0, 12, 100);
        let b1000 = lux_to_brightness_pct(1000.0, 12, 100);
        let b4000 = lux_to_brightness_pct(4000.0, 12, 100);
        let b10000 = lux_to_brightness_pct(10000.0, 12, 100);

        assert!(12 < b10);
        assert!(b10 < b100);
        assert!(b100 < b1000);
        assert!(b1000 < b4000);
        assert_eq!(b4000, 100);
        assert_eq!(b10000, 100);
    }

    #[test]
    fn lux_curve_respects_custom_bounds() {
        assert_eq!(lux_to_brightness_pct(0.0, 25, 80), 25);
        assert_eq!(lux_to_brightness_pct(5000.0, 25, 80), 80);
        assert_eq!(lux_to_brightness_pct(0.0, 0, 120), 1);
        assert_eq!(lux_to_brightness_pct(5000.0, 0, 120), 100);
    }
}

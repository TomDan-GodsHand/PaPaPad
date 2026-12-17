//! BrightnessAdapter：读取 /sys/class/backlight/intel_backlight，调光优先 logind，回退 brightnessctl。
//!
//! 写入前验证：Spike V6 证明从非 seat 会话调用 `/session/auto` 会失败，
//! 而 niri 会话内启动的进程属于 seat 会话；开发期用 SSH 启动时会走 brightnessctl 回退。

use std::time::Duration;

use async_channel::Sender;
use tokio::process::Command;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::protocol::AppEvent;

const BACKLIGHT: &str = "intel_backlight";
const POLL_INTERVAL: Duration = Duration::from_millis(500);

pub enum BrightnessCommand {
    Set(u8),
}

pub fn spawn(events: Sender<AppEvent>, mut commands: mpsc::Receiver<BrightnessCommand>) {
    tokio::spawn(async move {
        let mut last_sent: Option<u8> = None;
        let mut degraded = false;
        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;

        loop {
            tokio::select! {
                maybe_command = commands.recv() => {
                    match maybe_command {
                        Some(BrightnessCommand::Set(pct)) => {
                            if let Err(error) = set_brightness(pct.clamp(1, 100)).await {
                                warn!(%error, pct, "设置亮度失败");
                                let _ = events.send(AppEvent::CommandFailed {
                                    command: "SetBrightness",
                                    message: error,
                                }).await;
                            }
                        }
                        None => break,
                    }
                }
                _ = ticker.tick() => {
                    match read_brightness().await {
                        Ok(pct) => {
                            if degraded {
                                degraded = false;
                                let _ = events.send(AppEvent::SubsystemRecovered { module: "brightness" }).await;
                            }
                            if last_sent != Some(pct) {
                                let trigger_osd = last_sent.is_some();
                                last_sent = Some(pct);
                                if events.send(AppEvent::BrightnessChanged { pct, trigger_osd }).await.is_err() {
                                    break;
                                }
                            }
                        }
                        Err(error) => {
                            if !degraded {
                                degraded = true;
                                warn!(%error, "读取背光失败");
                                let _ = events.send(AppEvent::SubsystemDegraded {
                                    module: "brightness",
                                    reason: error,
                                }).await;
                            }
                        }
                    }
                }
            }
        }
        info!("BrightnessAdapter 停止");
    });
}

async fn read_brightness() -> Result<u8, String> {
    let actual = read_u64("/sys/class/backlight/intel_backlight/actual_brightness").await?;
    let max = read_u64("/sys/class/backlight/intel_backlight/max_brightness").await?;
    if max == 0 {
        return Err("max_brightness 为 0".into());
    }
    let pct = (actual.saturating_mul(100) + max / 2) / max;
    Ok((pct.clamp(1, 100)) as u8)
}

async fn read_u64(path: &str) -> Result<u64, String> {
    tokio::fs::read_to_string(path)
        .await
        .map_err(|error| format!("读取 {path} 失败：{error}"))?
        .trim()
        .parse::<u64>()
        .map_err(|error| format!("解析 {path} 失败：{error}"))
}

async fn set_brightness(pct: u8) -> Result<(), String> {
    let max = read_u64("/sys/class/backlight/intel_backlight/max_brightness").await?;
    let raw = ((u64::from(pct) * max + 50) / 100).clamp(1, max);

    // 通过 SSH 启动的进程不属于 seat 会话，/session/auto 会返回 "no seat"；
    // 找到当前 seat0 上的 active wayland 会话再调用 SetBrightness。
    let session_path = active_seat_session_path()
        .await
        .unwrap_or_else(|| "/org/freedesktop/login1/session/auto".to_string());
    let logind = Command::new("busctl")
        .args(["call", "org.freedesktop.login1"])
        .arg(&session_path)
        .args([
            "org.freedesktop.login1.Session",
            "SetBrightness",
            "ssu",
            "backlight",
            "intel_backlight",
        ])
        .arg(raw.to_string())
        .output()
        .await;
    if let Ok(output) = logind {
        if output.status.success() {
            info!(pct, raw, "通过 logind 设置亮度");
            return Ok(());
        }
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

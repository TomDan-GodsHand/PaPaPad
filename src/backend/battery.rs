//! PowerBatteryAdapter：sysfs 电量 + power-profiles-daemon（powerprofilesctl 轻量 CLI）。

use std::path::PathBuf;
use std::time::Duration;

use async_channel::Sender;
use tokio::process::Command;
use tracing::warn;

use crate::core::state::BatteryState;
use crate::protocol::AppEvent;

const POLL_INTERVAL: Duration = Duration::from_millis(2000);

pub async fn set_power_profile(profile: &str) -> Result<(), String> {
    let output = Command::new("powerprofilesctl")
        .arg("set")
        .arg(profile)
        .output()
        .await
        .map_err(|error| format!("执行 powerprofilesctl 失败：{error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "powerprofilesctl 返回错误：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

pub fn spawn(events: Sender<AppEvent>) {
    tokio::spawn(async move {
        let mut last: Option<BatteryState> = None;
        let mut degraded = false;
        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            match read_battery().await {
                Ok(state) => {
                    if degraded {
                        degraded = false;
                        let _ = events
                            .send(AppEvent::SubsystemRecovered { module: "battery" })
                            .await;
                    }
                    if last.as_ref() != Some(&state) {
                        last = Some(state.clone());
                        if events.send(AppEvent::BatteryUpdated(state)).await.is_err() {
                            break;
                        }
                    }
                }
                Err(error) => {
                    if !degraded {
                        degraded = true;
                        warn!(%error, "读取电池状态失败");
                        let _ = events
                            .send(AppEvent::SubsystemDegraded {
                                module: "battery",
                                reason: error,
                            })
                            .await;
                    }
                }
            }
        }
    });
}

fn battery_dir() -> Result<PathBuf, String> {
    let entries = std::fs::read_dir("/sys/class/power_supply")
        .map_err(|error| format!("读取 power_supply 失败：{error}"))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("BAT") {
            return Ok(entry.path());
        }
    }
    Err("未找到 BAT* 电池节点".into())
}

async fn read_battery() -> Result<BatteryState, String> {
    let dir = battery_dir()?;
    let pct_text = tokio::fs::read_to_string(dir.join("capacity"))
        .await
        .map_err(|error| format!("读取 capacity 失败：{error}"))?;
    let pct = pct_text
        .trim()
        .parse::<u8>()
        .map_err(|error| format!("解析 capacity 失败：{error}"))?;
    let status = tokio::fs::read_to_string(dir.join("status"))
        .await
        .map_err(|error| format!("读取 status 失败：{error}"))?
        .trim()
        .to_string();
    let charging = status == "Charging";

    let power_profile = match Command::new("powerprofilesctl").arg("get").output().await {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }
        _ => String::new(),
    };

    Ok(BatteryState {
        pct,
        charging,
        status,
        power_profile,
    })
}

//! PowerBatteryAdapter：sysfs 电量 + power-profiles-daemon（powerprofilesctl 轻量 CLI）。

use std::path::PathBuf;
use std::time::Duration;

use async_channel::Sender;
use tokio::process::Command;
use tracing::{info, warn};

use crate::core::state::BatteryState;
use crate::protocol::AppEvent;

const POLL_INTERVAL: Duration = Duration::from_millis(2000);
const LOW_BATTERY_THRESHOLD: u8 = 20;

fn desired_power_profile(charging: bool, pct: u8) -> &'static str {
    if charging {
        "performance"
    } else if pct < LOW_BATTERY_THRESHOLD {
        "power-saver"
    } else {
        "balanced"
    }
}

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
        let mut last_auto_profile: Option<&'static str> = None;
        let mut degraded = false;
        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            match read_battery().await {
                Ok(mut state) => {
                    if degraded {
                        degraded = false;
                        let _ = events
                            .send(AppEvent::SubsystemRecovered { module: "battery" })
                            .await;
                    }
                    let target = desired_power_profile(state.charging, state.pct);
                    if last_auto_profile != Some(target) {
                        last_auto_profile = Some(target);
                        if state.power_profile != target {
                            match set_power_profile(target).await {
                                Ok(()) => {
                                    info!(
                                        charging = state.charging,
                                        pct = state.pct,
                                        profile = target,
                                        "按电源状态自动切换电源档位"
                                    );
                                    state.power_profile = target.to_string();
                                }
                                Err(error) => {
                                    warn!(%error, profile = target, "自动切换电源档位失败");
                                }
                            }
                        }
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

fn external_power_online_in(root: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    entries.flatten().any(|entry| {
        if entry.file_name().to_string_lossy().starts_with("BAT") {
            return false;
        }
        std::fs::read_to_string(entry.path().join("online"))
            .map(|value| value.trim() == "1")
            .unwrap_or(false)
    })
}

/// 当前是否有外接电源在线（AC / USB 等非 BAT 节点的 `online == 1`）。
/// idle 线程与设置页据此在“通电/电池”两套空闲策略间切换。
pub(crate) fn external_power_online() -> bool {
    external_power_online_in(std::path::Path::new("/sys/class/power_supply"))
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
    // 满电或达到充电上限后，内核 status 常为 Full / Not charging；只要外接电源
    // 仍在线，就继续显示充电标识（不能只认 Charging）。
    let charging = status == "Charging" || external_power_online();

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_power_online_detects_non_battery_online_node() {
        let root = std::env::temp_dir().join(format!(
            "papapad-battery-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("BAT1")).unwrap();
        std::fs::create_dir_all(root.join("ADP1")).unwrap();
        std::fs::write(root.join("BAT1/online"), "1").unwrap();
        std::fs::write(root.join("ADP1/online"), "0").unwrap();
        assert!(!external_power_online_in(&root));

        std::fs::write(root.join("ADP1/online"), "1").unwrap();
        assert!(external_power_online_in(&root));
        assert!(!external_power_online_in(&root.join("missing")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn desired_power_profile_matches_charging_and_threshold() {
        assert_eq!(desired_power_profile(true, 5), "performance");
        assert_eq!(desired_power_profile(true, 98), "performance");
        assert_eq!(desired_power_profile(false, 100), "balanced");
        assert_eq!(desired_power_profile(false, 20), "balanced");
        assert_eq!(desired_power_profile(false, 19), "power-saver");
        assert_eq!(desired_power_profile(false, 0), "power-saver");
    }
}

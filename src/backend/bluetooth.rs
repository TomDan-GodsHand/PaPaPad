//! BluetoothAdapter（Phase 1）：bluetoothctl 轻量 CLI 读取开关与已连接设备数。

use std::time::Duration;

use async_channel::Sender;
use tokio::process::Command;
use tracing::warn;

use crate::core::state::BluetoothState;
use crate::protocol::AppEvent;

const POLL_INTERVAL: Duration = Duration::from_millis(3000);

pub fn spawn(events: Sender<AppEvent>) {
    tokio::spawn(async move {
        let mut last: Option<BluetoothState> = None;
        let mut degraded = false;
        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            match read_bluetooth().await {
                Ok(state) => {
                    if degraded {
                        degraded = false;
                        let _ = events
                            .send(AppEvent::SubsystemRecovered {
                                module: "bluetooth",
                            })
                            .await;
                    }
                    if last.as_ref() != Some(&state) {
                        last = Some(state.clone());
                        if events
                            .send(AppEvent::BluetoothUpdated(state))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
                Err(error) => {
                    if !degraded {
                        degraded = true;
                        warn!(%error, "读取蓝牙状态失败");
                        let _ = events
                            .send(AppEvent::SubsystemDegraded {
                                module: "bluetooth",
                                reason: error,
                            })
                            .await;
                    }
                }
            }
        }
    });
}

async fn bluetoothctl(args: &[&str]) -> Result<String, String> {
    let output = Command::new("bluetoothctl")
        .args(args)
        .output()
        .await
        .map_err(|error| format!("执行 bluetoothctl 失败：{error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        Err(format!(
            "bluetoothctl 返回错误：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

pub async fn set_bluetooth_enabled(enabled: bool) -> Result<(), String> {
    bluetoothctl(&["power", if enabled { "on" } else { "off" }])
        .await
        .map(|_| ())
}

async fn read_bluetooth() -> Result<BluetoothState, String> {
    let show = bluetoothctl(&["show"]).await?;
    let powered = show
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("Powered:")
                .map(|value| value.trim().eq_ignore_ascii_case("yes"))
        })
        .unwrap_or(false);

    let connected = bluetoothctl(&["devices", "Connected"]).await?;
    let connected_devices = connected
        .lines()
        .filter(|line| line.trim_start().starts_with("Device "))
        .count();

    Ok(BluetoothState {
        powered,
        connected_devices,
    })
}

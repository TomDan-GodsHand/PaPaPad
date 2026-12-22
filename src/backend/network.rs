//! NetworkAdapter（Phase 1）：用 nmcli 轻量 CLI 取 Wi-Fi 开关、当前 SSID 与信号强度。
//! Phase 3 的控制中心会在此基础上扩展扫描/连接与 zbus 直连。

use std::time::Duration;

use async_channel::Sender;
use tokio::process::Command;
use tracing::warn;

use crate::core::state::WifiState;
use crate::protocol::AppEvent;

const POLL_INTERVAL: Duration = Duration::from_millis(2500);

pub fn spawn(events: Sender<AppEvent>) {
    tokio::spawn(async move {
        let mut last: Option<WifiState> = None;
        let mut degraded = false;
        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            match read_wifi().await {
                Ok(state) => {
                    if degraded {
                        degraded = false;
                        let _ = events
                            .send(AppEvent::SubsystemRecovered { module: "network" })
                            .await;
                    }
                    if last.as_ref() != Some(&state) {
                        last = Some(state.clone());
                        if events.send(AppEvent::WifiUpdated(state)).await.is_err() {
                            break;
                        }
                    }
                }
                Err(error) => {
                    if !degraded {
                        degraded = true;
                        warn!(%error, "读取 Wi-Fi 状态失败");
                        let _ = events
                            .send(AppEvent::SubsystemDegraded {
                                module: "network",
                                reason: error,
                            })
                            .await;
                    }
                }
            }
        }
    });
}

async fn nmcli(args: &[&str]) -> Result<String, String> {
    let output = Command::new("nmcli")
        .args(args)
        .output()
        .await
        .map_err(|error| format!("执行 nmcli 失败：{error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        Err(format!(
            "nmcli 返回错误：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

pub async fn set_wifi_enabled(enabled: bool) -> Result<(), String> {
    nmcli(&["radio", "wifi", if enabled { "on" } else { "off" }])
        .await
        .map(|_| ())
}

async fn read_wifi() -> Result<WifiState, String> {
    let enabled = nmcli(&["-t", "radio", "wifi"]).await?.trim() == "enabled";

    let status = nmcli(&["-t", "-f", "TYPE,STATE,CONNECTION", "device", "status"]).await?;
    let mut connected_ssid = None;
    let mut wired_connected = false;
    for line in status.lines() {
        let mut parts = line.splitn(3, ':');
        let kind = parts.next().unwrap_or("");
        let state = parts.next().unwrap_or("");
        let connection = parts.next().unwrap_or("").trim();
        if kind == "ethernet" && state.starts_with("connected") {
            wired_connected = true;
        } else if kind == "wifi" && state.starts_with("connected") && !connection.is_empty() {
            connected_ssid = Some(connection.to_string());
        }
    }

    let mut signal_pct = 0u8;
    if let Some(ssid) = &connected_ssid {
        if let Ok(list) = nmcli(&[
            "-t",
            "-f",
            "IN-USE,SSID,SIGNAL",
            "device",
            "wifi",
            "list",
            "--rescan",
            "no",
        ])
        .await
        {
            for line in list.lines() {
                let fields: Vec<&str> = line.split(':').collect();
                if fields.len() >= 3 {
                    let list_ssid = fields[1].trim();
                    if list_ssid == ssid {
                        if let Ok(signal) = fields[2].trim().parse::<u8>() {
                            signal_pct = signal.max(signal_pct);
                        }
                    }
                }
            }
        }
    }

    Ok(WifiState {
        enabled,
        connected_ssid,
        signal_pct,
        wired_connected,
    })
}

//! AudioMprisAdapter：WirePlumber 主音量（wpctl 轻量 CLI）+ MPRIS2 媒体控制（playerctl）。
//!
//! 音量变化来自物理音量键/其他应用时，由轮询发现并触发灵动岛 OSD（trigger_osd）。

use std::time::Duration;

use async_channel::Sender;
use tokio::process::Command;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::core::state::{MprisAction, MprisTrackState};
use crate::protocol::AppEvent;

const AUDIO_POLL: Duration = Duration::from_millis(400);
const MPRIS_POLL: Duration = Duration::from_millis(1200);

pub enum AudioCommand {
    SetVolume(u8),
    AdjustVolume(i32),
    ToggleMute,
    Mpris(MprisAction),
}

pub fn spawn(events: Sender<AppEvent>, mut commands: mpsc::Receiver<AudioCommand>) {
    tokio::spawn(async move {
        let mut last_audio: Option<(u8, bool)> = None;
        let mut last_mpris: Option<Option<MprisTrackState>> = None;
        let mut degraded_audio = false;
        let mut audio_tick = tokio::time::interval(AUDIO_POLL);
        audio_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut mpris_tick = tokio::time::interval(MPRIS_POLL);
        mpris_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        audio_tick.tick().await;

        loop {
            tokio::select! {
                maybe_command = commands.recv() => {
                    let Some(command) = maybe_command else { break; };
                    let result = match command {
                        AudioCommand::SetVolume(pct) => {
                            let pct = pct.min(150);
                            run_wpctl(&["set-volume", "-l", "1.5", "@DEFAULT_AUDIO_SINK@", &format!("{pct}%")])
                                .await
                                .map(|_| ())
                                .map_err(|error| ("SetVolume", error))
                        }
                        AudioCommand::AdjustVolume(delta) => {
                            let current = last_audio.map(|(pct, _)| i32::from(pct)).unwrap_or(50);
                            let next = (current + delta).clamp(0, 150) as u8;
                            run_wpctl(&["set-volume", "-l", "1.5", "@DEFAULT_AUDIO_SINK@", &format!("{next}%")])
                                .await
                                .map(|_| ())
                                .map_err(|error| ("AdjustVolume", error))
                        }
                        AudioCommand::ToggleMute => {
                            run_wpctl(&["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
                                .await
                                .map(|_| ())
                                .map_err(|error| ("ToggleMute", error))
                        }
                        AudioCommand::Mpris(action) => {
                            let arg = match action {
                                MprisAction::PlayPause => "play-pause",
                                MprisAction::Next => "next",
                                MprisAction::Previous => "previous",
                            };
                            Command::new("playerctl").arg(arg).output().await
                                .map_err(|error| format!("执行 playerctl 失败：{error}"))
                                .and_then(|output| if output.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&output.stderr).trim().to_string()) })
                                .map_err(|error| ("MprisControl", error))
                        }
                    };
                    if let Err((command, error)) = result {
                        warn!(%error, command, "音频/媒体命令失败");
                        let _ = events.send(AppEvent::CommandFailed { command, message: error }).await;
                    }
                }
                _ = audio_tick.tick() => {
                    match read_volume().await {
                        Ok((pct, muted)) => {
                            if degraded_audio {
                                degraded_audio = false;
                                let _ = events.send(AppEvent::SubsystemRecovered { module: "audio" }).await;
                            }
                            if last_audio != Some((pct, muted)) {
                                let trigger_osd = last_audio.is_some();
                                last_audio = Some((pct, muted));
                                if events.send(AppEvent::AudioChanged { volume_pct: pct, muted, trigger_osd }).await.is_err() {
                                    break;
                                }
                            }
                        }
                        Err(error) => {
                            if !degraded_audio {
                                degraded_audio = true;
                                warn!(%error, "读取主音量失败");
                                let _ = events.send(AppEvent::SubsystemDegraded { module: "audio", reason: error }).await;
                            }
                        }
                    }
                }
                _ = mpris_tick.tick() => {
                    match read_mpris().await {
                        Ok(state) => {
                            if last_mpris.as_ref() != Some(&state) {
                                last_mpris = Some(state.clone());
                                if events.send(AppEvent::MprisUpdated(state)).await.is_err() {
                                    break;
                                }
                            }
                        }
                        Err(error) => warn!(%error, "读取 MPRIS 状态失败"),
                    }
                }
            }
        }
        info!("AudioMprisAdapter 停止");
    });
}

async fn run_wpctl(args: &[&str]) -> Result<String, String> {
    let output = Command::new("wpctl")
        .args(args)
        .output()
        .await
        .map_err(|error| format!("执行 wpctl 失败：{error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

async fn read_volume() -> Result<(u8, bool), String> {
    let output = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
        .await
        .map_err(|error| format!("执行 wpctl 失败：{error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut parts = text.split_whitespace();
    let _label = parts.next();
    let raw = parts
        .next()
        .ok_or_else(|| format!("无法解析音量输出：{text}"))?;
    let value: f32 = raw
        .parse()
        .map_err(|error| format!("解析音量失败：{error}"))?;
    let pct = (value * 100.0).round().clamp(0.0, 150.0) as u8;
    let muted = text.contains("[MUTED]");
    Ok((pct, muted))
}

async fn read_mpris() -> Result<Option<MprisTrackState>, String> {
    let status = Command::new("playerctl")
        .arg("status")
        .output()
        .await
        .map_err(|error| format!("执行 playerctl 失败：{error}"))?;
    if !status.status.success() {
        // 没有可用的 MPRIS 播放器时 playerctl 返回非零，这是正常状态。
        return Ok(None);
    }
    let status_text = String::from_utf8_lossy(&status.stdout).trim().to_string();
    let playing = match status_text.as_str() {
        "Playing" => true,
        "Paused" | "Stopped" => false,
        // playerctl 在没有播放器时仍可能以 0 退出并打印 "No players found"。
        _ => return Ok(None),
    };

    let metadata = Command::new("playerctl")
        .args([
            "metadata",
            "--format",
            "{{playerName}}\t{{title}}\t{{artist}}",
        ])
        .output()
        .await
        .map_err(|error| format!("执行 playerctl metadata 失败：{error}"))?;
    if !metadata.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&metadata.stdout);
    let line = text.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        return Ok(None);
    }
    let mut fields = line.split('\t');
    let player_name = fields.next().unwrap_or("").to_string();
    let title = fields.next().unwrap_or("").to_string();
    let artist = fields.next().unwrap_or("").to_string();
    if title.is_empty() && player_name.is_empty() {
        return Ok(None);
    }
    Ok(Some(MprisTrackState {
        player_name,
        title,
        artist,
        playing,
    }))
}

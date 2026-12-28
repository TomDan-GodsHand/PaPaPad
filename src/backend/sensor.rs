//! OrientationEngine：iio-sensor-proxy（zbus 持久 Claim 连接）+ niri 输出方向。
//!
//! 只有 `FormFactor::Tablet` 且未锁旋转时才 ClaimAccelerometer 并响应方向；
//! Desktop 释放传感器并按配置恢复 normal 横屏；状态由本模块持有并广播。

use std::time::Duration;

use async_channel::Sender;
use niri_ipc::Transform;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tracing::{info, warn};

use crate::backend::niri;
use crate::core::config::Config;
use crate::core::state::{FormFactor, ScreenOrientation};
use crate::protocol::AppEvent;

const OUTPUT_NAME: &str = "eDP-1";
const DEBOUNCE: Duration = Duration::from_millis(400);
const POLL_INTERVAL: Duration = Duration::from_millis(250);

pub enum SensorCommand {
    SetRotationLock { locked: bool },
}

pub fn spawn(
    events: Sender<AppEvent>,
    mut ff_rx: watch::Receiver<FormFactor>,
    mut commands: mpsc::Receiver<SensorCommand>,
    orientation_tx: watch::Sender<ScreenOrientation>,
    config: Config,
) {
    tokio::spawn(async move {
        let mut form = *ff_rx.borrow();
        let mut locked = false;
        let mut claimed = false;
        // Claim 必须绑定在一个**持续存活**的 D-Bus 连接上。此前用 `busctl call`
        // 每次新建连接，busctl 一退出 iio-sensor-proxy 就认为 client 消失并停止轮询，
        // 导致 orientation 永远停在初始值 normal。现在持有 Connection 直到释放。
        let mut connection: Option<zbus::Connection> = None;
        let mut orientation = ScreenOrientation::Normal;
        let mut pending: Option<(ScreenOrientation, Instant)> = None;
        let mut degraded = false;
        let mut next_claim_attempt = Instant::now();
        let restore_portrait_on_desktop = config.mode.desktop_restore_landscape;

        info!(?form, "OrientationEngine 已启动");

        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;

        loop {
            tokio::select! {
                changed = ff_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    form = *ff_rx.borrow();
                    info!(?form, "OrientationEngine 收到 FormFactor 变化");
                    if form == FormFactor::Desktop {
                        if claimed {
                            release_accelerometer(&connection).await;
                            claimed = false;
                            connection = None;
                        }
                        if restore_portrait_on_desktop && orientation != ScreenOrientation::Normal {
                            match niri::set_output_transform(OUTPUT_NAME, Transform::Normal).await {
                                Ok(()) => {
                                    orientation = ScreenOrientation::Normal;
                                    let _ = orientation_tx.send(orientation);
                                    pending = None;
                                    let _ = events.send(AppEvent::OrientationChanged {
                                        orientation,
                                        rotation_locked: locked,
                                        sensor_claimed: claimed,
                                    }).await;
                                    info!("桌面模式恢复横屏");
                                }
                                Err(error) => warn!(%error, "恢复横屏失败"),
                            }
                        }
                    }
                }
                maybe_command = commands.recv() => {
                    match maybe_command {
                        Some(SensorCommand::SetRotationLock { locked: next }) => {
                            locked = next;
                            if locked && claimed {
                                release_accelerometer(&connection).await;
                                claimed = false;
                                connection = None;
                            }
                            pending = None;
                            let _ = events.send(AppEvent::OrientationChanged {
                                orientation,
                                rotation_locked: locked,
                                sensor_claimed: claimed,
                            }).await;
                            info!(rotation_locked = locked, "旋转锁状态更新");
                        }
                        None => break,
                    }
                }
                _ = ticker.tick() => {
                    let want_claimed = form == FormFactor::Tablet && !locked;
                    if want_claimed != claimed && Instant::now() >= next_claim_attempt {
                        if want_claimed {
                            match claim_accelerometer().await {
                                Ok(new_connection) => {
                                    connection = Some(new_connection);
                                    claimed = true;
                                    info!("已 ClaimAccelerometer");
                                    if degraded {
                                        degraded = false;
                                        let _ = events.send(AppEvent::SubsystemRecovered { module: "sensor" }).await;
                                    }
                                }
                                Err(error) => {
                                    next_claim_attempt = Instant::now() + Duration::from_secs(2);
                                    warn!(%error, "ClaimAccelerometer 失败");
                                    if !degraded {
                                        degraded = true;
                                        let _ = events.send(AppEvent::SubsystemDegraded { module: "sensor", reason: error }).await;
                                    }
                                }
                            }
                        } else {
                            release_accelerometer(&connection).await;
                            claimed = false;
                            connection = None;
                        }
                    }

                    if claimed {
                        match read_orientation(connection.as_ref()).await {
                            Ok(Some(reading)) => {
                                if reading != orientation {
                                    match pending {
                                        Some((value, _)) if value == reading => {}
                                        _ => pending = Some((reading, Instant::now() + DEBOUNCE)),
                                    }
                                } else {
                                    pending = None;
                                }
                            }
                            Ok(None) => {
                                pending = None;
                            }
                            Err(error) => {
                                warn!(%error, "读取 AccelerometerOrientation 失败");
                                if !degraded {
                                    degraded = true;
                                    let _ = events.send(AppEvent::SubsystemDegraded { module: "sensor", reason: error }).await;
                                }
                            }
                        }

                        if let Some((reading, deadline)) = pending {
                            if Instant::now() >= deadline {
                                pending = None;
                                if reading != orientation {
                                    match niri::set_output_transform(OUTPUT_NAME, niri_transform(reading)).await {
                                        Ok(()) => {
                                            orientation = reading;
                                            let _ = orientation_tx.send(orientation);
                                            info!(?orientation, "niri 输出方向已更新");
                                            let _ = events.send(AppEvent::OrientationChanged {
                                                orientation,
                                                rotation_locked: locked,
                                                sensor_claimed: claimed,
                                            }).await;
                                        }
                                        Err(error) => warn!(%error, "设置 niri 输出方向失败"),
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    });
}

fn niri_transform(orientation: ScreenOrientation) -> Transform {
    match orientation {
        ScreenOrientation::Normal => Transform::Normal,
        ScreenOrientation::Rotate90 => Transform::_90,
        ScreenOrientation::Rotate180 => Transform::_180,
        ScreenOrientation::Rotate270 => Transform::_270,
    }
}

const SENSOR_SERVICE: &str = "net.hadess.SensorProxy";
const SENSOR_PATH: &str = "/net/hadess/SensorProxy";
const SENSOR_INTERFACE: &str = "net.hadess.SensorProxy";

async fn claim_accelerometer() -> Result<zbus::Connection, String> {
    let connection = zbus::Connection::system()
        .await
        .map_err(|error| format!("连接系统 D-Bus 失败：{error}"))?;
    connection
        .call_method(
            Some(SENSOR_SERVICE),
            SENSOR_PATH,
            Some(SENSOR_INTERFACE),
            "ClaimAccelerometer",
            &(),
        )
        .await
        .map_err(|error| format!("ClaimAccelerometer 失败：{error}"))?;
    Ok(connection)
}

async fn release_accelerometer(connection: &Option<zbus::Connection>) {
    let Some(connection) = connection else {
        return;
    };
    // 释放失败不影响主流程；连接随后丢弃，iio-sensor-proxy 也会按 client 消失处理。
    if let Err(error) = connection
        .call_method(
            Some(SENSOR_SERVICE),
            SENSOR_PATH,
            Some(SENSOR_INTERFACE),
            "ReleaseAccelerometer",
            &(),
        )
        .await
    {
        warn!(%error, "ReleaseAccelerometer 失败");
    }
}

async fn read_orientation(
    connection: Option<&zbus::Connection>,
) -> Result<Option<ScreenOrientation>, String> {
    let connection = connection.ok_or_else(|| "尚未持有加速计 D-Bus 连接".to_string())?;
    let proxy = zbus::Proxy::new(connection, SENSOR_SERVICE, SENSOR_PATH, SENSOR_INTERFACE)
        .await
        .map_err(|error| format!("创建传感器代理失败：{error}"))?;
    let raw: String = proxy
        .get_property("AccelerometerOrientation")
        .await
        .map_err(|error| format!("读取 AccelerometerOrientation 失败：{error}"))?;
    Ok(ScreenOrientation::from_iio(&raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orientation_maps_to_niri_transform() {
        assert_eq!(niri_transform(ScreenOrientation::Normal), Transform::Normal);
        assert_eq!(niri_transform(ScreenOrientation::Rotate90), Transform::_90);
        assert_eq!(
            niri_transform(ScreenOrientation::Rotate180),
            Transform::_180
        );
        assert_eq!(
            niri_transform(ScreenOrientation::Rotate270),
            Transform::_270
        );
    }
}

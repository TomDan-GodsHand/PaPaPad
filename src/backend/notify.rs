//! Phase 4：原生 `org.freedesktop.Notifications` 服务（zbus）。
//!
//! 目前实现最小可用集合：Notify / CloseNotification / GetCapabilities /
//! GetServerInformation，通知写入 AppEvent::NotificationPosted -> 历史列表 + 灵动岛横幅。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use async_channel::Sender;
use tracing::{info, warn};
use zbus::OwnedVariant;

use crate::core::state::NotificationEntry;
use crate::protocol::AppEvent;

struct Notifications {
    events: Sender<AppEvent>,
    next_id: AtomicU32,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    fn get_capabilities(&self) -> Vec<String> {
        vec!["body".to_string(), "body-markup".to_string()]
    }

    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        expire_timeout: i32,
    ) -> u32 {
        let _ = (app_icon, actions, hints, expire_timeout);
        let id = if replaces_id != 0 {
            replaces_id
        } else {
            self.next_id.fetch_add(1, Ordering::Relaxed).max(1)
        };
        info!(id, app_name = %app_name, summary = %summary, "收到 D-Bus 通知");
        let entry = NotificationEntry {
            id,
            app_name,
            summary,
            body,
            time: chrono::Local::now().format("%H:%M").to_string(),
        };
        let _ = self.events.try_send(AppEvent::NotificationPosted(entry));
        id
    }

    async fn close_notification(
        &self,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
        id: u32,
    ) {
        let _ = self.events.try_send(AppEvent::NotificationClosed { id });
        // freedesktop 规范：reason 3 = closed by CloseNotification call.
        let _ = Self::notification_closed(&emitter, id, 3).await;
    }

    fn get_server_information(&self) -> (String, String, String, String) {
        (
            "PaPaPad".to_string(),
            "PaPaPad".to_string(),
            "0.1.0".to_string(),
            "1.2".to_string(),
        )
    }

    /// org.freedesktop.Notifications.NotificationClosed(u32 id, u32 reason)
    #[zbus(signal)]
    async fn notification_closed(
        context: &zbus::object_server::SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;
}

pub fn spawn(events: Sender<AppEvent>) {
    tokio::spawn(async move {
        // mako 的 D-Bus activation 可能在 PaPaPad 启动/重启的空档被触发并抢走名称；
        // 既然已用 PaPaPad 的通知服务替代 mako，启动和重试前都清掉遗留 mako。
        stop_legacy_mako().await;
        loop {
            match register_service(events.clone()).await {
                Ok(_connection) => {
                    info!("通知服务已注册 org.freedesktop.Notifications");
                    // 只要连接还在就持续持有这个 well-known name；不会正常返回。
                    std::future::pending::<()>().await;
                }
                Err(error) => {
                    warn!(%error, "注册 org.freedesktop.Notifications 失败，2 秒后重试");
                    stop_legacy_mako().await;
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    });
}

async fn stop_legacy_mako() {
    let _ = tokio::process::Command::new("pkill")
        .arg("-x")
        .arg("mako")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await;
}

async fn register_service(events: Sender<AppEvent>) -> Result<zbus::Connection, String> {
    let service = Notifications {
        events,
        next_id: AtomicU32::new(1),
    };
    let connection = zbus::connection::Builder::session()
        .name("org.freedesktop.Notifications")
        .serve_at("/org/freedesktop/Notifications", service)
        .build()
        .await
        .map_err(|error| format!("建立 D-Bus 连接失败：{error}"))?;
    Ok(connection)
}

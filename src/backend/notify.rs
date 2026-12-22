//! Phase 4：原生 `org.freedesktop.Notifications` 服务（zbus）。
//!
//! 目前实现最小可用集合：Notify / CloseNotification / GetCapabilities /
//! GetServerInformation，通知写入 AppEvent::NotificationPosted -> 历史列表 + 灵动岛横幅。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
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

static CONNECTION: OnceLock<zbus::Connection> = OnceLock::new();
static ACTIVE: OnceLock<Mutex<HashMap<u32, u64>>> = OnceLock::new();
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn active() -> &'static Mutex<HashMap<u32, u64>> {
    ACTIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    fn get_capabilities(&self) -> Vec<String> {
        vec!["body".to_string(), "actions".to_string()]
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
        let desktop_entry = hints.get("desktop-entry").and_then(|v| match &**v {
            zbus::Variant::Str(s) if !s.as_str().trim().is_empty() => Some(s.as_str().to_string()),
            _ => None,
        });
        let has_default_action = actions
            .chunks(2)
            .any(|pair| pair.first().map(String::as_str) == Some("default"));
        // freedesktop 规范：replaces_id 必须指向仍活跃的通知，否则分配新 id。
        let id = if replaces_id != 0 && active().lock().unwrap().contains_key(&replaces_id) {
            replaces_id
        } else {
            self.next_id.fetch_add(1, Ordering::Relaxed).max(1)
        };
        let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        active().lock().unwrap().insert(id, token);
        info!(id, app_name = %app_name, summary = %summary, "收到 D-Bus 通知");
        let entry = NotificationEntry {
            id,
            app_name,
            app_icon,
            summary,
            body,
            time: chrono::Local::now().format("%H:%M").to_string(),
            desktop_entry,
            has_default_action,
        };
        let _ = self.events.try_send(AppEvent::NotificationPosted(entry));
        // expire_timeout: >0 表示毫秒后自动关闭（reason 1=expired）；0/-1 暂不自动关闭。
        if expire_timeout > 0 {
            let events = self.events.clone();
            let timeout_ms = (expire_timeout as u64).min(24 * 60 * 60 * 1000);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
                let still_active = {
                    let mut map = active().lock().unwrap();
                    if map.get(&id).copied() == Some(token) {
                        map.remove(&id);
                        true
                    } else {
                        false
                    }
                };
                if still_active {
                    let _ = events.try_send(AppEvent::NotificationClosed { id });
                    emit_closed(id, 1).await;
                }
            });
        }
        id
    }

    async fn close_notification(
        &self,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
        id: u32,
    ) {
        let _ = self.events.try_send(AppEvent::NotificationClosed { id });
        active().lock().unwrap().remove(&id);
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

    /// org.freedesktop.Notifications.ActionInvoked(u32 id, string action_key)
    #[zbus(signal)]
    async fn action_invoked(
        context: &zbus::object_server::SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

/// UI 侧（点击通知）触发默认动作：`ActionInvoked(id, "default")`。
pub async fn invoke_default_action(id: u32) {
    let Some(connection) = CONNECTION.get() else {
        return;
    };
    let Ok(interface) = connection
        .object_server()
        .interface::<_, Notifications>("/org/freedesktop/Notifications")
        .await
    else {
        return;
    };
    let emitter = interface.signal_emitter();
    if let Err(error) = Notifications::action_invoked(&emitter, id, "default").await {
        warn!(%error, id, "发送 ActionInvoked 信号失败");
    }
}

/// UI 侧（× 按钮）关闭：reason 2 = dismissed by user；清掉活跃表并发信号。
pub async fn notify_closed(id: u32, reason: u32) {
    active().lock().unwrap().remove(&id);
    emit_closed(id, reason).await;
}

/// 清空全部：返回被清掉的活跃 id（后台随后发 AppEvent::NotificationClosed），并逐个发信号。
pub async fn clear_all(reason: u32) -> Vec<u32> {
    let ids = {
        let mut map = active().lock().unwrap();
        let ids = map.keys().copied().collect::<Vec<_>>();
        map.clear();
        ids
    };
    for &id in &ids {
        emit_closed(id, reason).await;
    }
    ids
}

async fn emit_closed(id: u32, reason: u32) {
    let Some(connection) = CONNECTION.get() else {
        return;
    };
    let Ok(interface) = connection
        .object_server()
        .interface::<_, Notifications>("/org/freedesktop/Notifications")
        .await
    else {
        return;
    };
    let emitter = interface.signal_emitter();
    if let Err(error) = Notifications::notification_closed(&emitter, id, reason).await {
        warn!(%error, id, reason, "发送 NotificationClosed 信号失败");
    }
}

pub fn spawn(events: Sender<AppEvent>) {
    tokio::spawn(async move {
        // mako 的 D-Bus activation 可能在 PaPaPad 启动/重启的空档被触发并抢走名称；
        // 既然已用 PaPaPad 的通知服务替代 mako，启动和重试前都清掉遗留 mako。
        stop_legacy_mako().await;
        loop {
            match register_service(events.clone()).await {
                Ok(connection) => {
                    let _ = CONNECTION.set(connection.clone());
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

//! 系统托盘服务：原生 `org.kde.StatusNotifierWatcher` + `StatusNotifierItem` 客户端（zbus）。
//!
//! - 在会话总线上注册 `org.kde.StatusNotifierWatcher`（`/StatusNotifierWatcher`）
//!   以及 `org.kde.StatusNotifierHost-<pid>`，让 fcitx5、Electron/Qt 等应用主动注册托盘项。
//! - 异步读取每个托盘项属性与图标（ARGB32 转换 RGBA8），订阅 `NewIcon` / `NewTitle` / `NewStatus` 等信号。
//! - 监听 `org.freedesktop.DBus` 的 `NameOwnerChanged`，在应用退出时自动清理对应托盘项。
//! - 所有 D-Bus 错误都优雅降级并记日志，严禁 panic / unwrap 外部输入。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_channel::Sender;
use futures_util::StreamExt;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use zbus::OwnedObjectPath;

use crate::core::state::{TrayItem, TrayMenuEntry};
use crate::protocol::AppEvent;

const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const SNI_INTERFACE: &str = "org.kde.StatusNotifierItem";
const DBUSMENU_INTERFACE: &str = "com.canonical.dbusmenu";
const DEFAULT_ITEM_PATH: &str = "/StatusNotifierItem";

#[derive(Debug, Clone)]
pub enum TrayCommand {
    Activate {
        bus_name: String,
        object_path: String,
        x: i32,
        y: i32,
    },
    ContextMenu {
        bus_name: String,
        object_path: String,
        x: i32,
        y: i32,
    },
    FetchMenu {
        key: String,
        bus_name: String,
        menu_path: String,
    },
    MenuClick {
        bus_name: String,
        menu_path: String,
        item_id: i32,
    },
}

enum ManagerEvent {
    ItemRegistered {
        key: String,
        bus_name: String,
        object_path: String,
    },
    RefreshItem {
        key: String,
    },
    OwnerVanished {
        name: String,
    },
}

#[derive(Clone)]
struct RegisteredEntry {
    bus_name: String,
    object_path: String,
    owner_unique_name: Option<String>,
    item: Option<TrayItem>,
}

type Registry = Arc<Mutex<BTreeMap<String, RegisteredEntry>>>;
type Hosts = Arc<Mutex<BTreeSet<String>>>;

struct StatusNotifierWatcher {
    registry: Registry,
    hosts: Hosts,
    manager_tx: mpsc::UnboundedSender<ManagerEvent>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl StatusNotifierWatcher {
    async fn register_status_notifier_item(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
        service: String,
    ) {
        let sender = header.sender().map(|name| name.as_str());
        let Some((bus_name, object_path)) = parse_sni_service(&service, sender) else {
            warn!(service = %service, ?sender, "忽略无法解析的 StatusNotifierItem 注册");
            return;
        };
        let key = format!("{bus_name}{object_path}");
        {
            let mut map = self
                .registry
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.entry(key.clone())
                .and_modify(|entry| {
                    entry.bus_name = bus_name.clone();
                    entry.object_path = object_path.clone();
                })
                .or_insert_with(|| RegisteredEntry {
                    bus_name: bus_name.clone(),
                    object_path: object_path.clone(),
                    owner_unique_name: bus_name.starts_with(':').then(|| bus_name.clone()),
                    item: None,
                });
        }
        info!(key = %key, bus_name = %bus_name, object_path = %object_path, "托盘项已注册");
        if let Err(error) = Self::status_notifier_item_registered(&emitter, &key).await {
            warn!(%error, key = %key, "发送 StatusNotifierItemRegistered 信号失败");
        }
        let _ = self.manager_tx.send(ManagerEvent::ItemRegistered {
            key,
            bus_name,
            object_path,
        });
    }

    async fn register_status_notifier_host(
        &self,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
        service: String,
    ) {
        {
            let mut hosts = self
                .hosts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            hosts.insert(service.clone());
        }
        info!(service = %service, "StatusNotifierHost 已注册");
        if let Err(error) = Self::status_notifier_host_registered(&emitter).await {
            warn!(%error, "发送 StatusNotifierHostRegistered 信号失败");
        }
    }

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        context: &zbus::object_server::SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        context: &zbus::object_server::SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(
        context: &zbus::object_server::SignalEmitter<'_>,
    ) -> zbus::Result<()>;
}

pub fn spawn(events: Sender<AppEvent>, mut commands: mpsc::Receiver<TrayCommand>) {
    tokio::spawn(async move {
        let mut retry_delay = Duration::from_secs(2);
        loop {
            match run_service(events.clone(), &mut commands).await {
                Ok(()) => break,
                Err(error) => {
                    warn!(%error, delay_secs = retry_delay.as_secs(), "系统托盘服务异常，稍后重试");
                    tokio::time::sleep(retry_delay).await;
                    retry_delay = (retry_delay * 2).min(Duration::from_secs(10));
                }
            }
        }
    });
}

async fn run_service(
    events: Sender<AppEvent>,
    commands: &mut mpsc::Receiver<TrayCommand>,
) -> Result<(), String> {
    let registry: Registry = Arc::new(Mutex::new(BTreeMap::new()));
    let hosts: Hosts = Arc::new(Mutex::new(BTreeSet::new()));
    let (manager_tx, mut manager_rx) = mpsc::unbounded_channel();

    let watcher = StatusNotifierWatcher {
        registry: Arc::clone(&registry),
        hosts: Arc::clone(&hosts),
        manager_tx: manager_tx.clone(),
    };

    let connection = zbus::connection::Builder::session()
        .name(WATCHER_NAME)
        .serve_at(WATCHER_PATH, watcher)
        .build()
        .await
        .map_err(|error| format!("注册 {WATCHER_NAME} 失败：{error}"))?;

    let host_name = format!("org.kde.StatusNotifierHost-{}", std::process::id());
    if let Err(error) = connection.request_name(host_name.as_str()).await {
        warn!(%error, host_name = %host_name, "注册 StatusNotifierHost 名称失败（忽略）");
    } else {
        hosts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(host_name.clone());
    }

    info!("系统托盘服务已注册 {WATCHER_NAME}（host={host_name}）");

    // 监听 NameOwnerChanged，在托盘应用退出时清理对应条目。
    let owner_conn = connection.clone();
    let owner_tx = manager_tx.clone();
    let owner_task = tokio::spawn(async move {
        let Ok(dbus_proxy) = zbus::Proxy::new(
            &owner_conn,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )
        .await
        else {
            warn!("创建 org.freedesktop.DBus 代理失败，无法监听托盘项退出");
            return;
        };
        let Ok(mut stream) = dbus_proxy.receive_signal("NameOwnerChanged").await else {
            warn!("订阅 NameOwnerChanged 信号失败");
            return;
        };
        while let Some(msg) = stream.next().await {
            if let Ok((name, _old_owner, new_owner)) =
                msg.body().deserialize::<(String, String, String)>()
            {
                if new_owner.is_empty() {
                    let _ = owner_tx.send(ManagerEvent::OwnerVanished { name });
                }
            }
        }
    });

    let mut signal_tasks: BTreeMap<String, JoinHandle<()>> = BTreeMap::new();

    loop {
        tokio::select! {
            maybe_event = manager_rx.recv() => {
                let Some(event) = maybe_event else {
                    break;
                };
                match event {
                    ManagerEvent::ItemRegistered { key, bus_name, object_path } => {
                        if let Some(old_task) = signal_tasks.remove(&key) {
                            old_task.abort();
                        }
                        if !bus_name.starts_with(':') {
                            if let Some(owner) = get_name_owner(&connection, &bus_name).await {
                                let mut map = registry.lock().unwrap_or_else(|p| p.into_inner());
                                if let Some(entry) = map.get_mut(&key) {
                                    entry.owner_unique_name = Some(owner);
                                }
                            }
                        }
                        let conn_sig = connection.clone();
                        let tx_sig = manager_tx.clone();
                        let key_sig = key.clone();
                        let bus_sig = bus_name.clone();
                        let path_sig = object_path.clone();
                        let task = tokio::spawn(async move {
                            watch_item_signals(conn_sig, key_sig, bus_sig, path_sig, tx_sig).await;
                        });
                        signal_tasks.insert(key.clone(), task);

                        refresh_and_broadcast(&connection, &registry, &events, &key).await;
                    }
                    ManagerEvent::RefreshItem { key } => {
                        refresh_and_broadcast(&connection, &registry, &events, &key).await;
                    }
                    ManagerEvent::OwnerVanished { name } => {
                        let removed_keys = {
                            let mut map = registry.lock().unwrap_or_else(|p| p.into_inner());
                            let keys: Vec<String> = map
                                .iter()
                                .filter(|(_, entry)| {
                                    entry.bus_name == name
                                        || entry.owner_unique_name.as_deref() == Some(name.as_str())
                                })
                                .map(|(key, _)| key.clone())
                                .collect();
                            for key in &keys {
                                map.remove(key);
                            }
                            keys
                        };
                        if !removed_keys.is_empty() {
                            for key in &removed_keys {
                                if let Some(task) = signal_tasks.remove(key) {
                                    task.abort();
                                }
                                info!(key = %key, owner = %name, "托盘项所属进程已退出，移除");
                                emit_unregistered(&connection, key).await;
                            }
                            broadcast_items(&registry, &events).await;
                        }
                    }
                }
            }
            maybe_cmd = commands.recv() => {
                let Some(cmd) = maybe_cmd else {
                    break;
                };
                match cmd {
                    TrayCommand::Activate { bus_name, object_path, x, y } => {
                        let conn = connection.clone();
                        tokio::spawn(async move {
                            call_activate(&conn, &bus_name, &object_path, x, y).await;
                        });
                    }
                    TrayCommand::ContextMenu { bus_name, object_path, x, y } => {
                        let conn = connection.clone();
                        tokio::spawn(async move {
                            call_context_menu(&conn, &bus_name, &object_path, x, y).await;
                        });
                    }
                    TrayCommand::FetchMenu {
                        key,
                        bus_name,
                        menu_path,
                    } => {
                        let conn = connection.clone();
                        let events = events.clone();
                        tokio::spawn(async move {
                            match fetch_dbusmenu(&conn, &bus_name, &menu_path).await {
                                Ok(items) => {
                                    info!(key = %key, count = items.len(), "已加载 dbusmenu 托盘菜单");
                                    let _ = events
                                        .send(AppEvent::TrayMenuLoaded {
                                            key,
                                            bus_name,
                                            menu_path,
                                            items,
                                        })
                                        .await;
                                }
                                Err(error) => {
                                    warn!(%error, bus_name, menu_path, "读取 dbusmenu 菜单失败");
                                }
                            }
                        });
                    }
                    TrayCommand::MenuClick {
                        bus_name,
                        menu_path,
                        item_id,
                    } => {
                        let conn = connection.clone();
                        tokio::spawn(async move {
                            click_dbusmenu(&conn, &bus_name, &menu_path, item_id).await;
                        });
                    }
                }
            }
        }
    }

    owner_task.abort();
    for (_, task) in signal_tasks {
        task.abort();
    }
    Ok(())
}

async fn watch_item_signals(
    connection: zbus::Connection,
    key: String,
    bus_name: String,
    object_path: String,
    manager_tx: mpsc::UnboundedSender<ManagerEvent>,
) {
    let Ok(proxy) =
        zbus::Proxy::new(&connection, bus_name.as_str(), object_path.as_str(), SNI_INTERFACE).await
    else {
        return;
    };
    let Ok(mut stream) = proxy.receive_all_signals().await else {
        return;
    };
    while let Some(msg) = stream.next().await {
        let header = msg.header();
        let member = header.member().map(|m| m.as_str());
        if matches!(
            member,
            Some("NewIcon" | "NewTitle" | "NewStatus" | "NewAttentionIcon" | "NewOverlayIcon")
        ) {
            debug!(key = %key, ?member, "收到托盘项属性更新信号");
            let _ = manager_tx.send(ManagerEvent::RefreshItem { key: key.clone() });
        }
    }
}

async fn refresh_and_broadcast(
    connection: &zbus::Connection,
    registry: &Registry,
    events: &Sender<AppEvent>,
    key: &str,
) {
    let target = {
        let map = registry.lock().unwrap_or_else(|p| p.into_inner());
        map.get(key)
            .map(|entry| (entry.bus_name.clone(), entry.object_path.clone()))
    };
    let Some((bus_name, object_path)) = target else {
        return;
    };
    match fetch_tray_item(connection, key, &bus_name, &object_path).await {
        Ok(item) => {
            let mut map = registry.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(entry) = map.get_mut(key) {
                entry.item = Some(item);
            }
        }
        Err(error) => {
            warn!(key = %key, %error, "读取托盘项属性失败");
        }
    }
    broadcast_items(registry, events).await;
}

async fn broadcast_items(registry: &Registry, events: &Sender<AppEvent>) {
    let mut items: Vec<TrayItem> = {
        let map = registry.lock().unwrap_or_else(|p| p.into_inner());
        map.values()
            .filter_map(|entry| entry.item.clone())
            .collect()
    };
    items.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.key.cmp(&b.key)));
    let _ = events.send(AppEvent::TrayItemsChanged(items)).await;
}

async fn emit_unregistered(connection: &zbus::Connection, key: &str) {
    let Ok(interface) = connection
        .object_server()
        .interface::<_, StatusNotifierWatcher>(WATCHER_PATH)
        .await
    else {
        return;
    };
    let emitter = interface.signal_emitter();
    if let Err(error) = StatusNotifierWatcher::status_notifier_item_unregistered(&emitter, key).await {
        warn!(%error, key = %key, "发送 StatusNotifierItemUnregistered 信号失败");
    }
}

async fn get_name_owner(connection: &zbus::Connection, name: &str) -> Option<String> {
    let reply = connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(name,),
        )
        .await
        .ok()?;
    reply.body().deserialize::<String>().ok()
}

async fn fetch_tray_item(
    connection: &zbus::Connection,
    key: &str,
    bus_name: &str,
    object_path: &str,
) -> Result<TrayItem, String> {
    let proxy = zbus::Proxy::new(connection, bus_name, object_path, SNI_INTERFACE)
        .await
        .map_err(|error| format!("创建 SNI 代理失败：{error}"))?;

    let id: String = proxy.get_property("Id").await.unwrap_or_default();
    let title: String = proxy.get_property("Title").await.unwrap_or_default();
    let status: String = proxy
        .get_property("Status")
        .await
        .unwrap_or_else(|_| "Active".to_string());
    let mut icon_name: String = proxy.get_property("IconName").await.unwrap_or_default();
    let icon_theme_path: String = proxy.get_property("IconThemePath").await.unwrap_or_default();
    let mut raw_pixmaps: Vec<(i32, i32, Vec<u8>)> =
        proxy.get_property("IconPixmap").await.unwrap_or_default();

    if status == "NeedsAttention" {
        let attention_icon: String = proxy
            .get_property("AttentionIconName")
            .await
            .unwrap_or_default();
        if !attention_icon.is_empty() {
            icon_name = attention_icon;
        }
        let attention_pixmaps: Vec<(i32, i32, Vec<u8>)> = proxy
            .get_property("AttentionIconPixmap")
            .await
            .unwrap_or_default();
        if !attention_pixmaps.is_empty() {
            raw_pixmaps = attention_pixmaps;
        }
    }

    let menu_path: Option<String> = proxy
        .get_property::<OwnedObjectPath>("Menu")
        .await
        .ok()
        .map(|path| path.to_string())
        .filter(|path| !path.is_empty() && path != "/");

    let icon_pixmap = select_best_pixmap(&raw_pixmaps)
        .and_then(|(w, h, data)| argb32_to_rgba8(*w, *h, data).map(|rgba| (*w, *h, rgba)));

    let resolved_title = if !title.trim().is_empty() {
        title
    } else if !id.trim().is_empty() {
        id.clone()
    } else {
        bus_name.to_string()
    };

    Ok(TrayItem {
        key: key.to_string(),
        bus_name: bus_name.to_string(),
        object_path: object_path.to_string(),
        id,
        title: resolved_title,
        status,
        icon_name,
        icon_theme_path,
        icon_pixmap,
        menu_path,
    })
}

async fn call_activate(connection: &zbus::Connection, bus_name: &str, object_path: &str, x: i32, y: i32) {
    let result = connection
        .call_method(Some(bus_name), object_path, Some(SNI_INTERFACE), "Activate", &(x, y))
        .await;
    if let Err(error) = result {
        debug!(%error, bus_name, object_path, "SNI Activate 失败，回退尝试 ContextMenu");
        let _ = connection
            .call_method(
                Some(bus_name),
                object_path,
                Some(SNI_INTERFACE),
                "ContextMenu",
                &(x, y),
            )
            .await;
    }
}

async fn call_context_menu(
    connection: &zbus::Connection,
    bus_name: &str,
    object_path: &str,
    x: i32,
    y: i32,
) {
    let result = connection
        .call_method(
            Some(bus_name),
            object_path,
            Some(SNI_INTERFACE),
            "ContextMenu",
            &(x, y),
        )
        .await;
    if let Err(error) = result {
        debug!(%error, bus_name, object_path, "SNI ContextMenu 失败，回退尝试 SecondaryActivate");
        let _ = connection
            .call_method(
                Some(bus_name),
                object_path,
                Some(SNI_INTERFACE),
                "SecondaryActivate",
                &(x, y),
            )
            .await;
    }
}

type DbusMenuLayout = (
    i32,
    std::collections::HashMap<String, zbus::OwnedVariant>,
    Vec<zbus::OwnedVariant>,
);

async fn fetch_dbusmenu(
    connection: &zbus::Connection,
    bus_name: &str,
    menu_path: &str,
) -> Result<Vec<TrayMenuEntry>, String> {
    let _ = connection
        .call_method(
            Some(bus_name),
            menu_path,
            Some(DBUSMENU_INTERFACE),
            "AboutToShow",
            &(0i32,),
        )
        .await;

    let reply = connection
        .call_method(
            Some(bus_name),
            menu_path,
            Some(DBUSMENU_INTERFACE),
            "GetLayout",
            &(0i32, 3i32, Vec::<String>::new()),
        )
        .await
        .map_err(|error| format!("调用 GetLayout 失败：{error}"))?;

    let (_revision, (root_id, root_props, root_children)): (u32, DbusMenuLayout) = reply
        .body()
        .deserialize()
        .map_err(|error| format!("反序列化 GetLayout 返回失败：{error}"))?;

    let Some(entry) = parse_dbusmenu_parts(root_id, &root_props, &root_children) else {
        return Ok(Vec::new());
    };
    Ok(entry.children)
}

fn parse_dbusmenu_parts(
    id: i32,
    props: &std::collections::HashMap<String, zbus::OwnedVariant>,
    children_raw: &[zbus::OwnedVariant],
) -> Option<TrayMenuEntry> {
    use zbus::Variant;
    let mut label = String::new();
    let mut enabled = true;
    let mut visible = true;
    let mut is_separator = false;
    let mut toggle_type = String::new();
    let mut toggle_state = -1i32;

    if let Some(v) = props.get("visible") {
        if let Variant::Bool(b) = &**v {
            visible = *b;
        }
    }
    if let Some(v) = props.get("enabled") {
        if let Variant::Bool(b) = &**v {
            enabled = *b;
        }
    }
    if let Some(v) = props.get("type") {
        if let Variant::Str(s) = &**v {
            if s.as_str() == "separator" {
                is_separator = true;
            }
        }
    }
    if let Some(v) = props.get("label") {
        if let Variant::Str(s) = &**v {
            label = strip_mnemonic(s.as_str());
        }
    }
    if let Some(v) = props.get("toggle-type") {
        if let Variant::Str(s) = &**v {
            toggle_type = s.to_string();
        }
    }
    if let Some(v) = props.get("toggle-state") {
        if let Variant::I32(n) = &**v {
            toggle_state = *n;
        }
    }

    if !visible {
        return None;
    }

    let mut children = Vec::new();
    for child_val in children_raw {
        let inner: &Variant<'_> = child_val;
        if let Some(child_entry) = parse_dbusmenu_node(inner) {
            children.push(child_entry);
        }
    }

    Some(TrayMenuEntry {
        id,
        label,
        enabled,
        is_separator,
        toggle_type,
        toggle_state,
        children,
    })
}

fn parse_dbusmenu_node(value: &zbus::Variant<'_>) -> Option<TrayMenuEntry> {
    use zbus::Variant;
    let inner = match value {
        Variant::Variant(boxed) => boxed.as_ref(),
        other => other,
    };
    let Variant::Structure(structure) = inner else {
        return None;
    };
    let fields = structure.fields();
    if fields.len() < 3 {
        return None;
    }
    let id = match &fields[0] {
        Variant::I32(v) => *v,
        Variant::U32(v) => *v as i32,
        _ => return None,
    };

    let mut label = String::new();
    let mut enabled = true;
    let mut visible = true;
    let mut is_separator = false;
    let mut toggle_type = String::new();
    let mut toggle_state = -1i32;

    if let Variant::Dict(dict) = &fields[1] {
        if let Ok(Some(v)) = dict.get::<_, bool>(&"visible") {
            visible = v;
        }
        if let Ok(Some(v)) = dict.get::<_, bool>(&"enabled") {
            enabled = v;
        }
        if let Ok(Some(v)) = dict.get::<_, &str>(&"type") {
            if v == "separator" {
                is_separator = true;
            }
        }
        if let Ok(Some(v)) = dict.get::<_, &str>(&"label") {
            label = strip_mnemonic(v);
        }
        if let Ok(Some(v)) = dict.get::<_, &str>(&"toggle-type") {
            toggle_type = v.to_string();
        }
        if let Ok(Some(v)) = dict.get::<_, i32>(&"toggle-state") {
            toggle_state = v;
        }
    }

    if !visible {
        return None;
    }

    let mut children = Vec::new();
    if let Variant::Array(arr) = &fields[2] {
        for child_val in arr.iter() {
            if let Some(child_entry) = parse_dbusmenu_node(child_val) {
                children.push(child_entry);
            }
        }
    }

    Some(TrayMenuEntry {
        id,
        label,
        enabled,
        is_separator,
        toggle_type,
        toggle_state,
        children,
    })
}

fn strip_mnemonic(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '_' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

async fn click_dbusmenu(
    connection: &zbus::Connection,
    bus_name: &str,
    menu_path: &str,
    item_id: i32,
) {
    let payload = zbus::Variant::I32(0);
    let result = connection
        .call_method(
            Some(bus_name),
            menu_path,
            Some(DBUSMENU_INTERFACE),
            "Event",
            &(item_id, "clicked", payload, 0u32),
        )
        .await;
    if let Err(error) = result {
        warn!(%error, bus_name, menu_path, item_id, "调用 dbusmenu Event(clicked) 失败");
    }
}

/// 解析 SNI 注册参数：
/// - `"/StatusNotifierItem"` → `(sender, "/StatusNotifierItem")`
/// - `":1.42"` 或 `"org.example.App"` → `(service, "/StatusNotifierItem")`
/// - `"org.example.App/Custom/Path"` → `("org.example.App", "/Custom/Path")`
fn parse_sni_service(service: &str, sender: Option<&str>) -> Option<(String, String)> {
    let trimmed = service.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('/') {
        let bus_name = sender?.trim();
        if bus_name.is_empty() {
            return None;
        }
        return Some((bus_name.to_string(), trimmed.to_string()));
    }
    if let Some((bus, path)) = trimmed.split_once('/') {
        if bus.is_empty() {
            return None;
        }
        return Some((bus.to_string(), format!("/{path}")));
    }
    Some((trimmed.to_string(), DEFAULT_ITEM_PATH.to_string()))
}

/// 优先选择宽度 >= 16 的最小图标，否则选择最大图标。
fn select_best_pixmap(pixmaps: &[(i32, i32, Vec<u8>)]) -> Option<&(i32, i32, Vec<u8>)> {
    let valid: Vec<&(i32, i32, Vec<u8>)> = pixmaps
        .iter()
        .filter(|(w, h, data)| {
            *w > 0
                && *h > 0
                && (*w as usize)
                    .checked_mul(*h as usize)
                    .and_then(|pixels| pixels.checked_mul(4))
                    == Some(data.len())
        })
        .collect();
    if valid.is_empty() {
        return None;
    }
    if let Some(best) = valid.iter().filter(|(w, _, _)| *w >= 16).min_by_key(|(w, _, _)| *w) {
        return Some(*best);
    }
    valid.into_iter().max_by_key(|(w, _, _)| *w)
}

/// 把 SNI 规范的大端 ARGB32 `[A, R, G, B]` 转换为 GTK `R8g8b8a8` `[R, G, B, A]`。
fn argb32_to_rgba8(width: i32, height: i32, argb: &[u8]) -> Option<Vec<u8>> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let expected = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    if argb.len() != expected {
        return None;
    }
    let mut rgba = Vec::with_capacity(expected);
    for chunk in argb.chunks_exact(4) {
        rgba.push(chunk[1]); // R
        rgba.push(chunk[2]); // G
        rgba.push(chunk[3]); // B
        rgba.push(chunk[0]); // A
    }
    Some(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_sni_service_handles_all_formats() {
        assert_eq!(
            parse_sni_service("/StatusNotifierItem", Some(":1.42")),
            Some((":1.42".into(), "/StatusNotifierItem".into()))
        );
        assert_eq!(
            parse_sni_service("/org/ayatana/NotificationItem/foo", Some(":1.9")),
            Some((":1.9".into(), "/org/ayatana/NotificationItem/foo".into()))
        );
        assert_eq!(
            parse_sni_service(":1.42", Some(":1.42")),
            Some((":1.42".into(), "/StatusNotifierItem".into()))
        );
        assert_eq!(
            parse_sni_service("org.kde.SNI/Custom/Path", None),
            Some(("org.kde.SNI".into(), "/Custom/Path".into()))
        );
        assert_eq!(parse_sni_service("/StatusNotifierItem", None), None);
        assert_eq!(parse_sni_service("   ", Some(":1.1")), None);
    }

    #[test]
    fn argb32_to_rgba8_converts_and_validates() {
        let argb = [0x80, 0x11, 0x22, 0x33, 0xFF, 0xAA, 0xBB, 0xCC];
        assert_eq!(
            argb32_to_rgba8(2, 1, &argb),
            Some(vec![0x11, 0x22, 0x33, 0x80, 0xAA, 0xBB, 0xCC, 0xFF])
        );
        assert_eq!(argb32_to_rgba8(0, 1, &[]), None);
        assert_eq!(argb32_to_rgba8(2, 2, &argb), None);
    }

    #[test]
    fn select_best_pixmap_prefers_smallest_at_least_16() {
        let p8 = (8, 8, vec![0; 8 * 8 * 4]);
        let p16 = (16, 16, vec![0; 16 * 16 * 4]);
        let p32 = (32, 32, vec![0; 32 * 32 * 4]);
        let bad = (16, 16, vec![0; 4]);
        let list = vec![bad, p32.clone(), p8.clone(), p16.clone()];
        assert_eq!(select_best_pixmap(&list).map(|p| p.0), Some(16));

        let small_only = vec![p8, (12, 12, vec![0; 12 * 12 * 4])];
        assert_eq!(select_best_pixmap(&small_only).map(|p| p.0), Some(12));
        assert!(select_best_pixmap(&[]).is_none());
    }

    #[test]
    fn strip_mnemonic_cleans_underscores() {
        assert_eq!(strip_mnemonic("关闭蓝牙 (_O)"), "关闭蓝牙 (O)");
        assert_eq!(strip_mnemonic("Foo__Bar"), "Foo_Bar");
        assert_eq!(strip_mnemonic("规则"), "规则");
    }
}

//! `org.freedesktop.secrets`（gnome-keyring）异步客户端封装（zbus 6.6）。
//!
//! - 复用单一轻量 tokio 运行时执行所有 D-Bus 调用，绝不阻塞 GTK4 主线程；
//! - 所有外部输入与 D-Bus 错误均优雅降级返回 `Err(String)`，严禁 panic / unwrap；
//! - 解密读取后的明文字节在解码完成后立即 `zeroize()` 清零。

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;
use std::time::Duration;

use chrono::{DateTime, Local};
use futures_util::StreamExt;
use tracing::warn;
use zbus::{ObjectPath, OwnedObjectPath, OwnedVariant, Variant};
use zeroize::Zeroize;

const SERVICE_NAME: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const IFACE_SERVICE: &str = "org.freedesktop.Secret.Service";
const IFACE_COLLECTION: &str = "org.freedesktop.Secret.Collection";
const IFACE_ITEM: &str = "org.freedesktop.Secret.Item";
const IFACE_SESSION: &str = "org.freedesktop.Secret.Session";
const IFACE_PROMPT: &str = "org.freedesktop.Secret.Prompt";
const PROMPT_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyringCategory {
    App,
    Wifi,
    Token,
}

impl KeyringCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::App => "应用",
            Self::Wifi => "Wi-Fi",
            Self::Token => "令牌/密钥",
        }
    }

    pub fn icon_name(self) -> &'static str {
        match self {
            Self::App => "application-x-executable-symbolic",
            Self::Wifi => "network-wireless-symbolic",
            Self::Token => "dialog-password-symbolic",
        }
    }

    pub fn css_class(self) -> &'static str {
        match self {
            Self::App => "cat-app",
            Self::Wifi => "cat-wifi",
            Self::Token => "cat-token",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyringCollection {
    pub path: String,
    pub label: String,
    pub locked: bool,
    pub is_default: bool,
    pub is_session: bool,
    pub item_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyringItem {
    pub path: String,
    pub collection_path: String,
    pub label: String,
    pub attributes: BTreeMap<String, String>,
    pub created: u64,
    pub modified: u64,
    pub locked: bool,
    pub category: KeyringCategory,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyringSnapshot {
    pub collections: Vec<KeyringCollection>,
    pub items: Vec<KeyringItem>,
    pub default_collection: Option<String>,
}

fn runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    static RT: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();
    match RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("papapad-keyring")
            .enable_all()
            .build()
            .map_err(|e| format!("创建密钥环后台运行时失败：{e}"))
    }) {
        Ok(rt) => Ok(rt),
        Err(err) => Err(err.clone()),
    }
}

/// 在后台 tokio 运行时执行异步任务，并将结果回调到 GLib 主线程。
pub fn spawn_op<T, F, D>(fut: F, on_done: D)
where
    T: Send + 'static,
    F: std::future::Future<Output = T> + Send + 'static,
    D: FnOnce(T) + 'static,
{
    let (tx, rx) = async_channel::bounded::<T>(1);
    match runtime() {
        Ok(rt) => {
            rt.spawn(async move {
                let res = fut.await;
                let _ = tx.send(res).await;
            });
            gtk4::glib::spawn_future_local(async move {
                if let Ok(res) = rx.recv().await {
                    on_done(res);
                }
            });
        }
        Err(error) => {
            warn!(%error, "密钥环后台运行时不可用");
        }
    }
}

pub fn infer_category(label: &str, attributes: &BTreeMap<String, String>) -> KeyringCategory {
    let mut hay = label.to_lowercase();
    for (k, v) in attributes {
        hay.push(' ');
        hay.push_str(&k.to_lowercase());
        hay.push(' ');
        hay.push_str(&v.to_lowercase());
    }
    if hay.contains("networkmanager")
        || hay.contains("802-11-wireless")
        || hay.contains("wi-fi")
        || hay.contains("wifi")
        || hay.contains("psk")
    {
        return KeyringCategory::Wifi;
    }
    if hay.contains("token")
        || hay.contains("oauth")
        || hay.contains("ssh")
        || hay.contains("gpg")
        || hay.contains("gh:")
        || hay.contains("api-key")
        || hay.contains("apikey")
        || hay.contains("pat")
    {
        return KeyringCategory::Token;
    }
    KeyringCategory::App
}

pub fn display_collection_label(path: &str, raw_label: &str, is_default: bool) -> String {
    let trimmed = raw_label.trim();
    if path.ends_with("/session") && (trimmed.is_empty() || trimmed.eq_ignore_ascii_case("session"))
    {
        return "临时会话密钥环".into();
    }
    if trimmed.eq_ignore_ascii_case("login") {
        return "登录密钥环".into();
    }
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    if is_default {
        return "默认密钥环".into();
    }
    path.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("密钥环")
        .to_string()
}

pub fn format_timestamp(epoch_secs: u64) -> String {
    if epoch_secs == 0 {
        return "—".into();
    }
    let Some(utc) = DateTime::from_timestamp(epoch_secs as i64, 0) else {
        return "—".into();
    };
    let local = utc.with_timezone(&Local);
    local.format("%Y-%m-%d %H:%M").to_string()
}

pub fn item_subtitle(item: &KeyringItem) -> String {
    let preferred_keys = [
        "username",
        "user",
        "account",
        "service",
        "server",
        "application",
        "xdg:schema",
    ];
    let hint = preferred_keys
        .iter()
        .find_map(|key| {
            item.attributes
                .get(*key)
                .map(String::as_str)
                .filter(|v| !v.trim().is_empty())
        })
        .unwrap_or("未标注来源");
    if item.modified > 0 {
        format!("{hint} · {}", format_timestamp(item.modified))
    } else {
        hint.to_string()
    }
}

pub fn decode_secret_bytes(bytes: &[u8], content_type: &str) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        if !text.chars().any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t') {
            return text.to_string();
        }
    }
    let preview_len = bytes.len().min(16);
    let hex: String = bytes[..preview_len]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ");
    let suffix = if bytes.len() > preview_len { " …" } else { "" };
    if content_type.trim().is_empty() {
        format!("[二进制密钥，{} 字节] {hex}{suffix}", bytes.len())
    } else {
        format!(
            "[二进制密钥，{} 字节 · {content_type}] {hex}{suffix}",
            bytes.len()
        )
    }
}

pub fn matches_query(
    item: &KeyringItem,
    query: &str,
    category_filter: Option<KeyringCategory>,
) -> bool {
    if let Some(cat) = category_filter
        && item.category != cat
    {
        return false;
    }
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    if item.label.to_lowercase().contains(&q) {
        return true;
    }
    item.attributes
        .iter()
        .any(|(k, v)| k.to_lowercase().contains(&q) || v.to_lowercase().contains(&q))
}

async fn connect_session() -> Result<zbus::Connection, String> {
    zbus::Connection::session()
        .await
        .map_err(|e| format!("连接会话 D-Bus 失败：{e}"))
}

async fn open_plain_session(conn: &zbus::Connection) -> Result<OwnedObjectPath, String> {
    let proxy = zbus::Proxy::new(conn, SERVICE_NAME, SERVICE_PATH, IFACE_SERVICE)
        .await
        .map_err(|e| format!("创建 Secret.Service 代理失败：{e}"))?;
    let empty_input = Variant::from("");
    let (_, session_path): (OwnedVariant, OwnedObjectPath) = proxy
        .call("OpenSession", &("plain", &empty_input))
        .await
        .map_err(|e| format!("打开密钥环会话失败：{e}"))?;
    Ok(session_path)
}

async fn close_session(conn: &zbus::Connection, session: &OwnedObjectPath) {
    if let Ok(proxy) = zbus::Proxy::new(conn, SERVICE_NAME, session.as_ref(), IFACE_SESSION).await {
        let _: zbus::Result<()> = proxy.call("Close", &()).await;
    }
}

async fn drive_prompt(conn: &zbus::Connection, prompt_path: &OwnedObjectPath) -> Result<(), String> {
    if prompt_path.as_str() == "/" {
        return Ok(());
    }
    let proxy = zbus::Proxy::new(conn, SERVICE_NAME, prompt_path.as_ref(), IFACE_PROMPT)
        .await
        .map_err(|e| format!("创建认证提示代理失败：{e}"))?;
    // 必须在调用 Prompt 之前订阅 Completed 信号，避免瞬时完成丢事件。
    let mut stream = proxy
        .receive_signal("Completed")
        .await
        .map_err(|e| format!("订阅认证提示信号失败：{e}"))?;
    proxy
        .call::<_, _, ()>("Prompt", &("",))
        .await
        .map_err(|e| format!("调用认证提示失败：{e}"))?;
    let msg = tokio::time::timeout(PROMPT_TIMEOUT, stream.next())
        .await
        .map_err(|_| "等待密钥环解锁/确认超时".to_string())?
        .ok_or_else(|| "密钥环认证提示通道已关闭".to_string())?;
    let (dismissed, _result): (bool, OwnedVariant) = msg
        .body()
        .deserialize()
        .map_err(|e| format!("解析认证提示结果失败：{e}"))?;
    if dismissed {
        return Err("已取消解锁或认证".into());
    }
    Ok(())
}

pub async fn fetch_snapshot() -> Result<KeyringSnapshot, String> {
    let conn = connect_session().await?;
    let svc = zbus::Proxy::new(&conn, SERVICE_NAME, SERVICE_PATH, IFACE_SERVICE)
        .await
        .map_err(|e| format!("连接 org.freedesktop.secrets 失败：{e}"))?;

    let default_path: Option<String> = match svc
        .call::<_, _, OwnedObjectPath>("ReadAlias", &("default",))
        .await
    {
        Ok(path) if path.as_str() != "/" => Some(path.to_string()),
        Ok(_) => None,
        Err(error) => {
            warn!(%error, "读取默认密钥环别名失败");
            None
        }
    };

    let collection_paths: Vec<OwnedObjectPath> = svc
        .get_property("Collections")
        .await
        .map_err(|e| format!("读取密钥环列表失败（请确认 gnome-keyring 已运行）：{e}"))?;

    let mut collections = Vec::new();
    let mut items = Vec::new();

    for col_path in collection_paths {
        let col_str = col_path.to_string();
        let col_proxy =
            match zbus::Proxy::new(&conn, SERVICE_NAME, col_path.as_ref(), IFACE_COLLECTION).await {
                Ok(p) => p,
                Err(error) => {
                    warn!(%error, path = %col_str, "创建密钥环代理失败，已跳过");
                    continue;
                }
            };
        let raw_label: String = col_proxy.get_property("Label").await.unwrap_or_default();
        let locked: bool = col_proxy.get_property("Locked").await.unwrap_or(false);
        let item_paths: Vec<OwnedObjectPath> =
            col_proxy.get_property("Items").await.unwrap_or_default();
        let is_default = default_path.as_deref() == Some(col_str.as_str());
        let is_session = col_str.ends_with("/session");

        let mut loaded_count = 0usize;
        if !locked {
            for item_path in &item_paths {
                match read_item(&conn, &col_str, item_path).await {
                    Ok(item) => {
                        loaded_count += 1;
                        items.push(item);
                    }
                    Err(error) => {
                        warn!(%error, item = %item_path.as_str(), "读取凭据元数据失败，已跳过");
                    }
                }
            }
        } else {
            loaded_count = item_paths.len();
        }

        collections.push(KeyringCollection {
            label: display_collection_label(&col_str, &raw_label, is_default),
            path: col_str,
            locked,
            is_default,
            is_session,
            item_count: loaded_count,
        });
    }

    collections.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.is_session.cmp(&b.is_session))
            .then_with(|| a.label.cmp(&b.label))
    });
    items.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
    });

    Ok(KeyringSnapshot {
        collections,
        items,
        default_collection: default_path,
    })
}

async fn read_item(
    conn: &zbus::Connection,
    collection_path: &str,
    item_path: &OwnedObjectPath,
) -> Result<KeyringItem, String> {
    let proxy = zbus::Proxy::new(conn, SERVICE_NAME, item_path.as_ref(), IFACE_ITEM)
        .await
        .map_err(|e| format!("创建凭据代理失败：{e}"))?;
    let label: String = proxy
        .get_property("Label")
        .await
        .map_err(|e| format!("读取凭据名称失败：{e}"))?;
    let attrs_raw: HashMap<String, String> =
        proxy.get_property("Attributes").await.unwrap_or_default();
    let created: u64 = proxy.get_property("Created").await.unwrap_or(0);
    let modified: u64 = proxy.get_property("Modified").await.unwrap_or(0);
    let locked: bool = proxy.get_property("Locked").await.unwrap_or(false);
    let attributes: BTreeMap<String, String> = attrs_raw.into_iter().collect();
    let display_label = if label.trim().is_empty() {
        "未命名凭据".to_string()
    } else {
        label
    };
    let category = infer_category(&display_label, &attributes);
    Ok(KeyringItem {
        path: item_path.to_string(),
        collection_path: collection_path.to_string(),
        label: display_label,
        attributes,
        created,
        modified,
        locked,
        category,
    })
}

pub async fn get_secret(item_path: String) -> Result<String, String> {
    let conn = connect_session().await?;
    let session = open_plain_session(&conn).await?;
    let obj_path =
        ObjectPath::try_from(item_path.as_str()).map_err(|e| format!("无效凭据路径：{e}"))?;
    let proxy = zbus::Proxy::new(&conn, SERVICE_NAME, obj_path, IFACE_ITEM)
        .await
        .map_err(|e| format!("创建凭据代理失败：{e}"))?;
    let reply: zbus::Result<(OwnedObjectPath, Vec<u8>, Vec<u8>, String)> =
        proxy.call("GetSecret", &(session.as_ref(),)).await;
    close_session(&conn, &session).await;

    let (_sess, _params, mut value, content_type) =
        reply.map_err(|e| format!("读取密钥失败（条目可能已锁定）：{e}"))?;
    let decoded = decode_secret_bytes(&value, &content_type);
    value.zeroize();
    Ok(decoded)
}

pub async fn create_item(
    collection_path: String,
    label: String,
    mut secret: String,
    attributes: HashMap<String, String>,
) -> Result<String, String> {
    let conn = connect_session().await?;
    let session = open_plain_session(&conn).await?;
    let col_obj =
        ObjectPath::try_from(collection_path.as_str()).map_err(|e| format!("无效密钥环路径：{e}"))?;
    let proxy = zbus::Proxy::new(&conn, SERVICE_NAME, col_obj, IFACE_COLLECTION)
        .await
        .map_err(|e| format!("创建密钥环代理失败：{e}"))?;

    let label_val = Variant::from(label.as_str());
    let attrs_val = Variant::from(attributes);
    let mut properties: HashMap<&str, &Variant<'_>> = HashMap::new();
    properties.insert("org.freedesktop.Secret.Item.Label", &label_val);
    properties.insert("org.freedesktop.Secret.Item.Attributes", &attrs_val);

    let empty_params: &[u8] = &[];
    let secret_struct = (
        session.as_ref(),
        empty_params,
        secret.as_bytes(),
        "text/plain; charset=utf8",
    );

    let reply: zbus::Result<(OwnedObjectPath, OwnedObjectPath)> = proxy
        .call("CreateItem", &(properties, secret_struct, true))
        .await;
    secret.zeroize();

    let (item_path, prompt_path) = match reply {
        Ok(pair) => pair,
        Err(error) => {
            close_session(&conn, &session).await;
            return Err(format!("新建凭据失败：{error}"));
        }
    };
    let prompt_res = drive_prompt(&conn, &prompt_path).await;
    close_session(&conn, &session).await;
    prompt_res?;
    Ok(item_path.to_string())
}

pub async fn delete_item(item_path: String) -> Result<(), String> {
    let conn = connect_session().await?;
    let obj_path =
        ObjectPath::try_from(item_path.as_str()).map_err(|e| format!("无效凭据路径：{e}"))?;
    let proxy = zbus::Proxy::new(&conn, SERVICE_NAME, obj_path, IFACE_ITEM)
        .await
        .map_err(|e| format!("创建凭据代理失败：{e}"))?;
    let prompt_path: OwnedObjectPath = proxy
        .call("Delete", &())
        .await
        .map_err(|e| format!("删除凭据失败：{e}"))?;
    drive_prompt(&conn, &prompt_path).await
}

pub async fn lock_collection(collection_path: String) -> Result<(), String> {
    let conn = connect_session().await?;
    let obj_path =
        ObjectPath::try_from(collection_path.as_str()).map_err(|e| format!("无效密钥环路径：{e}"))?;
    let svc = zbus::Proxy::new(&conn, SERVICE_NAME, SERVICE_PATH, IFACE_SERVICE)
        .await
        .map_err(|e| format!("创建 Secret.Service 代理失败：{e}"))?;
    let (_locked, prompt_path): (Vec<OwnedObjectPath>, OwnedObjectPath) = svc
        .call("Lock", &(vec![obj_path],))
        .await
        .map_err(|e| format!("锁定密钥环失败：{e}"))?;
    drive_prompt(&conn, &prompt_path).await
}

pub async fn unlock_collection(collection_path: String) -> Result<(), String> {
    let conn = connect_session().await?;
    let obj_path =
        ObjectPath::try_from(collection_path.as_str()).map_err(|e| format!("无效密钥环路径：{e}"))?;
    let svc = zbus::Proxy::new(&conn, SERVICE_NAME, SERVICE_PATH, IFACE_SERVICE)
        .await
        .map_err(|e| format!("创建 Secret.Service 代理失败：{e}"))?;
    let (_unlocked, prompt_path): (Vec<OwnedObjectPath>, OwnedObjectPath) = svc
        .call("Unlock", &(vec![obj_path],))
        .await
        .map_err(|e| format!("解锁密钥环失败：{e}"))?;
    drive_prompt(&conn, &prompt_path).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attrs(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn infer_category_classifies_wifi_token_and_app() {
        assert_eq!(
            infer_category(
                "Home-5G",
                &attrs(&[("xdg:schema", "org.freedesktop.NetworkManager.Connection")])
            ),
            KeyringCategory::Wifi
        );
        assert_eq!(
            infer_category("GitHub CLI", &attrs(&[("service", "gh:github.com")])),
            KeyringCategory::Token
        );
        assert_eq!(
            infer_category(
                "SSH Key",
                &attrs(&[("unique", "ssh-store:/home/u/.ssh/id_ed25519")])
            ),
            KeyringCategory::Token
        );
        assert_eq!(
            infer_category("Chromium Safe Storage", &attrs(&[("application", "chromium")])),
            KeyringCategory::App
        );
    }

    #[test]
    fn display_collection_label_normalizes_known_names() {
        assert_eq!(
            display_collection_label("/org/freedesktop/secrets/collection/session", "", false),
            "临时会话密钥环"
        );
        assert_eq!(
            display_collection_label(
                "/org/freedesktop/secrets/collection/session",
                "session",
                false
            ),
            "临时会话密钥环"
        );
        assert_eq!(
            display_collection_label("/org/freedesktop/secrets/collection/login", "Login", true),
            "登录密钥环"
        );
        assert_eq!(
            display_collection_label("/org/freedesktop/secrets/collection/work", "工作密钥", false),
            "工作密钥"
        );
        assert_eq!(
            display_collection_label("/org/freedesktop/secrets/collection/custom", "", false),
            "custom"
        );
    }

    #[test]
    fn decode_secret_bytes_handles_utf8_and_binary() {
        assert_eq!(decode_secret_bytes(b"hello-secret", "text/plain"), "hello-secret");
        let bin = decode_secret_bytes(&[0x00, 0xff, 0x10, 0x20], "application/octet-stream");
        assert!(bin.contains("二进制密钥"));
        assert!(bin.contains("4 字节"));
        assert!(bin.contains("00 ff 10 20"));
    }

    #[test]
    fn matches_query_filters_by_label_attribute_and_category() {
        let item = KeyringItem {
            path: "/org/freedesktop/secrets/collection/login/1".into(),
            collection_path: "/org/freedesktop/secrets/collection/login".into(),
            label: "GitHub CLI (gh)".into(),
            attributes: attrs(&[("service", "gh:github.com"), ("username", "tomdan")]),
            created: 100,
            modified: 200,
            locked: false,
            category: KeyringCategory::Token,
        };
        assert!(matches_query(&item, "", None));
        assert!(matches_query(&item, "github", Some(KeyringCategory::Token)));
        assert!(matches_query(&item, "tomdan", None));
        assert!(!matches_query(&item, "github", Some(KeyringCategory::Wifi)));
        assert!(!matches_query(&item, "nextcloud", None));
    }
}

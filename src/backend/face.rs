//! `com.gundulabs.Gaze`（Gaze 人脸认证守护进程）异步客户端封装（zbus 6.6）。
//!
//! - 复用单一轻量 tokio 运行时执行所有 D-Bus 调用与 JPEG 解码，绝不阻塞 GTK4 主线程；
//! - 连接系统总线后校验 `com.gundulabs.Gaze` owner 必须是 UID 0，并绑定到唯一名防劫持；
//! - 录入/测试会话退出前（含取消、超时、错误）必定调用 `stop` + `release`，保证红外补光灯熄灭；
//! - 所有外部输入与 D-Bus 错误均优雅降级返回 `Err(String)`，严禁 panic / unwrap。

use std::ffi::CStr;
use std::fs;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use tokio::sync::watch;
use tracing::{debug, warn};
use zbus::proxy;

const SERVICE_NAME: &str = "com.gundulabs.Gaze";
const OBJECT_PATH: &str = "/com/gundulabs/Gaze";
const INTERFACE_NAME: &str = "com.gundulabs.Gaze";
const ENROLL_DEADLINE: Duration = Duration::from_secs(240);
const VERIFY_DEADLINE: Duration = Duration::from_secs(20);
const MAX_FACE_NAME_CHARS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaceProfile {
    pub name: String,
    pub templates: u32,
    pub has_rgb: bool,
    pub has_ir: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PamIntegrationStatus {
    pub greetd_enabled: bool,
    pub lock_enabled: bool,
    pub sudo_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaceSnapshot {
    pub username: String,
    pub daemon_available: bool,
    pub daemon_error: Option<String>,
    pub camera_available: bool,
    pub faces: Vec<FaceProfile>,
    pub keyring_feature_enabled: bool,
    pub keyring_enrolled: bool,
    pub duress_locked: bool,
    pub pam: PamIntegrationStatus,
}

#[derive(Debug, Clone)]
pub struct PreviewImage {
    pub width: i32,
    pub height: i32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone)]
pub enum SessionEvent {
    Authorizing,
    Started,
    FramingHint(String),
    EnrollProgress {
        progress: u32,
        max: u32,
        prompt: String,
        icon_name: &'static str,
        time_remaining: f64,
        is_done: bool,
        success: bool,
    },
    VerifyResult {
        matched: bool,
        matched_name: Option<String>,
        detail: String,
        elapsed_ms: u64,
    },
    Diagnostic(String),
    Error(String),
    Finished,
}

#[derive(Clone)]
pub struct SessionHandle {
    cancel_tx: watch::Sender<bool>,
}

impl SessionHandle {
    pub fn cancel(&self) {
        let _ = self.cancel_tx.send(true);
    }
}

#[proxy(
    interface = "com.gundulabs.Gaze",
    default_service = "com.gundulabs.Gaze",
    default_path = "/com/gundulabs/Gaze"
)]
trait Gaze {
    #[zbus(allow_interactive_auth)]
    async fn authorize_enrollment(&self) -> zbus::Result<()>;

    async fn claim(&self, username: &str) -> zbus::Result<()>;
    async fn release(&self) -> zbus::Result<()>;

    async fn enroll_start(&self, face_name: &str) -> zbus::Result<()>;
    async fn enroll_stop(&self) -> zbus::Result<()>;

    async fn verify_start(&self, face_name: &str) -> zbus::Result<()>;
    async fn verify_stop(&self) -> zbus::Result<()>;

    async fn list_faces(&self, username: &str) -> zbus::Result<Vec<(String, u32, bool, bool)>>;
    async fn credential_status(&self, username: &str) -> zbus::Result<(bool, bool)>;
    async fn is_camera_available(&self) -> zbus::Result<bool>;
    async fn keyring_enabled(&self) -> zbus::Result<bool>;
    async fn duress_locked(&self, username: &str) -> zbus::Result<bool>;

    #[zbus(allow_interactive_auth)]
    async fn delete_face(&self, username: &str, face_name: &str) -> zbus::Result<bool>;

    #[zbus(allow_interactive_auth)]
    async fn rename_face(
        &self,
        username: &str,
        old_face_name: &str,
        new_face_name: &str,
    ) -> zbus::Result<bool>;

    #[zbus(allow_interactive_auth)]
    async fn delete_faces(&self, username: &str) -> zbus::Result<bool>;

    #[zbus(allow_interactive_auth)]
    async fn clear_duress(&self, username: &str) -> zbus::Result<bool>;

    #[zbus(signal)]
    fn face_status(&self, status: String) -> zbus::Result<()>;

    #[zbus(signal)]
    fn verify_status(
        &self,
        result: String,
        faces: Vec<(String, f64, f64, bool, f64, f64, bool)>,
        rgb_status: String,
        ir_status: String,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    fn verify_diagnostic(&self, message: String) -> zbus::Result<()>;

    #[zbus(signal)]
    fn preview_frame(&self, jpeg: Vec<u8>) -> zbus::Result<()>;

    #[zbus(signal)]
    fn enroll_status(
        &self,
        face_name: String,
        progress: u32,
        max: u32,
        is_done: bool,
        msg: String,
        time_remaining: f64,
    ) -> zbus::Result<()>;
}

fn runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    static RT: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();
    match RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("papapad-face")
            .enable_all()
            .build()
            .map_err(|e| format!("创建人脸认证后台运行时失败：{e}"))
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
            warn!(%error, "人脸认证后台运行时不可用");
        }
    }
}

pub fn current_username() -> String {
    let uid = unsafe { libc::getuid() };
    let passwd = unsafe { libc::getpwuid(uid) };
    if !passwd.is_null() {
        let name = unsafe { CStr::from_ptr((*passwd).pw_name) };
        if let Ok(name) = name.to_str()
            && !name.is_empty()
        {
            return name.to_string();
        }
    }
    std::env::var("USER").unwrap_or_else(|_| "tomdan".to_string())
}

pub fn validate_face_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("请输入人脸档案名称".into());
    }
    if name.chars().count() > MAX_FACE_NAME_CHARS {
        return Err(format!("名称不能超过 {MAX_FACE_NAME_CHARS} 个字符"));
    }
    if name.starts_with(".gaze-") {
        return Err("名称不能以保留前缀 .gaze- 开头".into());
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") || name.contains('\0') {
        return Err("名称不能包含路径分隔符或特殊字符".into());
    }
    Ok(name.to_string())
}

pub fn pam_file_has_gaze(content: &str) -> bool {
    content.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.starts_with('#') && trimmed.contains("pam_gaze.so")
    })
}

fn read_pam_status() -> PamIntegrationStatus {
    let check = |path: &str| {
        fs::read_to_string(path)
            .map(|text| pam_file_has_gaze(&text))
            .unwrap_or(false)
    };
    PamIntegrationStatus {
        greetd_enabled: check("/etc/pam.d/greetd"),
        lock_enabled: check("/etc/pam.d/papapad-face") || check("/etc/pam.d/papapad-lock"),
        sudo_enabled: check("/etc/pam.d/sudo"),
    }
}

pub fn translate_capture_status(raw: &str) -> &'static str {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "unused" | "camera is not in use..." => "摄像头未开启",
        "no-face" | "please look at the camera..." => "请正视摄像头",
        "too-dark" | "need more light..." => "光线较暗，请稍靠近屏幕",
        "clipped" | "face is clipped. please move back..." => "人脸部分被裁切，请稍微远离",
        "not-centered" | "please center your face..." => "请将人脸移至画面中央",
        "too-far" | "please come closer..." => "距离过远，请稍微靠近",
        "too-close" | "please back up..." => "距离过近，请稍微远离",
        "ready" | "usable" | "hold still..." => "请保持不动…",
        _ => "正在检测人脸…",
    }
}

pub fn translate_enroll_prompt(raw: &str) -> &'static str {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "look-straight" | "face the camera" => "请正视摄像头",
        "look-up" | "tilt your face slightly up" => "请微微抬头",
        "look-down" | "tilt your face slightly down" => "请微微低头",
        "look-left" | "turn your face slightly left" => "请微微向左转头",
        "look-right" | "turn your face slightly right" => "请微微向右转头",
        "captured" => "已采集当前角度",
        "completed" => "录入完成",
        "cancelled" | "enrollment cancelled" => "已取消录入",
        "camera-failed" | "camera error during enrollment" => "摄像头读取失败，请检查红外桥接状态",
        "db-failed" | "database error during enrollment" => "保存人脸模板失败，请检查 TPM 与权限",
        _ => "正在采集人脸特征…",
    }
}

pub fn enroll_prompt_icon(raw: &str) -> &'static str {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "look-up" | "tilt your face slightly up" => "go-up-symbolic",
        "look-down" | "tilt your face slightly down" => "go-down-symbolic",
        "look-left" | "turn your face slightly left" => "go-previous-symbolic",
        "look-right" | "turn your face slightly right" => "go-next-symbolic",
        "completed" => "emblem-ok-symbolic",
        "camera-failed"
        | "camera error during enrollment"
        | "db-failed"
        | "database error during enrollment"
        | "cancelled"
        | "enrollment cancelled" => "dialog-error-symbolic",
        _ => "avatar-default-symbolic",
    }
}

fn is_enroll_success(raw: &str) -> bool {
    raw.trim().eq_ignore_ascii_case("completed")
}

fn clean_dbus_error(err: &impl std::fmt::Display) -> String {
    let text = err.to_string();
    let detail = text
        .split_once(':')
        .map(|(_, rest)| rest.trim())
        .unwrap_or(text.as_str());
    let lower = detail.to_ascii_lowercase();
    if lower.contains("dismissed") || lower.contains("cancelled") || lower.contains("canceled") {
        return "已取消授权".into();
    }
    if lower.contains("not authorized") || lower.contains("accessdenied") {
        return "未通过系统权限验证".into();
    }
    if lower.contains("busy") || lower.contains("claimed") || lower.contains("already") {
        return "人脸服务正忙，请稍后重试".into();
    }
    if lower.contains("serviceunknown")
        || lower.contains("namehasnoowner")
        || lower.contains("not activatable")
    {
        return "未检测到 gazed 服务，请确认已启动 sudo systemctl start gazed".into();
    }
    detail.to_string()
}

async fn connect_trusted_gaze() -> Result<GazeProxy<'static>, String> {
    let conn = zbus::Connection::system()
        .await
        .map_err(|e| format!("无法连接系统 D-Bus：{}", clean_dbus_error(&e)))?;
    let dbus = zbus::fdo::DBusProxy::new(&conn)
        .await
        .map_err(|e| format!("无法初始化 D-Bus 代理：{}", clean_dbus_error(&e)))?;
    let bus_name = SERVICE_NAME
        .try_into()
        .map_err(|_| "无效的 Gaze D-Bus 服务名".to_string())?;
    let owner = dbus
        .get_name_owner(bus_name)
        .await
        .map_err(|e| clean_dbus_error(&e))?;
    let uid = dbus
        .get_connection_unix_user(owner.clone().into())
        .await
        .map_err(|e| format!("无法校验 gazed 身份：{}", clean_dbus_error(&e)))?;
    if uid != 0 {
        return Err("安全校验失败：com.gundulabs.Gaze 并非由 root 持有".into());
    }
    GazeProxy::builder(&conn)
        .destination(owner)
        .path(OBJECT_PATH)
        .interface(INTERFACE_NAME)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .map_err(|e| clean_dbus_error(&e))
}

fn push_latest_preview(tx: &async_channel::Sender<PreviewImage>, rx: &async_channel::Receiver<PreviewImage>, img: PreviewImage) {
    // 保持预览通道始终只有最新一帧，避免 UI 卡顿累积延迟。
    if tx.is_full() {
        let _ = rx.try_recv();
    }
    let _ = tx.try_send(img);
}

fn decode_preview_jpeg(jpeg: &[u8]) -> Option<PreviewImage> {
    let decoded = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).ok()?;
    let rgba = decoded.to_rgba8();
    let width = i32::try_from(rgba.width()).ok()?;
    let height = i32::try_from(rgba.height()).ok()?;
    Some(PreviewImage {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

pub async fn fetch_snapshot() -> FaceSnapshot {
    let username = current_username();
    let pam = read_pam_status();
    let proxy = match connect_trusted_gaze().await {
        Ok(p) => p,
        Err(err) => {
            return FaceSnapshot {
                username,
                daemon_available: false,
                daemon_error: Some(err),
                camera_available: false,
                faces: Vec::new(),
                keyring_feature_enabled: false,
                keyring_enrolled: false,
                duress_locked: false,
                pam,
            };
        }
    };

    let camera_available = proxy.is_camera_available().await.unwrap_or(false);
    let keyring_feature_enabled = proxy.keyring_enabled().await.unwrap_or(false);
    let keyring_enrolled = proxy
        .credential_status(&username)
        .await
        .map(|(gnome, _)| gnome)
        .unwrap_or(false);
    let duress_locked = proxy.duress_locked(&username).await.unwrap_or(false);
    let (faces, list_err) = match proxy.list_faces(&username).await {
        Ok(raw) => (
            raw.into_iter()
                .map(|(name, templates, has_rgb, has_ir)| FaceProfile {
                    name,
                    templates,
                    has_rgb,
                    has_ir,
                })
                .collect(),
            None,
        ),
        Err(e) => (Vec::new(), Some(clean_dbus_error(&e))),
    };

    FaceSnapshot {
        username,
        daemon_available: true,
        daemon_error: list_err,
        camera_available,
        faces,
        keyring_feature_enabled,
        keyring_enrolled,
        duress_locked,
        pam,
    }
}

pub async fn delete_face(face_name: String) -> Result<bool, String> {
    let username = current_username();
    let proxy = connect_trusted_gaze().await?;
    proxy
        .authorize_enrollment()
        .await
        .map_err(|e| clean_dbus_error(&e))?;
    proxy
        .delete_face(&username, &face_name)
        .await
        .map_err(|e| clean_dbus_error(&e))
}

pub async fn rename_face(old_name: String, new_name: String) -> Result<bool, String> {
    let clean_new = validate_face_name(&new_name)?;
    let username = current_username();
    let proxy = connect_trusted_gaze().await?;
    proxy
        .authorize_enrollment()
        .await
        .map_err(|e| clean_dbus_error(&e))?;
    proxy
        .rename_face(&username, &old_name, &clean_new)
        .await
        .map_err(|e| clean_dbus_error(&e))
}

pub async fn clear_duress() -> Result<bool, String> {
    let username = current_username();
    let proxy = connect_trusted_gaze().await?;
    proxy
        .clear_duress(&username)
        .await
        .map_err(|e| clean_dbus_error(&e))
}

pub fn start_enrollment(
    face_name: String,
) -> (
    SessionHandle,
    async_channel::Receiver<SessionEvent>,
    async_channel::Receiver<PreviewImage>,
) {
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let (ev_tx, ev_rx) = async_channel::unbounded();
    let (prev_tx, prev_rx) = async_channel::bounded(1);
    let prev_rx_dropper = prev_rx.clone();

    match runtime() {
        Ok(rt) => {
            rt.spawn(async move {
                run_enrollment(face_name, cancel_rx, ev_tx, prev_tx, prev_rx_dropper).await;
            });
        }
        Err(err) => {
            let _ = ev_tx.try_send(SessionEvent::Error(err));
            let _ = ev_tx.try_send(SessionEvent::Finished);
        }
    }

    (SessionHandle { cancel_tx }, ev_rx, prev_rx)
}

async fn run_enrollment(
    face_name: String,
    mut cancel_rx: watch::Receiver<bool>,
    ev_tx: async_channel::Sender<SessionEvent>,
    prev_tx: async_channel::Sender<PreviewImage>,
    prev_rx: async_channel::Receiver<PreviewImage>,
) {
    let username = current_username();
    let proxy = match connect_trusted_gaze().await {
        Ok(p) => p,
        Err(err) => {
            let _ = ev_tx.send(SessionEvent::Error(err)).await;
            let _ = ev_tx.send(SessionEvent::Finished).await;
            return;
        }
    };

    let _ = ev_tx.send(SessionEvent::Authorizing).await;
    if let Err(err) = proxy.authorize_enrollment().await {
        let _ = ev_tx
            .send(SessionEvent::Error(clean_dbus_error(&err)))
            .await;
        let _ = ev_tx.send(SessionEvent::Finished).await;
        return;
    }

    if *cancel_rx.borrow() {
        let _ = ev_tx.send(SessionEvent::Finished).await;
        return;
    }

    if let Err(err) = proxy.claim(&username).await {
        let _ = ev_tx
            .send(SessionEvent::Error(clean_dbus_error(&err)))
            .await;
        let _ = ev_tx.send(SessionEvent::Finished).await;
        return;
    }

    // 必须在 enroll_start 之前订阅所有信号，避免丢掉首帧与初期提示。
    let mut preview_stream = proxy.receive_preview_frame().await.ok();
    let mut enroll_stream = match proxy.receive_enroll_status().await {
        Ok(s) => s,
        Err(err) => {
            let _ = proxy.release().await;
            let _ = ev_tx
                .send(SessionEvent::Error(format!(
                    "订阅录入状态失败：{}",
                    clean_dbus_error(&err)
                )))
                .await;
            let _ = ev_tx.send(SessionEvent::Finished).await;
            return;
        }
    };
    let mut face_stream = proxy.receive_face_status().await.ok();

    if let Err(err) = proxy.enroll_start(&face_name).await {
        let _ = proxy.release().await;
        let _ = ev_tx
            .send(SessionEvent::Error(format!(
                "启动录入失败：{}",
                clean_dbus_error(&err)
            )))
            .await;
        let _ = ev_tx.send(SessionEvent::Finished).await;
        return;
    }
    let _ = ev_tx.send(SessionEvent::Started).await;

    let deadline = tokio::time::sleep(ENROLL_DEADLINE);
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            _ = &mut deadline => {
                let _ = ev_tx.send(SessionEvent::Error("录入超时，请重新尝试".into())).await;
                break;
            }
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    debug!("收到取消信号，停止人脸录入");
                    break;
                }
            }
            maybe_sig = enroll_stream.next() => {
                let Some(sig) = maybe_sig else {
                    let _ = ev_tx.send(SessionEvent::Error("与 gazed 的状态流已断开".into())).await;
                    break;
                };
                if let Ok(args) = sig.args() {
                    let prompt = translate_enroll_prompt(&args.msg).to_string();
                    let icon_name = enroll_prompt_icon(&args.msg);
                    let success = args.is_done && is_enroll_success(&args.msg);
                    let is_done = args.is_done;
                    let _ = ev_tx.send(SessionEvent::EnrollProgress {
                        progress: args.progress,
                        max: args.max,
                        prompt,
                        icon_name,
                        time_remaining: args.time_remaining,
                        is_done,
                        success,
                    }).await;
                    if is_done {
                        break;
                    }
                }
            }
            maybe_face = async {
                match face_stream.as_mut() {
                    Some(s) => s.next().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(sig) = maybe_face && let Ok(args) = sig.args() {
                    let hint = translate_capture_status(&args.status).to_string();
                    let _ = ev_tx.send(SessionEvent::FramingHint(hint)).await;
                }
            }
            maybe_frame = async {
                match preview_stream.as_mut() {
                    Some(s) => s.next().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(sig) = maybe_frame && let Ok(args) = sig.args() {
                    if let Some(img) = decode_preview_jpeg(&args.jpeg) {
                        push_latest_preview(&prev_tx, &prev_rx, img);
                    }
                }
            }
        }
    }

    let _ = proxy.enroll_stop().await;
    let _ = proxy.release().await;
    let _ = ev_tx.send(SessionEvent::Finished).await;
}

pub fn start_verify() -> (
    SessionHandle,
    async_channel::Receiver<SessionEvent>,
    async_channel::Receiver<PreviewImage>,
) {
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let (ev_tx, ev_rx) = async_channel::unbounded();
    let (prev_tx, prev_rx) = async_channel::bounded(1);
    let prev_rx_dropper = prev_rx.clone();

    match runtime() {
        Ok(rt) => {
            rt.spawn(async move {
                run_verify(cancel_rx, ev_tx, prev_tx, prev_rx_dropper).await;
            });
        }
        Err(err) => {
            let _ = ev_tx.try_send(SessionEvent::Error(err));
            let _ = ev_tx.try_send(SessionEvent::Finished);
        }
    }

    (SessionHandle { cancel_tx }, ev_rx, prev_rx)
}

async fn run_verify(
    mut cancel_rx: watch::Receiver<bool>,
    ev_tx: async_channel::Sender<SessionEvent>,
    prev_tx: async_channel::Sender<PreviewImage>,
    prev_rx: async_channel::Receiver<PreviewImage>,
) {
    let username = current_username();
    let proxy = match connect_trusted_gaze().await {
        Ok(p) => p,
        Err(err) => {
            let _ = ev_tx.send(SessionEvent::Error(err)).await;
            let _ = ev_tx.send(SessionEvent::Finished).await;
            return;
        }
    };

    if let Err(err) = proxy.claim(&username).await {
        let _ = ev_tx
            .send(SessionEvent::Error(clean_dbus_error(&err)))
            .await;
        let _ = ev_tx.send(SessionEvent::Finished).await;
        return;
    }

    let mut preview_stream = proxy.receive_preview_frame().await.ok();
    let mut verify_stream = match proxy.receive_verify_status().await {
        Ok(s) => s,
        Err(err) => {
            let _ = proxy.release().await;
            let _ = ev_tx
                .send(SessionEvent::Error(format!(
                    "订阅识别结果失败：{}",
                    clean_dbus_error(&err)
                )))
                .await;
            let _ = ev_tx.send(SessionEvent::Finished).await;
            return;
        }
    };
    let mut face_stream = proxy.receive_face_status().await.ok();
    let mut diag_stream = proxy.receive_verify_diagnostic().await.ok();

    let started_at = Instant::now();
    if let Err(err) = proxy.verify_start("").await {
        let _ = proxy.release().await;
        let _ = ev_tx
            .send(SessionEvent::Error(format!(
                "启动识别测试失败：{}",
                clean_dbus_error(&err)
            )))
            .await;
        let _ = ev_tx.send(SessionEvent::Finished).await;
        return;
    }
    let _ = ev_tx.send(SessionEvent::Started).await;

    let deadline = tokio::time::sleep(VERIFY_DEADLINE);
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            _ = &mut deadline => {
                let _ = ev_tx.send(SessionEvent::VerifyResult {
                    matched: false,
                    matched_name: None,
                    detail: "识别超时，未检测到匹配人脸".into(),
                    elapsed_ms: started_at.elapsed().as_millis() as u64,
                }).await;
                break;
            }
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    debug!("收到取消信号，停止刷脸测试");
                    break;
                }
            }
            maybe_sig = verify_stream.next() => {
                let Some(sig) = maybe_sig else {
                    let _ = ev_tx.send(SessionEvent::Error("与 gazed 的识别流已断开".into())).await;
                    break;
                };
                if let Ok(args) = sig.args() {
                    let matched = args.result.trim().eq_ignore_ascii_case("verify-match");
                    let matched_name = args
                        .faces
                        .iter()
                        .find(|(_, _, _, rgb_ok, _, _, ir_ok)| *rgb_ok || *ir_ok)
                        .map(|(name, ..)| name.clone())
                        .or_else(|| args.faces.first().map(|(name, ..)| name.clone()));
                    let detail = if matched {
                        "红外人脸匹配成功".to_string()
                    } else {
                        let ir_hint = translate_capture_status(&args.ir_status);
                        format!("未匹配（{ir_hint}）")
                    };
                    let _ = ev_tx.send(SessionEvent::VerifyResult {
                        matched,
                        matched_name,
                        detail,
                        elapsed_ms: started_at.elapsed().as_millis() as u64,
                    }).await;
                    break;
                }
            }
            maybe_face = async {
                match face_stream.as_mut() {
                    Some(s) => s.next().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(sig) = maybe_face && let Ok(args) = sig.args() {
                    let hint = translate_capture_status(&args.status).to_string();
                    let _ = ev_tx.send(SessionEvent::FramingHint(hint)).await;
                }
            }
            maybe_diag = async {
                match diag_stream.as_mut() {
                    Some(s) => s.next().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(sig) = maybe_diag && let Ok(args) = sig.args() {
                    let _ = ev_tx.send(SessionEvent::Diagnostic(args.message)).await;
                }
            }
            maybe_frame = async {
                match preview_stream.as_mut() {
                    Some(s) => s.next().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(sig) = maybe_frame && let Ok(args) = sig.args() {
                    if let Some(img) = decode_preview_jpeg(&args.jpeg) {
                        push_latest_preview(&prev_tx, &prev_rx, img);
                    }
                }
            }
        }
    }

    let _ = proxy.verify_stop().await;
    let _ = proxy.release().await;
    let _ = ev_tx.send(SessionEvent::Finished).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_face_name_accepts_normal_and_rejects_unsafe() {
        assert_eq!(validate_face_name("  default  ").unwrap(), "default");
        assert_eq!(validate_face_name("正脸-1").unwrap(), "正脸-1");
        assert!(validate_face_name("").is_err());
        assert!(validate_face_name("   ").is_err());
        assert!(validate_face_name(".gaze-internal").is_err());
        assert!(validate_face_name("a/b").is_err());
        assert!(validate_face_name("a\\b").is_err());
        assert!(validate_face_name("../root").is_err());
        assert!(validate_face_name(&"x".repeat(65)).is_err());
    }

    #[test]
    fn translates_gaze_wire_prompts_and_status() {
        assert_eq!(translate_enroll_prompt("look-straight"), "请正视摄像头");
        assert_eq!(translate_enroll_prompt("Tilt your face slightly up"), "请微微抬头");
        assert_eq!(translate_enroll_prompt("look-left"), "请微微向左转头");
        assert_eq!(translate_enroll_prompt("completed"), "录入完成");
        assert_eq!(translate_capture_status("too-dark"), "光线较暗，请稍靠近屏幕");
        assert_eq!(translate_capture_status("not-centered"), "请将人脸移至画面中央");
        assert_eq!(translate_capture_status("ready"), "请保持不动…");
        assert_eq!(enroll_prompt_icon("look-up"), "go-up-symbolic");
        assert_eq!(enroll_prompt_icon("look-down"), "go-down-symbolic");
        assert_eq!(enroll_prompt_icon("look-left"), "go-previous-symbolic");
        assert_eq!(enroll_prompt_icon("look-right"), "go-next-symbolic");
        assert_eq!(enroll_prompt_icon("completed"), "emblem-ok-symbolic");
        assert_eq!(enroll_prompt_icon("camera-failed"), "dialog-error-symbolic");
        assert_eq!(enroll_prompt_icon("look-straight"), "avatar-default-symbolic");
    }

    #[test]
    fn pam_file_has_gaze_ignores_comments() {
        assert!(!pam_file_has_gaze("# auth sufficient pam_gaze.so\nauth include system-auth\n"));
        assert!(pam_file_has_gaze("auth [success=1 default=ignore] pam_gaze.so\n"));
    }
}

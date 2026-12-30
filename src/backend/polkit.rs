//! 自研 Polkit 认证代理的后端（系统总线 + PAM helper 会话）。
//!
//! 本模块在独立 tokio 运行时线程中运行：
//! - 在系统总线上导出 `org.freedesktop.PolicyKit1.AuthenticationAgent`；
//! - 以当前用户的 logind 显示会话向 polkitd 注册认证代理，失败 / polkitd 重启 /
//!   显示会话变化时自动重新注册；
//! - 将 `BeginAuthentication` 排成 FIFO 队列，逐个通过 PAM helper socket 完成认证；
//! - 与 GTK 主线程之间仅通过 [`UiEvent`] / [`UiAction`] 通道通信，密码只在内存中短暂存在。
//!
//! 所有等待都可以被 polkitd 的 `CancelAuthentication` 或 UI 的 `Cancel` 立即打断：
//! 请求状态放在 `Mutex<QueueState>` 中，但锁只在同步的入队 / 取消 / 提升操作期间持有，
//! 绝不跨 `.await`；每个请求由独立 task 执行，helper 会话在取消时直接丢弃（关闭 socket）。

use std::collections::{HashMap, VecDeque};
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use async_channel::Sender;
use futures_util::StreamExt;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};
use zeroize::Zeroizing;

/// 可供本次认证选择的 unix-user 身份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthIdentity {
    pub username: String,
    pub uid: u32,
    /// 是否属于本机管理员组（只影响展示徽标/说明）。
    pub is_admin: bool,
}

/// 展示给验证弹窗的单次认证请求。
#[derive(Debug, Clone)]
pub struct AuthView {
    pub action_id: String,
    /// Polkit 已按注册 locale 本地化的消息；空则由 UI 生成兜底标题。
    pub message: String,
    pub icon_name: String,
    /// 全部可用的 unix-user 身份（至少 1 个）。
    pub identities: Vec<AuthIdentity>,
    /// 默认选中的身份下标（优先当前 uid，否则 0）。
    pub selected_identity: usize,
    /// 已过滤掉 `polkit.*` 保留键并清洗截断的详情。
    pub details: Vec<(String, String)>,
    /// 当前请求之后还在排队的请求数。
    pub queued: usize,
}

impl AuthView {
    pub fn active_identity(&self) -> Option<&AuthIdentity> {
        self.identities
            .get(self.selected_identity)
            .or_else(|| self.identities.first())
    }
}

/// Polkit 弹窗内的人脸识别状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolkitFaceState {
    Scanning(String),
    ConfirmReady,
    Fallback(String),
}

/// 后端 → GTK 主线程的事件。
#[derive(Debug, Clone)]
pub enum UiEvent {
    /// 开始展示一个新的认证请求；id 用于让 UI 把动作关联回当前请求。
    Show { id: u64, view: AuthView },
    /// 当前活动请求之后排队的请求数发生变化。
    QueueUpdated { id: u64, queued: usize },
    /// 红外人脸认证状态更新（扫描中 / 等待点击确认 / 回落密码）。
    FaceState { id: u64, state: PolkitFaceState },
    /// PAM 要求输入；label 来自 PAM 提示文本（空则 UI 用“密码”兜底）。
    Prompt {
        id: u64,
        label: String,
        secret: bool,
    },
    /// 已提交输入，正在等待 helper 返回。
    Busy { id: u64 },
    /// 信息 / 错误提示；critical 决定语义色。
    Message {
        id: u64,
        text: String,
        critical: bool,
    },
    /// 系统认证服务不可用：禁用提交，只允许关闭。
    Fatal { id: u64, text: String },
    /// 认证成功；UI 短暂显示成功态后自行隐藏。
    Success { id: u64 },
    /// 取消 / 失败后收起卡片。
    Close { id: u64 },
}

/// GTK 主线程 → 后端的动作。故意不实现 `Debug`，避免密码进入日志。
pub enum UiAction {
    Submit { id: u64, text: String },
    SelectIdentity { id: u64, index: usize },
    RetryFace { id: u64 },
    Cancel { id: u64 },
    Shutdown,
}

// ---------------------------------------------------------------------------
// 常量与 D-Bus 接口
// ---------------------------------------------------------------------------

const AGENT_PATH: &str = "/io/github/tomdan/PaPaPad/PolkitAgent";
const POLKIT_SERVICE: &str = "org.freedesktop.PolicyKit1";
const HELPER_SOCKET: &str = "/run/polkit/agent-helper.socket";

/// 等待队列上限（不含当前正在显示的请求）。
const MAX_QUEUED: usize = 32;
/// helper socket 首次连接 / 失败重建时，连续尝试次数（之后 Fatal，fail-closed）。
const MAX_HELPER_CONNECT_ATTEMPTS: u32 = 3;
/// helper 协议异常（EOF / 未知行 / 读写失败）连续次数（之后 Fatal，fail-closed）。
const MAX_HELPER_RECOVER_ERRORS: u32 = 3;
/// 单行 helper 输出的最大字节数，防止异常输入无限占用内存。
const MAX_HELPER_LINE: usize = 64 * 1024;
/// 展示给 UI 的文本清洗/截断上限。
const MAX_DETAILS_COUNT: usize = 16;
const MAX_DETAIL_KEY_CHARS: usize = 64;
const MAX_DETAIL_VALUE_CHARS: usize = 240;
const MAX_ACTION_ID_CHARS: usize = 160;
const MAX_MESSAGE_CHARS: usize = 240;
const MAX_PAM_PROMPT_CHARS: usize = 160;
const MAX_PAM_INFO_CHARS: usize = 300;
/// 成功态给 UI 的短暂停留时间；之后再展示队列中的下一个请求。
const SUCCESS_HOLD: Duration = Duration::from_millis(350);

const REGISTER_BACKOFF_INITIAL: Duration = Duration::from_millis(500);
const REGISTER_BACKOFF_MAX: Duration = Duration::from_secs(30);
/// 注册正常时，也周期性复核 polkitd owner 与 logind 显示会话。
const REGISTER_RECHECK: Duration = Duration::from_secs(5);

/// 自定义 D-Bus 错误。名字必须是 `org.freedesktop.PolicyKit1.Error.Cancelled` /
/// `org.freedesktop.PolicyKit1.Error.Failed`——调用方（polkitd）按名字判断。
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
enum AgentError {
    Cancelled(String),
    Failed(String),
    #[zbus(error)]
    ZBus(zbus::Error),
}

struct AgentInterface {
    shared: Arc<Shared>,
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl AgentInterface {
    /// `BeginAuthentication(s action_id, s message, s icon_name, a{ss} details, s cookie,
    /// a(sa{sv}) identities)` —— 在认证结束前一直挂起；成功返回空，取消/失败返回 D-Bus 错误。
    ///
    /// 注意：所有 `&self` 方法都不跨 `.await` 持有请求队列的锁；实际等待在独立 task 中完成，
    /// 所以 `CancelAuthentication` 可以并发到达。
    #[allow(clippy::too_many_arguments)]
    async fn begin_authentication(
        &self,
        action_id: String,
        message: String,
        icon_name: String,
        details: HashMap<String, String>,
        cookie: String,
        identities: Vec<(String, HashMap<String, zbus::OwnedVariant>)>,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(), AgentError> {
        verify_caller(connection, &header).await?;

        if !cookie_is_valid(&cookie) {
            warn!("拒绝 cookie 非法（空或含换行/NUL）的认证请求");
            return Err(AgentError::Failed("cookie 无效".to_string()));
        }

        let uid = current_uid();
        let passwd = read_system_file("/etc/passwd");
        let groups = read_system_file("/etc/group");
        let view = build_auth_view(
            action_id,
            message,
            icon_name,
            &details,
            &identities,
            uid,
            &passwd,
            &groups,
        )
        .map_err(|reason| {
            warn!(%reason, "拒绝认证请求");
            AgentError::Failed(reason)
        })?;
        let action_id_for_log = view.action_id.clone();

        let id = self.shared.next_id();
        let (request, done_rx) = Request::new(id, cookie, view);
        info!(id, action_id = %action_id_for_log, "收到认证请求");
        match self.shared.enqueue(request) {
            Err(admit_error) => {
                warn!(id, error = ?admit_error, "拒绝认证请求");
                return Err(AgentError::Failed(admit_error.message().to_string()));
            }
            Ok(Some((active_id, queued))) => {
                let _ = self.shared.events.try_send(UiEvent::QueueUpdated {
                    id: active_id,
                    queued,
                });
            }
            Ok(None) => {}
        }

        match done_rx.await {
            Ok(RequestOutcome::Success) => Ok(()),
            Ok(RequestOutcome::Cancelled) => Err(AgentError::Cancelled("认证已取消".to_string())),
            Ok(RequestOutcome::Failed(reason)) => Err(AgentError::Failed(reason)),
            // 请求 task 没有给出结果就消失：fail-closed。
            Err(_) => Err(AgentError::Failed("认证请求被意外中止".to_string())),
        }
    }

    /// `CancelAuthentication(s cookie)` —— 立即标记/移除对应请求，不等待 helper 收尾。
    async fn cancel_authentication(
        &self,
        cookie: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(), AgentError> {
        verify_caller(connection, &header).await?;
        match self.shared.cancel_cookie(&cookie, CancelOrigin::Polkit) {
            CancelEffect::ActiveSignalled(id) => {
                debug!(id, "polkitd 取消当前认证请求");
            }
            CancelEffect::RemovedQueued {
                request,
                active_queued,
            } => {
                debug!(id = request.id, "polkitd 取消排队中的认证请求");
                request.complete(RequestOutcome::Cancelled);
                if let Some((active_id, queued)) = active_queued {
                    let _ = self.shared.events.try_send(UiEvent::QueueUpdated {
                        id: active_id,
                        queued,
                    });
                }
            }
            CancelEffect::Unknown => {
                debug!("收到未知 cookie 的取消请求，忽略");
            }
        }
        Ok(())
    }
}

/// 只有当前 `org.freedesktop.PolicyKit1` 的 owner（即本机 polkitd）才能调用代理接口。
/// 不依赖“调用者 uid == 0”（polkitd 以 polkitd 用户运行）。
async fn verify_caller(
    connection: &zbus::Connection,
    header: &zbus::message::Header<'_>,
) -> Result<(), AgentError> {
    let Some(sender) = header.sender() else {
        warn!("拒绝缺少 sender 的 Polkit 代理调用");
        return Err(AgentError::Failed("拒绝：无法确认调用者".to_string()));
    };
    match owner_unique_name(connection).await {
        Ok(Some(owner)) if owner == sender.as_str() => Ok(()),
        Ok(Some(owner)) => {
            warn!(caller = sender.as_str(), %owner, "拒绝非 polkitd 的代理调用");
            Err(AgentError::Failed(
                "拒绝：调用者不是系统 polkitd".to_string(),
            ))
        }
        Ok(None) => {
            warn!("拒绝调用：polkitd 当前不在系统总线上");
            Err(AgentError::Failed(
                "拒绝：系统 polkitd 不在总线上".to_string(),
            ))
        }
        Err(error) => {
            warn!(%error, "查询 polkitd owner 失败");
            Err(AgentError::Failed("无法确认调用者身份".to_string()))
        }
    }
}

/// 查询 `org.freedesktop.PolicyKit1` 当前 owner 的唯一名；无 owner 时返回 `Ok(None)`。
async fn owner_unique_name(connection: &zbus::Connection) -> zbus::Result<Option<String>> {
    let result = connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(POLKIT_SERVICE,),
        )
        .await;
    match result {
        Ok(reply) => {
            let owner: String = reply.body().deserialize()?;
            if owner.is_empty() {
                Ok(None)
            } else {
                Ok(Some(owner))
            }
        }
        Err(zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.DBus.Error.NameHasNoOwner" =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

// ---------------------------------------------------------------------------
// 认证代理注册（polkitd Authority + logind 显示会话）
// ---------------------------------------------------------------------------

/// `org.freedesktop.PolicyKit1.Authority` 的注册/注销方法。
#[zbus::proxy(
    interface = "org.freedesktop.PolicyKit1.Authority",
    default_service = "org.freedesktop.PolicyKit1",
    default_path = "/org/freedesktop/PolicyKit1/Authority"
)]
trait Authority {
    fn register_authentication_agent(
        &self,
        subject: (String, HashMap<String, zbus::OwnedVariant>),
        locale: &str,
        object_path: &str,
    ) -> zbus::Result<()>;

    fn unregister_authentication_agent(
        &self,
        subject: (String, HashMap<String, zbus::OwnedVariant>),
        object_path: &str,
    ) -> zbus::Result<()>;
}

fn unix_session_subject(session_id: &str) -> (String, HashMap<String, zbus::OwnedVariant>) {
    let mut details = HashMap::new();
    details.insert(
        "session-id".to_string(),
        zbus::OwnedVariant::from(zbus::Str::from(session_id)),
    );
    ("unix-session".to_string(), details)
}

async fn register_agent(
    connection: &zbus::Connection,
    session_id: &str,
    locale: &str,
) -> zbus::Result<()> {
    let authority = AuthorityProxy::new(connection).await?;
    authority
        .register_authentication_agent(unix_session_subject(session_id), locale, AGENT_PATH)
        .await
}

async fn unregister_agent(connection: &zbus::Connection, session_id: &str) -> zbus::Result<()> {
    let authority = AuthorityProxy::new(connection).await?;
    authority
        .unregister_authentication_agent(unix_session_subject(session_id), AGENT_PATH)
        .await
}

/// `LC_ALL` > `LC_MESSAGES` > `LANG`，缺省 `en_US.UTF-8`。
fn system_locale() -> String {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim();
            if !value.is_empty() {
                return value.to_string();
            }
        }
    }
    "en_US.UTF-8".to_string()
}

fn current_uid() -> u32 {
    // getuid() 不会失败，也不修改 errno；这里只读取当前进程的真实 uid。
    unsafe { libc::getuid() }
}

/// 查询当前用户的 logind 显示会话（等价 `sd_uid_get_display`）：
/// `org.freedesktop.login1.User(_uid).Display` → `Session.Id`。
///
/// 关键：**不调用 `GetSessionByPID`**。systemd --user 服务 / niri 启动的子进程没有独立
/// login session，但 polkitd 对该场景会回退到用户的显示会话，因此这里也必须用显示会话。
async fn display_session_id(
    connection: &zbus::Connection,
    uid: u32,
) -> Result<Option<String>, String> {
    let user_path = format!("/org/freedesktop/login1/user/_{uid}");
    let user = zbus::Proxy::new(
        connection,
        "org.freedesktop.login1",
        user_path.as_str(),
        "org.freedesktop.login1.User",
    )
    .await
    .map_err(|error| format!("连接 logind User 对象失败：{error}"))?;
    // logind 的 User.Display 是 `(so)`：会话 id + 会话对象路径（没有显示会话时通常为
    // 空字符串/`/`）。不要按 `o` 读取，否则会因签名不匹配而永远注册不上。
    let display: (String, zbus::OwnedObjectPath) = user
        .get_property("Display")
        .await
        .map_err(|error| format!("读取 logind User.Display 失败：{error}"))?;
    let id = display.0.trim();
    if id.is_empty() || id == "/" || display.1.as_str() == "/" {
        return Ok(None);
    }
    Ok(Some(id.to_string()))
}

struct RegisteredAgent {
    owner: String,
    session_id: String,
}

/// 负责向 polkitd 注册、在 owner / 显示会话变化时重新注册；直到 shutdown 或连接断开。
async fn registration_loop(
    connection: zbus::Connection,
    shared: Arc<Shared>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let uid = current_uid();
    let locale = system_locale();
    let mut registered: Option<RegisteredAgent> = None;
    let mut last_owner: Option<String> = None;
    let mut backoff = REGISTER_BACKOFF_INITIAL;

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        let owner = match owner_unique_name(&connection).await {
            Ok(owner) => owner,
            Err(error) => {
                if connection.is_closed() {
                    break;
                }
                warn!(%error, "查询 polkitd owner 失败，退避重试");
                if wait_for_retry(&shared, &mut shutdown_rx, backoff).await {
                    break;
                }
                backoff = (backoff * 2).min(REGISTER_BACKOFF_MAX);
                continue;
            }
        };

        // polkitd owner 变化（重启 / 退出 / 被替换）意味着旧 owner 发起的请求已经无人接收，
        // 取消它们并关闭验证卡片，然后向新 owner 重新注册。
        if last_owner != owner {
            if last_owner.is_some() {
                info!(old_owner = ?last_owner, new_owner = ?owner, "polkitd owner 变化，取消未完成请求并重新注册");
                shared.cancel_all(CancelOrigin::Polkit);
            }
            last_owner = owner.clone();
        }

        let session_result = if owner.is_some() {
            display_session_id(&connection, uid).await
        } else {
            Ok(None)
        };

        let mut progress = false;
        match session_result {
            Err(error) => {
                warn!(%error, "查询当前用户显示会话失败，稍后重试");
            }
            Ok(session) => {
                match (owner.as_deref(), session, registered.take()) {
                    (None, _, existing) => {
                        if existing.is_some() {
                            info!("polkitd 不在系统总线上，清除认证代理注册状态");
                        }
                    }
                    (Some(owner_name), Some(session_id), existing) => match existing {
                        Some(reg) if reg.owner == owner_name && reg.session_id == session_id => {
                            registered = Some(reg);
                            progress = true;
                        }
                        existing => {
                            // 显示会话变化时旧注册仍挂在同一 owner 上：先注销旧 subject。
                            if let Some(reg) = existing {
                                if reg.owner == owner_name {
                                    match unregister_agent(&connection, &reg.session_id).await {
                                        Ok(()) => {
                                            debug!(session_id = %reg.session_id, "显示会话变化，已注销旧认证代理注册")
                                        }
                                        Err(error) => {
                                            debug!(%error, "注销旧认证代理注册失败")
                                        }
                                    }
                                }
                            }
                            match register_agent(&connection, &session_id, &locale).await {
                                Ok(()) => {
                                    info!(%session_id, "已向 polkitd 注册认证代理");
                                    registered = Some(RegisteredAgent {
                                        owner: owner_name.to_string(),
                                        session_id,
                                    });
                                    progress = true;
                                }
                                Err(error) => {
                                    warn!(%error, %session_id, "向 polkitd 注册认证代理失败，将退避重试");
                                }
                            }
                        }
                    },
                    (Some(owner_name), None, existing) => {
                        if let Some(reg) = existing {
                            if reg.owner == owner_name {
                                match unregister_agent(&connection, &reg.session_id).await {
                                    Ok(()) => debug!("当前用户没有显示会话，已注销认证代理"),
                                    Err(error) => debug!(%error, "注销认证代理失败"),
                                }
                            }
                        }
                        debug!("当前用户没有可用的显示会话，等待后重试");
                    }
                }
            }
        }

        if *shutdown_rx.borrow() {
            break;
        }
        let wait = if progress {
            backoff = REGISTER_BACKOFF_INITIAL;
            REGISTER_RECHECK
        } else {
            let current = backoff;
            backoff = (backoff * 2).min(REGISTER_BACKOFF_MAX);
            current
        };
        if wait_for_retry(&shared, &mut shutdown_rx, wait).await {
            break;
        }
        if connection.is_closed() {
            break;
        }
    }

    // 退出时尽力注销；连接若已断开，polkitd 会在连接关闭时自行清理。
    if let Some(reg) = registered.take() {
        match unregister_agent(&connection, &reg.session_id).await {
            Ok(()) => info!(session_id = %reg.session_id, "退出前已注销认证代理"),
            Err(error) => debug!(%error, "退出时注销认证代理失败（连接可能已断开）"),
        }
    }
    Ok(())
}

/// 等待下一轮注册复核；返回 `true` 表示已收到 shutdown。
async fn wait_for_retry(
    shared: &Shared,
    shutdown_rx: &mut watch::Receiver<bool>,
    delay: Duration,
) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(delay) => false,
        _ = shared.owner_changed.notified() => false,
        result = shutdown_rx.changed() => result.is_err() || *shutdown_rx.borrow(),
    }
}

async fn wait_or_shutdown(shutdown_rx: &mut watch::Receiver<bool>, delay: Duration) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(delay) => false,
        result = shutdown_rx.changed() => result.is_err() || *shutdown_rx.borrow(),
    }
}

/// 监听 `org.freedesktop.PolicyKit1` 的 `NameOwnerChanged`，唤醒注册循环立即复核。
async fn watch_polkit_owner(
    connection: zbus::Connection,
    shared: Arc<Shared>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    loop {
        if *shutdown_rx.borrow() {
            return;
        }
        let subscription = async {
            let dbus = zbus::fdo::DBusProxy::new(&connection).await?;
            dbus.receive_name_owner_changed_with_args(&[(0, POLKIT_SERVICE)])
                .await
        }
        .await;
        let mut stream = match subscription {
            Ok(stream) => stream,
            Err(error) => {
                debug!(%error, "订阅 polkitd NameOwnerChanged 失败，退避重试");
                if wait_or_shutdown(&mut shutdown_rx, Duration::from_secs(2)).await {
                    return;
                }
                continue;
            }
        };
        loop {
            tokio::select! {
                signal = stream.next() => match signal {
                    Some(_signal) => {
                        debug!("收到 polkitd NameOwnerChanged");
                        shared.owner_changed.notify_one();
                    }
                    None => break,
                },
                result = shutdown_rx.changed() => {
                    if result.is_err() || *shutdown_rx.borrow() {
                        return;
                    }
                }
            }
        }
        if wait_or_shutdown(&mut shutdown_rx, Duration::from_millis(500)).await {
            return;
        }
    }
}

/// 建立一次系统总线连接、导出自定义对象并运行注册循环；连接断开时返回，由上层重连。
async fn run_bus(shared: Arc<Shared>, shutdown_rx: watch::Receiver<bool>) -> Result<(), String> {
    let connection = zbus::connection::Builder::system()
        .serve_at(
            AGENT_PATH,
            AgentInterface {
                shared: shared.clone(),
            },
        )
        .build()
        .await
        .map_err(|error| format!("连接系统总线失败：{error}"))?;
    info!("已连接系统总线并导出 org.freedesktop.PolicyKit1.AuthenticationAgent");

    let watcher = tokio::spawn(watch_polkit_owner(
        connection.clone(),
        shared.clone(),
        shutdown_rx.clone(),
    ));
    let result = registration_loop(connection.clone(), shared.clone(), shutdown_rx.clone()).await;
    watcher.abort();
    if !*shutdown_rx.borrow() {
        // 与系统总线的连接断了：旧连接上的 BeginAuthentication 已无人接收，关闭对应卡片。
        info!("系统总线连接已断开，取消未完成的认证请求");
        shared.cancel_all(CancelOrigin::Polkit);
    }
    if result.is_ok() && *shutdown_rx.borrow() {
        return Ok(());
    }
    result
}

async fn dbus_supervisor(shared: Arc<Shared>, mut shutdown_rx: watch::Receiver<bool>) {
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        if let Err(error) = run_bus(shared.clone(), shutdown_rx.clone()).await {
            warn!(%error, "系统总线认证代理中止，稍后重连");
        }
        if *shutdown_rx.borrow() {
            break;
        }
        if wait_or_shutdown(&mut shutdown_rx, Duration::from_secs(2)).await {
            break;
        }
    }
}

// ---------------------------------------------------------------------------
// 请求队列（纯同步状态机，可单测）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CancelOrigin {
    User,
    Polkit,
}

/// 单个请求的最终结果（由请求 task 或队列取消路径写入）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum RequestOutcome {
    Success,
    Cancelled,
    Failed(String),
}

struct Request {
    id: u64,
    cookie: String,
    view: AuthView,
    done_tx: Mutex<Option<oneshot::Sender<RequestOutcome>>>,
}

impl Request {
    fn new(
        id: u64,
        cookie: String,
        view: AuthView,
    ) -> (Arc<Self>, oneshot::Receiver<RequestOutcome>) {
        let (done_tx, done_rx) = oneshot::channel();
        (
            Arc::new(Request {
                id,
                cookie,
                view,
                done_tx: Mutex::new(Some(done_tx)),
            }),
            done_rx,
        )
    }

    /// 只允许第一次完成生效；之后（例如 shutdown 与请求 task 竞争）静默忽略。
    fn complete(&self, outcome: RequestOutcome) {
        let sender = self
            .done_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(sender) = sender {
            if sender.send(outcome).is_err() {
                debug!(id = self.id, "认证结果无人接收（调用方已离开）");
            }
        }
    }
}

/// 请求 task 的有序输入动作（与 UI 提交保持顺序）。
enum RequestInput {
    Submit(Zeroizing<String>),
    SelectIdentity(usize),
    RetryFace,
}

struct ActiveRequest {
    request: Arc<Request>,
    cancel_tx: watch::Sender<Option<CancelOrigin>>,
    input_tx: UnboundedSender<RequestInput>,
}

/// 提升一个排队请求为当前展示的请求时返回的句柄。
struct Promotion {
    request: Arc<Request>,
    view: AuthView,
    cancel_rx: watch::Receiver<Option<CancelOrigin>>,
    input_rx: UnboundedReceiver<RequestInput>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AdmitError {
    DuplicateCookie,
    TooMany,
}

impl AdmitError {
    fn message(self) -> &'static str {
        match self {
            AdmitError::DuplicateCookie => "重复的认证 cookie",
            AdmitError::TooMany => "待处理的认证请求过多",
        }
    }
}

enum CancelEffect {
    ActiveSignalled(u64),
    RemovedQueued {
        request: Arc<Request>,
        active_queued: Option<(u64, usize)>,
    },
    Unknown,
}

/// 队列状态机：只做同步操作，不持有任何 future / 通道等待。
#[derive(Default)]
struct QueueState {
    queue: VecDeque<Arc<Request>>,
    active: Option<ActiveRequest>,
    by_cookie: HashMap<String, Arc<Request>>,
}

impl QueueState {
    /// 入队（包含当前活动请求在内的去重）。超过等待上限返回错误。
    /// 若当前已有活动请求，返回 `Ok(Some((active_id, queued_len)))` 供调用方刷新 UI。
    fn admit(&mut self, request: Arc<Request>) -> Result<Option<(u64, usize)>, AdmitError> {
        if self.by_cookie.contains_key(&request.cookie) {
            return Err(AdmitError::DuplicateCookie);
        }
        // 上限按“当前活动请求之后排队数”计算（最多 MAX_QUEUED 个等待者）。
        let waiting_after_admit = if self.active.is_some() {
            self.queue.len() + 1
        } else {
            // 队列中的第一个请求马上会被提升为 active，不计入等待数。
            self.queue.len()
        };
        if waiting_after_admit > MAX_QUEUED {
            return Err(AdmitError::TooMany);
        }
        self.by_cookie
            .insert(request.cookie.clone(), request.clone());
        self.queue.push_back(request);
        let active_queued = self
            .active
            .as_ref()
            .map(|active| (active.request.id, self.queue.len()));
        Ok(active_queued)
    }

    /// 当前没有活动请求时，取出队首并建立取消 / 输入通道。
    fn promote(&mut self) -> Option<Promotion> {
        if self.active.is_some() {
            return None;
        }
        let request = self.queue.pop_front()?;
        let (cancel_tx, cancel_rx) = watch::channel(None);
        let (input_tx, input_rx) = mpsc::unbounded_channel();
        let mut view = request.view.clone();
        view.queued = self.queue.len();
        self.active = Some(ActiveRequest {
            request: request.clone(),
            cancel_tx,
            input_tx,
        });
        Some(Promotion {
            request,
            view,
            cancel_rx,
            input_rx,
        })
    }

    /// polkitd `CancelAuthentication(cookie)`：活动请求置取消信号；排队请求立即移出并返回。
    fn cancel_cookie(&mut self, cookie: &str, origin: CancelOrigin) -> CancelEffect {
        let Some(request) = self.by_cookie.get(cookie).cloned() else {
            return CancelEffect::Unknown;
        };
        if let Some(active) = self
            .active
            .as_ref()
            .filter(|active| active.request.id == request.id)
        {
            signal_cancel(&active.cancel_tx, origin);
            return CancelEffect::ActiveSignalled(request.id);
        }
        self.by_cookie.remove(cookie);
        self.queue.retain(|queued| queued.id != request.id);
        let active_queued = self
            .active
            .as_ref()
            .map(|active| (active.request.id, self.queue.len()));
        CancelEffect::RemovedQueued {
            request,
            active_queued,
        }
    }

    /// UI 的 `Cancel { id }`：只接受当前活动请求，陈旧 id 返回 false。
    fn cancel_user(&mut self, id: u64) -> bool {
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        if active.request.id != id {
            return false;
        }
        signal_cancel(&active.cancel_tx, CancelOrigin::User);
        true
    }

    /// UI 的 `Submit` / `SelectIdentity` 路由：只有 id 与当前活动请求一致才返回输入通道。
    fn active_input(&self, id: u64) -> Option<UnboundedSender<RequestInput>> {
        self.active
            .as_ref()
            .filter(|active| active.request.id == id)
            .map(|active| active.input_tx.clone())
    }

    /// 当前请求结束：清理 active 与 cookie 映射。id 不匹配（已被 shutdown 清理）返回 false。
    fn finish_active(&mut self, id: u64) -> bool {
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.request.id == id)
        {
            if let Some(active) = self.active.take() {
                self.by_cookie.remove(&active.request.cookie);
            }
            true
        } else {
            false
        }
    }

    /// 移出所有排队请求（供 owner 变化 / shutdown 取消）。
    fn drain_queued(&mut self) -> Vec<Arc<Request>> {
        let drained: Vec<Arc<Request>> = self.queue.drain(..).collect();
        for request in &drained {
            self.by_cookie.remove(&request.cookie);
        }
        drained
    }

    /// shutdown 时清空全部请求，返回活动请求的取消发送端 / 活动请求 / 排队请求。
    #[allow(clippy::type_complexity)]
    fn take_all(
        &mut self,
    ) -> (
        Option<watch::Sender<Option<CancelOrigin>>>,
        Option<Arc<Request>>,
        Vec<Arc<Request>>,
    ) {
        let queued = self.drain_queued();
        let active = self.active.take();
        let mut cancel_tx = None;
        let mut active_request = None;
        if let Some(active) = active {
            self.by_cookie.remove(&active.request.cookie);
            cancel_tx = Some(active.cancel_tx);
            active_request = Some(active.request);
        }
        (cancel_tx, active_request, queued)
    }
}

fn signal_cancel(cancel_tx: &watch::Sender<Option<CancelOrigin>>, origin: CancelOrigin) {
    // 只记录第一次取消原因；后续取消不覆盖。
    let _ = cancel_tx.send_if_modified(|slot| {
        if slot.is_none() {
            *slot = Some(origin);
            true
        } else {
            false
        }
    });
}

// ---------------------------------------------------------------------------
// 共享状态与任务调度
// ---------------------------------------------------------------------------

struct Shared {
    events: Sender<UiEvent>,
    state: Mutex<QueueState>,
    dispatcher: Notify,
    owner_changed: Notify,
    shutdown_tx: watch::Sender<bool>,
    shutting_down: AtomicBool,
    next_id: AtomicU64,
}

impl Shared {
    fn new(events: Sender<UiEvent>, shutdown_tx: watch::Sender<bool>) -> Self {
        Shared {
            events,
            state: Mutex::new(QueueState::default()),
            dispatcher: Notify::new(),
            owner_changed: Notify::new(),
            shutdown_tx,
            shutting_down: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
        }
    }

    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn lock_state(&self) -> MutexGuard<'_, QueueState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn enqueue(&self, request: Arc<Request>) -> Result<Option<(u64, usize)>, AdmitError> {
        let result = self.lock_state().admit(request);
        if result.is_ok() {
            self.dispatcher.notify_one();
        }
        result
    }

    fn cancel_cookie(&self, cookie: &str, origin: CancelOrigin) -> CancelEffect {
        self.lock_state().cancel_cookie(cookie, origin)
    }

    fn cancel_user(&self, id: u64) -> bool {
        // 即使 UI 的 Cancel 先到、取消已由 polkit 触发，也返回 true 以记录为陈旧/已处理。
        self.lock_state().cancel_user(id)
    }

    fn active_input(&self, id: u64) -> Option<UnboundedSender<RequestInput>> {
        self.lock_state().active_input(id)
    }

    fn finish_active(&self, id: u64) {
        let changed = self.lock_state().finish_active(id);
        if changed {
            self.dispatcher.notify_one();
        }
    }

    /// polkitd owner 变化：排队请求立即 Cancelled；活动请求置取消信号（由请求 task 收尾）。
    fn cancel_all(&self, origin: CancelOrigin) {
        let (active_tx, queued) = {
            let mut state = self.lock_state();
            let queued = state.drain_queued();
            let active_tx = state.active.as_ref().map(|active| active.cancel_tx.clone());
            if let Some(cancel_tx) = &active_tx {
                signal_cancel(cancel_tx, origin);
            }
            (active_tx, queued)
        };
        let queued_count = queued.len();
        for request in queued {
            request.complete(RequestOutcome::Cancelled);
        }
        if active_tx.is_some() || queued_count > 0 {
            info!(
                active = active_tx.is_some(),
                queued = queued_count,
                "取消未完成的认证请求"
            );
            self.dispatcher.notify_one();
        }
    }

    /// UI 通道关闭 / 后端退出：立即让所有挂起请求失败（fail-closed），并唤醒注册循环注销。
    fn shutdown(&self, reason: &str) {
        if self.shutting_down.swap(true, Ordering::SeqCst) {
            return;
        }
        warn!(reason, "Polkit 认证代理后端开始关闭");
        let (cancel_tx, active, queued) = self.lock_state().take_all();
        for request in &queued {
            request.complete(RequestOutcome::Failed(reason.to_string()));
        }
        if let Some(request) = active {
            let _ = self.events.try_send(UiEvent::Close { id: request.id });
            request.complete(RequestOutcome::Failed(reason.to_string()));
        }
        if let Some(cancel_tx) = cancel_tx {
            signal_cancel(&cancel_tx, CancelOrigin::User);
        }
        let _ = self.shutdown_tx.send(true);
        self.dispatcher.notify_one();
        self.owner_changed.notify_one();
    }

    fn stop_requested(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    async fn send_event(&self, event: UiEvent) -> bool {
        self.events.send(event).await.is_ok()
    }
}

/// UI 动作泵：不做阻塞操作，只按当前 id 路由 Submit / SelectIdentity / Cancel / Shutdown。
async fn action_pump(shared: Arc<Shared>, mut actions: UnboundedReceiver<UiAction>) {
    while let Some(action) = actions.recv().await {
        if shared.stop_requested() {
            break;
        }
        match action {
            UiAction::Submit { id, text } => {
                // 收到即接管所有权并清零；即使 id 陈旧或请求已结束，也不会留下明文。
                let secret = Zeroizing::new(text);
                match shared.active_input(id) {
                    Some(input_tx) => {
                        if input_tx.send(RequestInput::Submit(secret)).is_err() {
                            debug!(id, "UI 提交未能送达请求 task（可能已结束）");
                        }
                    }
                    None => debug!(id, "忽略陈旧的 UI 提交"),
                }
            }
            UiAction::SelectIdentity { id, index } => match shared.active_input(id) {
                Some(input_tx) => {
                    if input_tx.send(RequestInput::SelectIdentity(index)).is_err() {
                        debug!(id, "UI 身份切换未能送达请求 task（可能已结束）");
                    }
                }
                None => debug!(id, "忽略陈旧的 UI 身份切换"),
            },
            UiAction::RetryFace { id } => match shared.active_input(id) {
                Some(input_tx) => {
                    if input_tx.send(RequestInput::RetryFace).is_err() {
                        debug!(id, "UI 重新刷脸未能送达请求 task（可能已结束）");
                    }
                }
                None => debug!(id, "忽略陈旧的 UI 重新刷脸"),
            },
            UiAction::Cancel { id } => {
                if shared.cancel_user(id) {
                    debug!(id, "用户取消当前认证请求");
                } else {
                    debug!(id, "忽略陈旧的 UI 取消");
                }
            }
            UiAction::Shutdown => {
                info!("收到 UI 退出通知，开始关闭 Polkit 认证代理后端");
                shared.shutdown("代理进程正在退出");
                return;
            }
        }
    }
    warn!("UI 动作通道已关闭，结束所有挂起的 Polkit 认证请求");
    shared.shutdown("界面已关闭");
}

/// 单活动请求调度器：把队列中的请求逐个提升并投递 `Show`。
async fn dispatcher(shared: Arc<Shared>, mut shutdown_rx: watch::Receiver<bool>) {
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        tokio::select! {
            _ = shared.dispatcher.notified() => {}
            result = shutdown_rx.changed() => {
                if result.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
        }
        loop {
            if *shutdown_rx.borrow() || shared.stop_requested() {
                break;
            }
            let promotion = shared.lock_state().promote();
            let Some(promotion) = promotion else {
                break;
            };
            let id = promotion.request.id;
            let auto_face = should_auto_face(&promotion.view.action_id);
            if !shared
                .send_event(UiEvent::Show {
                    id,
                    view: promotion.view,
                })
                .await
            {
                warn!(id, "无法投递 Show 事件，结束认证请求");
                promotion
                    .request
                    .complete(RequestOutcome::Failed("界面已关闭".to_string()));
                shared.finish_active(id);
                shared.shutdown("界面事件通道已关闭");
                return;
            }
            tokio::spawn(run_request_with_options(
                shared.clone(),
                promotion.request,
                promotion.cancel_rx,
                promotion.input_rx,
                PathBuf::from(HELPER_SOCKET),
                auto_face,
            ));
        }
    }
}

/// 结束请求并先让 UI 收起卡片。用于取消 / 失败（不用于成功）。
async fn close_and_finish(shared: &Shared, request: &Request, outcome: RequestOutcome) {
    let id = request.id;
    let close_sent = shared.send_event(UiEvent::Close { id }).await;
    request.complete(outcome);
    if close_sent {
        shared.finish_active(id);
    } else {
        shared.shutdown("界面事件通道已关闭");
    }
}

/// UI 事件通道发送失败：请求 fail-closed，并让后端退出。
async fn abort_for_ui(shared: &Shared, request: &Request) {
    request.complete(RequestOutcome::Failed("界面事件通道已关闭".to_string()));
    shared.shutdown("界面事件通道已关闭");
}

// ---------------------------------------------------------------------------
// 单个认证请求：helper 会话状态机
// ---------------------------------------------------------------------------

enum HelperOpenError {
    Cancelled,
    Failed(String),
}

enum HelperClose {
    Failure,
    Broken(String),
}

/// 判断 helper socket 文件是否存在且为 Unix socket（不真正连接，避免触发 systemd 激活与 PAM 计错）。
fn helper_socket_available(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.file_type().is_socket())
        .unwrap_or(false)
}

/// 打开 `/run/polkit/agent-helper.socket`（只连接，不 spawn、不回退 setuid），短暂重试。
/// 每次连接失败与等待之间都监听 cancel，保证取消可以立刻穿透。
async fn open_helper(
    socket_path: &Path,
    username: &str,
    cookie: &str,
    cancel_rx: &mut watch::Receiver<Option<CancelOrigin>>,
) -> Result<HelperSession, HelperOpenError> {
    let mut delay = Duration::from_millis(150);
    for attempt in 0..MAX_HELPER_CONNECT_ATTEMPTS {
        if cancel_rx.borrow().is_some() {
            return Err(HelperOpenError::Cancelled);
        }
        let connected = tokio::select! {
            result = UnixStream::connect(socket_path) => Some(result),
            result = cancel_rx.changed() => {
                if result.is_err() {
                    return Err(HelperOpenError::Cancelled);
                }
                None
            }
        };
        match connected {
            Some(Ok(stream)) => {
                return Ok(spawn_helper_session(
                    stream,
                    username.to_string(),
                    cookie.to_string(),
                ));
            }
            Some(Err(error)) => {
                debug!(%error, attempt, path = %socket_path.display(), "连接 polkit PAM helper socket 失败");
                if attempt + 1 >= MAX_HELPER_CONNECT_ATTEMPTS {
                    return Err(HelperOpenError::Failed(
                        "系统认证服务不可用，请稍后重试。".to_string(),
                    ));
                }
            }
            // 取消信号被消费但还没有 origin（只可能是发送端被丢弃）：下一轮顶部会返回。
            None => continue,
        }
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            result = cancel_rx.changed() => {
                if result.is_err() {
                    return Err(HelperOpenError::Cancelled);
                }
            }
        }
        delay = (delay * 2).min(Duration::from_secs(2));
    }
    Err(HelperOpenError::Failed(
        "系统认证服务不可用，请稍后重试。".to_string(),
    ))
}

fn should_auto_face(action_id: &str) -> bool {
    if action_id.starts_with("com.gundulabs.gaze.") {
        return false;
    }
    std::fs::read_to_string("/etc/pam.d/polkit-1")
        .map(|text| crate::backend::face::pam_file_has_gaze(&text))
        .unwrap_or(false)
}

fn is_face_confirm_prompt(label: &str, secret: bool) -> bool {
    if secret {
        return false;
    }
    let lower = label.trim().to_ascii_lowercase();
    lower.contains("face verified") && lower.contains("yes")
}

fn classify_gaze_info(text: &str) -> Option<PolkitFaceState> {
    let lower = text.trim().to_ascii_lowercase();
    if lower.contains("look at the camera") {
        Some(PolkitFaceState::Scanning("正在识别人脸…".to_string()))
    } else if lower.contains("too dark") || lower.contains("more light") {
        Some(PolkitFaceState::Scanning(
            "光线较暗，请稍靠近屏幕".to_string(),
        ))
    } else if lower.contains("face verified") {
        Some(PolkitFaceState::Scanning("人脸验证通过…".to_string()))
    } else if lower.contains("not recognized")
        || lower.contains("not detected")
        || lower.contains("timed out")
        || lower.contains("face unavailable")
    {
        Some(PolkitFaceState::Fallback(
            "未识别到人脸，请输入密码".to_string(),
        ))
    } else {
        None
    }
}

#[cfg(test)]
async fn run_request_with_socket(
    shared: Arc<Shared>,
    request: Arc<Request>,
    cancel_rx: watch::Receiver<Option<CancelOrigin>>,
    input_rx: UnboundedReceiver<RequestInput>,
    socket_path: PathBuf,
) {
    run_request_with_options(shared, request, cancel_rx, input_rx, socket_path, false).await;
}

async fn run_request_with_options(
    shared: Arc<Shared>,
    request: Arc<Request>,
    mut cancel_rx: watch::Receiver<Option<CancelOrigin>>,
    mut input_rx: UnboundedReceiver<RequestInput>,
    socket_path: PathBuf,
    auto_face: bool,
) {
    let id = request.id;
    let Some(initial_identity) = request.view.active_identity() else {
        close_and_finish(
            &shared,
            &request,
            RequestOutcome::Failed("没有可用的本机用户身份".to_string()),
        )
        .await;
        return;
    };
    let mut selected_username = initial_identity.username.clone();
    let cookie = request.cookie.clone();
    let mut session: Option<HelperSession> = None;
    let mut pending_first_secret: Option<Zeroizing<String>> = None;
    let mut awaiting_input = false;
    let mut want_face_connect = auto_face;
    let mut face_active = false;
    // 最近一次 PAM 提示。多步交互提交内容被拒绝（例如含换行）时，用它重新打开输入状态。
    let mut last_prompt: Option<(String, bool)> = None;
    let mut fatal = false;
    let mut recover_errors: u32 = 0;

    // 启动前只检查 socket 元数据而不连接：避免触发 systemd socket 激活与 PAM 会话。
    if !helper_socket_available(&socket_path) {
        warn!(id, path = %socket_path.display(), "PAM helper socket 不可用，进入 Fatal（未发起连接）");
        if !shared
            .send_event(UiEvent::Fatal {
                id,
                text: "系统认证服务不可用，请稍后重试。".to_string(),
            })
            .await
        {
            abort_for_ui(&shared, &request).await;
            return;
        }
        fatal = true;
    }

    loop {
        // 取消：关闭 helper、清空缓冲（丢弃 session/pending_first_secret），先 Close 再返回 Cancelled。
        // 例外：已经处于 Fatal（helper 不可用）时，用户关闭卡片返回 Failed；polkitd 取消仍返回
        // Cancelled，两者都不放行。
        let pending_cancel = *cancel_rx.borrow();
        if let Some(origin) = pending_cancel {
            drop(session.take());
            drop(pending_first_secret.take());
            let outcome = if fatal && origin == CancelOrigin::User {
                RequestOutcome::Failed("用户取消了认证".to_string())
            } else {
                RequestOutcome::Cancelled
            };
            close_and_finish(&shared, &request, outcome).await;
            return;
        }

        if fatal {
            // 禁用提交，只等待 UI Cancel / polkitd Cancel。忽略任何残留输入（密码会在 drop 时清零）。
            tokio::select! {
                result = cancel_rx.changed() => {
                    if result.is_err() {
                        close_and_finish(&shared, &request, RequestOutcome::Cancelled).await;
                        return;
                    }
                }
                action = input_rx.recv() => {
                    if action.is_none() {
                        request.complete(RequestOutcome::Failed("界面已关闭".to_string()));
                        shared.shutdown("界面事件通道已关闭");
                        return;
                    }
                }
            }
            continue;
        }

        // 启用自动刷脸时（非 Gaze 自身管理操作且 polkit-1 配置了 pam_gaze.so），主动打开 helper
        // 触发红外扫描；否则保持惰性连接直到用户提交密码。
        if session.is_none() && want_face_connect {
            want_face_connect = false;
            if !shared
                .send_event(UiEvent::FaceState {
                    id,
                    state: PolkitFaceState::Scanning("正在识别人脸…".to_string()),
                })
                .await
            {
                abort_for_ui(&shared, &request).await;
                return;
            }
            match open_helper(&socket_path, &selected_username, &cookie, &mut cancel_rx).await {
                Ok(opened) => {
                    session = Some(opened);
                    face_active = true;
                    awaiting_input = false;
                    last_prompt = None;
                }
                Err(HelperOpenError::Cancelled) => {
                    close_and_finish(&shared, &request, RequestOutcome::Cancelled).await;
                    return;
                }
                Err(HelperOpenError::Failed(message)) => {
                    warn!(id, "无法连接 PAM helper，显示 Fatal 并等待取消");
                    if !shared
                        .send_event(UiEvent::Fatal { id, text: message })
                        .await
                    {
                        abort_for_ui(&shared, &request).await;
                        return;
                    }
                    fatal = true;
                    continue;
                }
            }
        }

        // 惰性连接 PAM helper：用户未提交密码前绝不建立 socket 连接（防止 polkit 128-2 将
        // “未回答即取消/超时”误计为 PAM 失败导致 faillock 锁定，也允许零开销切换身份）。
        if session.is_none() {
            tokio::select! {
                biased;
                result = cancel_rx.changed() => {
                    if result.is_err() {
                        close_and_finish(&shared, &request, RequestOutcome::Cancelled).await;
                        return;
                    }
                    continue;
                }
                action = input_rx.recv() => match action {
                    Some(RequestInput::SelectIdentity(index)) => {
                        if let Some(identity) = request.view.identities.get(index) {
                            selected_username = identity.username.clone();
                            debug!(id, index, "已切换认证身份（尚未连接 helper）");
                        }
                        continue;
                    }
                    Some(RequestInput::RetryFace) => {
                        want_face_connect = true;
                        continue;
                    }
                    Some(RequestInput::Submit(secret)) => {
                        if !secret_is_safe(secret.as_str()) {
                            if !shared
                                .send_event(UiEvent::Message {
                                    id,
                                    text: "输入包含不允许的换行符，请重新输入。".to_string(),
                                    critical: true,
                                })
                                .await
                            {
                                abort_for_ui(&shared, &request).await;
                                return;
                            }
                            if !shared
                                .send_event(UiEvent::Prompt {
                                    id,
                                    label: String::new(),
                                    secret: true,
                                })
                                .await
                            {
                                abort_for_ui(&shared, &request).await;
                                return;
                            }
                            continue;
                        }
                        if !shared.send_event(UiEvent::Busy { id }).await {
                            abort_for_ui(&shared, &request).await;
                            return;
                        }
                        pending_first_secret = Some(secret);
                        match open_helper(&socket_path, &selected_username, &cookie, &mut cancel_rx).await {
                            Ok(opened) => {
                                session = Some(opened);
                                awaiting_input = false;
                                last_prompt = None;
                            }
                            Err(HelperOpenError::Cancelled) => {
                                drop(pending_first_secret.take());
                                close_and_finish(&shared, &request, RequestOutcome::Cancelled).await;
                                return;
                            }
                            Err(HelperOpenError::Failed(message)) => {
                                pending_first_secret = None;
                                warn!(id, "无法连接 PAM helper，显示 Fatal 并等待取消");
                                if !shared
                                    .send_event(UiEvent::Fatal { id, text: message })
                                    .await
                                {
                                    abort_for_ui(&shared, &request).await;
                                    return;
                                }
                                fatal = true;
                            }
                        }
                        continue;
                    }
                    None => {
                        request.complete(RequestOutcome::Failed("界面已关闭".to_string()));
                        shared.shutdown("界面事件通道已关闭");
                        return;
                    }
                }
            }
        }

        let mut helper_closed: Option<HelperClose> = None;
        let mut switch_identity: Option<String> = None;
        let mut retry_face = false;
        if let Some(session) = session.as_mut() {
            tokio::select! {
                // 取消优先：即使 helper 同时返回 SUCCESS，也先响应 polkitd/UI 的取消。
                biased;
                result = cancel_rx.changed() => {
                    if result.is_err() {
                        close_and_finish(&shared, &request, RequestOutcome::Cancelled).await;
                        return;
                    }
                    // Ok：回到循环顶部统一处理取消原因。
                }
                action = input_rx.recv() => match action {
                    Some(RequestInput::SelectIdentity(index)) => {
                        if let Some(identity) = request.view.identities.get(index) {
                            switch_identity = Some(identity.username.clone());
                        }
                    }
                    Some(RequestInput::RetryFace) => {
                        retry_face = true;
                    }
                    Some(RequestInput::Submit(secret)) => {
                        if awaiting_input {
                            if !secret_is_safe(secret.as_str()) {
                                let prompt = last_prompt
                                    .clone()
                                    .unwrap_or_else(|| (String::new(), true));
                                if !shared
                                    .send_event(UiEvent::Message {
                                        id,
                                        text: "输入包含不允许的换行符，请重新输入。".to_string(),
                                        critical: true,
                                    })
                                    .await
                                {
                                    abort_for_ui(&shared, &request).await;
                                    return;
                                }
                                if !shared
                                    .send_event(UiEvent::Prompt {
                                        id,
                                        label: prompt.0,
                                        secret: prompt.1,
                                    })
                                    .await
                                {
                                    abort_for_ui(&shared, &request).await;
                                    return;
                                }
                                awaiting_input = true;
                            } else {
                                awaiting_input = false;
                                if !shared.send_event(UiEvent::Busy { id }).await {
                                    abort_for_ui(&shared, &request).await;
                                    return;
                                }
                                if session.input_tx.send(secret).is_err() {
                                    // helper task 已结束：随后 events_rx 会给出 Broken/None。
                                    debug!(id, "向 PAM helper 提交输入失败");
                                }
                            }
                        } else if face_active {
                            // 刷脸扫描期间用户直接提交了密码：暂存，待回落密码提示时立即发送。
                            if !secret_is_safe(secret.as_str()) {
                                if !shared
                                    .send_event(UiEvent::Message {
                                        id,
                                        text: "输入包含不允许的换行符，请重新输入。".to_string(),
                                        critical: true,
                                    })
                                    .await
                                {
                                    abort_for_ui(&shared, &request).await;
                                    return;
                                }
                            } else {
                                pending_first_secret = Some(secret);
                                if !shared.send_event(UiEvent::Busy { id }).await {
                                    abort_for_ui(&shared, &request).await;
                                    return;
                                }
                            }
                        }
                        // 非等待输入时收到的提交直接丢弃（Zeroizing 清零）。
                    }
                    None => {
                        request.complete(RequestOutcome::Failed("界面已关闭".to_string()));
                        shared.shutdown("界面事件通道已关闭");
                        return;
                    }
                },
                event = session.events_rx.recv() => match event {
                    Some(HelperEvent::Prompt { label, secret }) => {
                        recover_errors = 0;
                        if is_face_confirm_prompt(&label, secret) {
                            drop(pending_first_secret.take());
                            face_active = false;
                            awaiting_input = true;
                            last_prompt = Some((label, false));
                            if !shared
                                .send_event(UiEvent::FaceState {
                                    id,
                                    state: PolkitFaceState::ConfirmReady,
                                })
                                .await
                            {
                                abort_for_ui(&shared, &request).await;
                                return;
                            }
                        } else {
                            if face_active && pending_first_secret.is_none() && secret {
                                face_active = false;
                                if !shared
                                    .send_event(UiEvent::FaceState {
                                        id,
                                        state: PolkitFaceState::Fallback(
                                            "未识别到人脸，请输入密码".to_string(),
                                        ),
                                    })
                                    .await
                                {
                                    abort_for_ui(&shared, &request).await;
                                    return;
                                }
                            } else {
                                face_active = false;
                            }
                            last_prompt = Some((label.clone(), secret));
                            if let Some(first) = pending_first_secret.take() {
                                if secret {
                                    awaiting_input = false;
                                    if session.input_tx.send(first).is_err() {
                                        debug!(id, "向 PAM helper 提交首个输入失败");
                                    }
                                } else {
                                    // 非常规 PAM 首个提示不是隐藏密码：丢弃/清零预输入并把可见提示交给用户。
                                    drop(first);
                                    awaiting_input = true;
                                    if !shared
                                        .send_event(UiEvent::Prompt { id, label, secret: false })
                                        .await
                                    {
                                        abort_for_ui(&shared, &request).await;
                                        return;
                                    }
                                }
                            } else {
                                awaiting_input = true;
                                if !shared
                                    .send_event(UiEvent::Prompt { id, label, secret })
                                    .await
                                {
                                    abort_for_ui(&shared, &request).await;
                                    return;
                                }
                            }
                        }
                    }
                    Some(HelperEvent::Info { text, critical }) => {
                        recover_errors = 0;
                        if let Some(state) = classify_gaze_info(&text) {
                            face_active = matches!(state, PolkitFaceState::Scanning(_));
                            if !shared.send_event(UiEvent::FaceState { id, state }).await {
                                abort_for_ui(&shared, &request).await;
                                return;
                            }
                        } else if !shared
                            .send_event(UiEvent::Message { id, text, critical })
                            .await
                        {
                            abort_for_ui(&shared, &request).await;
                            return;
                        }
                    }
                    Some(HelperEvent::Failure) => {
                        awaiting_input = false;
                        helper_closed = Some(HelperClose::Failure);
                    }
                    Some(HelperEvent::Broken(reason)) => {
                        awaiting_input = false;
                        helper_closed = Some(HelperClose::Broken(reason));
                    }
                    Some(HelperEvent::Success) => {
                        drop(pending_first_secret.take());
                        // helper 已经向 polkitd 发出 AuthenticationAgentResponse，这里只结束
                        // BeginAuthentication，不再重复发响应、也不发 Close（UI 自行短暂显示成功态）。
                        if !shared.send_event(UiEvent::Success { id }).await {
                            // UI 事件通道关闭：按“发送失败”fail-closed 结束，不声称成功。
                            request.complete(RequestOutcome::Failed(
                                "界面事件通道已关闭".to_string(),
                            ));
                            shared.shutdown("界面事件通道已关闭");
                            return;
                        }
                        request.complete(RequestOutcome::Success);
                        // 给 UI 留出成功态展示时间，再提升下一个排队请求，避免互相覆盖。
                        tokio::time::sleep(SUCCESS_HOLD).await;
                        shared.finish_active(id);
                        return;
                    }
                    None => {
                        awaiting_input = false;
                        helper_closed = Some(HelperClose::Broken(
                            "认证服务已关闭连接".to_string(),
                        ));
                    }
                }
            }
        }

        if retry_face {
            session = None;
            pending_first_secret = None;
            awaiting_input = false;
            face_active = false;
            last_prompt = None;
            want_face_connect = true;
            continue;
        }

        if let Some(username) = switch_identity {
            selected_username = username;
            session = None;
            pending_first_secret = None;
            awaiting_input = false;
            face_active = false;
            last_prompt = None;
            debug!(id, "认证会话中途切换身份，已关闭旧 helper 并等待新输入");
            if !shared
                .send_event(UiEvent::Prompt {
                    id,
                    label: String::new(),
                    secret: true,
                })
                .await
            {
                abort_for_ui(&shared, &request).await;
                return;
            }
            continue;
        }

        if let Some(closed) = helper_closed {
            // 丢弃 session 会 abort helper task 并关闭 socket；回到外层循环后不自动重连，
            // 等用户真正再次提交时才建立新会话。
            session = None;
            pending_first_secret = None;
            awaiting_input = false;
            face_active = false;
            last_prompt = None;
            match closed {
                HelperClose::Failure => {
                    recover_errors = 0;
                    if !shared
                        .send_event(UiEvent::Message {
                            id,
                            text: "密码不正确，请重试。".to_string(),
                            critical: true,
                        })
                        .await
                    {
                        abort_for_ui(&shared, &request).await;
                        return;
                    }
                    if !shared
                        .send_event(UiEvent::Prompt {
                            id,
                            label: String::new(),
                            secret: true,
                        })
                        .await
                    {
                        abort_for_ui(&shared, &request).await;
                        return;
                    }
                }
                HelperClose::Broken(reason) => {
                    recover_errors = recover_errors.saturating_add(1);
                    warn!(id, %reason, recover_errors, "PAM helper 会话异常");
                    if recover_errors >= MAX_HELPER_RECOVER_ERRORS {
                        if !shared
                            .send_event(UiEvent::Fatal {
                                id,
                                text: "系统认证服务异常，请稍后重试。".to_string(),
                            })
                            .await
                        {
                            abort_for_ui(&shared, &request).await;
                            return;
                        }
                        fatal = true;
                    } else {
                        if !shared
                            .send_event(UiEvent::Message {
                                id,
                                text: "系统认证服务异常，请重试。".to_string(),
                                critical: true,
                            })
                            .await
                        {
                            abort_for_ui(&shared, &request).await;
                            return;
                        }
                        if !shared
                            .send_event(UiEvent::Prompt {
                                id,
                                label: String::new(),
                                secret: true,
                            })
                            .await
                        {
                            abort_for_ui(&shared, &request).await;
                            return;
                        }
                    }
                }
            }
            continue;
        }
    }
}

// ---------------------------------------------------------------------------
// PAM helper 行协议
// ---------------------------------------------------------------------------

/// 解析后的 helper 协议行（文本已按 `g_strcompress` 反转义）。
#[derive(Debug, PartialEq, Eq)]
enum HelperLine {
    Prompt { label: String, secret: bool },
    ErrorMsg(String),
    TextInfo(String),
    Success,
    Failure,
    Unknown,
}

/// 反转义 `\n` `\t` `\r` `\b` `\f` `\v` `\\` `\"`、1–3 位八进制；未知转义保留字符本身，
/// 末尾孤立反斜杠丢弃，与 GLib `g_strcompress()` 一致。遇到 NUL（含 `\0` / `\400`）按 C
/// 字符串语义截断。
fn unescape_g_strcompress(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        let byte = input[index];
        if byte == 0 {
            break;
        }
        if byte != b'\\' {
            out.push(byte);
            index += 1;
            continue;
        }
        index += 1;
        let Some(&escaped) = input.get(index) else {
            // 末尾孤立反斜杠：GLib 会告警并丢弃。
            break;
        };
        let simple = match escaped {
            b'b' => Some(0x08u8),
            b'f' => Some(0x0c),
            b'n' => Some(b'\n'),
            b'r' => Some(b'\r'),
            b't' => Some(b'\t'),
            b'v' => Some(0x0b),
            b'\\' => Some(b'\\'),
            b'"' => Some(b'"'),
            _ => None,
        };
        if let Some(value) = simple {
            if value == 0 {
                break;
            }
            out.push(value);
            index += 1;
        } else if (b'0'..=b'7').contains(&escaped) {
            let mut value: u16 = 0;
            let mut digits = 0;
            while digits < 3 {
                let Some(&digit) = input.get(index) else {
                    break;
                };
                if !(b'0'..=b'7').contains(&digit) {
                    break;
                }
                value = value * 8 + u16::from(digit - b'0');
                index += 1;
                digits += 1;
            }
            let value = (value & 0xff) as u8;
            if value == 0 {
                break;
            }
            out.push(value);
        } else {
            if escaped == 0 {
                break;
            }
            out.push(escaped);
            index += 1;
        }
    }
    out
}

fn unescape_text(raw: &[u8]) -> String {
    String::from_utf8_lossy(&unescape_g_strcompress(raw)).into_owned()
}

fn trim_line_end(mut raw: &[u8]) -> &[u8] {
    while let Some((&last, rest)) = raw.split_last() {
        if last == b'\n' || last == b'\r' {
            raw = rest;
        } else {
            break;
        }
    }
    raw
}

/// 匹配 helper 命令前缀：`COMMAND`（空文本）或 `COMMAND <text>`。
fn strip_helper_command<'a>(line: &'a [u8], command: &[u8]) -> Option<&'a [u8]> {
    if line == command {
        Some(&[])
    } else if line.len() > command.len() && line.starts_with(command) && line[command.len()] == b' '
    {
        Some(&line[command.len() + 1..])
    } else {
        None
    }
}

/// 解析 helper stdout 的一行（原样字节，可带 `\n` / `\r\n`）。
fn parse_helper_line(raw: &[u8]) -> HelperLine {
    let line = trim_line_end(raw);
    if line == b"SUCCESS" {
        return HelperLine::Success;
    }
    if line == b"FAILURE" {
        return HelperLine::Failure;
    }
    if let Some(rest) = strip_helper_command(line, b"PAM_PROMPT_ECHO_OFF") {
        return HelperLine::Prompt {
            label: sanitize_single_line(&unescape_text(rest), MAX_PAM_PROMPT_CHARS),
            secret: true,
        };
    }
    if let Some(rest) = strip_helper_command(line, b"PAM_PROMPT_ECHO_ON") {
        return HelperLine::Prompt {
            label: sanitize_single_line(&unescape_text(rest), MAX_PAM_PROMPT_CHARS),
            secret: false,
        };
    }
    if let Some(rest) = strip_helper_command(line, b"PAM_ERROR_MSG") {
        return HelperLine::ErrorMsg(sanitize_multiline(&unescape_text(rest), MAX_PAM_INFO_CHARS));
    }
    if let Some(rest) = strip_helper_command(line, b"PAM_TEXT_INFO") {
        return HelperLine::TextInfo(sanitize_multiline(&unescape_text(rest), MAX_PAM_INFO_CHARS));
    }
    HelperLine::Unknown
}

#[derive(Debug, PartialEq, Eq)]
enum HelperEvent {
    Prompt { label: String, secret: bool },
    Info { text: String, critical: bool },
    Failure,
    Success,
    Broken(String),
}

struct HelperSession {
    input_tx: UnboundedSender<Zeroizing<String>>,
    events_rx: UnboundedReceiver<HelperEvent>,
    task: JoinHandle<()>,
}

impl Drop for HelperSession {
    fn drop(&mut self) {
        // 关闭 socket（丢弃 task）即是取消 helper 会话：helper 读端 EOF 后会退出，
        // 不向 PAM 注入假输入、不伪造响应。
        self.task.abort();
    }
}

fn spawn_helper_session(stream: UnixStream, username: String, cookie: String) -> HelperSession {
    let (read_half, write_half) = stream.into_split();
    let (input_tx, input_rx) = mpsc::unbounded_channel();
    let (events_tx, events_rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(helper_session_task(
        read_half, write_half, username, cookie, input_rx, events_tx,
    ));
    HelperSession {
        input_tx,
        events_rx,
        task,
    }
}

async fn write_helper_line(write_half: &mut OwnedWriteHalf, line: &[u8]) -> std::io::Result<()> {
    write_half.write_all(line).await?;
    write_half.write_all(b"\n").await?;
    write_half.flush().await
}

/// helper 会话 task：先写 `用户名\n`、`cookie\n`，之后同时转发用户输入与读取协议行。
async fn helper_session_task(
    read_half: OwnedReadHalf,
    mut write_half: OwnedWriteHalf,
    username: String,
    cookie: String,
    mut input_rx: UnboundedReceiver<Zeroizing<String>>,
    events_tx: UnboundedSender<HelperEvent>,
) {
    if let Err(error) = write_helper_line(&mut write_half, username.as_bytes()).await {
        debug!(%error, "向 PAM helper 写入用户名失败");
        let _ = events_tx.send(HelperEvent::Broken("无法向认证服务发送请求".to_string()));
        return;
    }
    if let Err(error) = write_helper_line(&mut write_half, cookie.as_bytes()).await {
        debug!(%error, "向 PAM helper 写入 cookie 失败");
        let _ = events_tx.send(HelperEvent::Broken("无法向认证服务发送请求".to_string()));
        return;
    }

    let mut reader = BufReader::new(read_half);
    let mut line_buf: Vec<u8> = Vec::with_capacity(256);
    loop {
        tokio::select! {
            input = input_rx.recv() => match input {
                Some(secret) => {
                    // 纵深防御：请求 task 已拒绝换行，这里再兜底一次，绝不向行协议注入多行。
                    if !secret_is_safe(secret.as_str()) {
                        debug!("拒绝包含换行符的 PAM helper 输入");
                        let _ = events_tx.send(HelperEvent::Broken(
                            "输入包含不允许的字符".to_string(),
                        ));
                        return;
                    }
                    // secret 在本分支结束时 drop 并清零；协议注入已由请求 task 拒绝换行。
                    if let Err(error) = write_helper_line(&mut write_half, secret.as_bytes()).await {
                        debug!(%error, "向 PAM helper 写入用户输入失败");
                        let _ = events_tx.send(HelperEvent::Broken(
                            "无法向认证服务提交输入".to_string(),
                        ));
                        return;
                    }
                }
                None => return,
            },
            read = read_helper_line(&mut reader, &mut line_buf) => match read {
                Ok(0) => {
                    let _ = events_tx.send(HelperEvent::Broken(
                        "认证服务已关闭连接".to_string(),
                    ));
                    return;
                }
                Ok(_) => {
                    let parsed = parse_helper_line(&line_buf);
                    line_buf.clear();
                    let event = match parsed {
                        HelperLine::Prompt { label, secret } => {
                            HelperEvent::Prompt { label, secret }
                        }
                        HelperLine::ErrorMsg(text) => {
                            HelperEvent::Info { text, critical: true }
                        }
                        HelperLine::TextInfo(text) => {
                            HelperEvent::Info { text, critical: false }
                        }
                        HelperLine::Success => {
                            let _ = events_tx.send(HelperEvent::Success);
                            return;
                        }
                        HelperLine::Failure => {
                            let _ = events_tx.send(HelperEvent::Failure);
                            return;
                        }
                        HelperLine::Unknown => {
                            let _ = events_tx.send(HelperEvent::Broken(
                                "认证服务返回了无法识别的响应".to_string(),
                            ));
                            return;
                        }
                    };
                    if events_tx.send(event).is_err() {
                        return;
                    }
                }
                Err(error) => {
                    debug!(%error, "读取 PAM helper 输出失败");
                    let _ = events_tx.send(HelperEvent::Broken(
                        "读取认证服务失败".to_string(),
                    ));
                    return;
                }
            }
        }
    }
}

/// 读取一行并限制单行大小（含换行符）；返回 0 表示 EOF。
async fn read_helper_line(
    reader: &mut BufReader<OwnedReadHalf>,
    buf: &mut Vec<u8>,
) -> std::io::Result<usize> {
    buf.clear();
    let mut limited = reader.take((MAX_HELPER_LINE + 1) as u64);
    let read = limited.read_until(b'\n', buf).await?;
    if read > MAX_HELPER_LINE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "认证服务响应过长",
        ));
    }
    Ok(read)
}

/// 用户输入只允许单行：拒绝换行 / 回车 / NUL（避免向 helper 行协议注入）；空密码允许原样提交。
fn secret_is_safe(secret: &str) -> bool {
    !secret.contains(['\n', '\r', '\0'])
}

/// 将换行/制表/控制字符规整为单行纯文本，并按字符数截断（超长加 `…`）。
fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .filter_map(|ch| match ch {
            '\r' | '\n' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect();
    truncate_with_ellipsis(cleaned.trim(), max_chars)
}

/// 保留 `\n` 换行、去除其余控制字符（如 `\r` / ANSI 转义 / 响铃），并按字符数截断。
fn sanitize_multiline(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|ch| *ch == '\n' || !ch.is_control())
        .collect();
    truncate_with_ellipsis(cleaned.trim(), max_chars)
}

fn truncate_with_ellipsis(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

// ---------------------------------------------------------------------------
// 身份 / details / 用户信息（纯函数，可单测）
// ---------------------------------------------------------------------------

struct PasswdEntry {
    name: String,
    uid: u32,
    gid: u32,
}

/// 只接受 `unix-user` + `uid`(u32)，且必须在 `/etc/passwd` 中能解析出用户名。
/// 收集全部去重后的可用身份；当前 uid 在列表中则选中其下标，否则选 0。无可用身份返回 `None`。
fn collect_identities(
    identities: &[(String, HashMap<String, zbus::OwnedVariant>)],
    current_uid: u32,
    passwd: &str,
    groups: &str,
) -> Option<(Vec<AuthIdentity>, usize)> {
    let users = parse_passwd(passwd);
    let mut candidates: Vec<AuthIdentity> = Vec::new();
    for (kind, details) in identities {
        if kind != "unix-user" {
            continue;
        }
        let Some(uid) = details.get("uid").and_then(owned_uid) else {
            continue;
        };
        let Some(entry) = users.iter().find(|entry| entry.uid == uid) else {
            continue;
        };
        if candidates.iter().any(|candidate| candidate.uid == uid) {
            continue;
        }
        candidates.push(AuthIdentity {
            username: entry.name.clone(),
            uid,
            is_admin: is_admin_member(&entry.name, entry.gid, groups),
        });
    }
    if candidates.is_empty() {
        return None;
    }
    let selected = candidates
        .iter()
        .position(|candidate| candidate.uid == current_uid)
        .unwrap_or(0);
    Some((candidates, selected))
}

fn owned_uid(value: &zbus::OwnedVariant) -> Option<u32> {
    match &**value {
        zbus::Variant::U32(uid) => Some(*uid),
        _ => None,
    }
}

fn parse_passwd(contents: &str) -> Vec<PasswdEntry> {
    contents
        .lines()
        .filter_map(|line| {
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let mut fields = line.splitn(7, ':');
            let name = fields.next()?;
            let _password = fields.next()?;
            let uid = fields.next()?.parse::<u32>().ok()?;
            let gid = fields.next()?.parse::<u32>().ok()?;
            if name.is_empty() {
                return None;
            }
            Some(PasswdEntry {
                name: name.to_string(),
                uid,
                gid,
            })
        })
        .collect()
}

/// `/etc/group` 中 wheel / sudo / admin 组（按成员列表或主 gid）判断管理员；仅用于展示。
fn is_admin_member(username: &str, primary_gid: u32, groups: &str) -> bool {
    for line in groups.lines() {
        let mut fields = line.splitn(4, ':');
        let Some(name) = fields.next() else {
            continue;
        };
        if !matches!(name, "wheel" | "sudo" | "admin") {
            continue;
        }
        let Some(_password) = fields.next() else {
            continue;
        };
        let Some(gid) = fields.next().and_then(|gid| gid.parse::<u32>().ok()) else {
            continue;
        };
        let members = fields.next().unwrap_or("");
        if gid == primary_gid || members.split(',').any(|member| member.trim() == username) {
            return true;
        }
    }
    false
}

/// 过滤所有 `polkit.*` 保留键，按 key 排序并限制数量、清洗与截断后以纯文本传给 UI。
fn filter_details(details: &HashMap<String, String>) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = details
        .iter()
        .filter(|(key, _)| !key.starts_with("polkit."))
        .map(|(key, value)| {
            (
                sanitize_single_line(key, MAX_DETAIL_KEY_CHARS),
                sanitize_single_line(value, MAX_DETAIL_VALUE_CHARS),
            )
        })
        .collect();
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    entries.truncate(MAX_DETAILS_COUNT);
    entries
}

fn build_auth_view(
    action_id: String,
    message: String,
    icon_name: String,
    details: &HashMap<String, String>,
    identities: &[(String, HashMap<String, zbus::OwnedVariant>)],
    current_uid: u32,
    passwd: &str,
    groups: &str,
) -> Result<AuthView, String> {
    let Some((identities, selected_identity)) =
        collect_identities(identities, current_uid, passwd, groups)
    else {
        return Err("没有可用的本机用户身份".to_string());
    };
    Ok(AuthView {
        action_id: sanitize_single_line(&action_id, MAX_ACTION_ID_CHARS),
        message: sanitize_single_line(&message, MAX_MESSAGE_CHARS),
        icon_name,
        identities,
        selected_identity,
        details: filter_details(details),
        queued: 0,
    })
}

fn cookie_is_valid(cookie: &str) -> bool {
    !cookie.is_empty() && !cookie.contains(['\n', '\r', '\0'])
}

fn read_system_file(path: &str) -> String {
    match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) => {
            warn!(%error, path, "读取本机用户数据库失败");
            String::new()
        }
    }
}

// ---------------------------------------------------------------------------
// 线程与运行时入口
// ---------------------------------------------------------------------------

/// 在独立线程上启动 tokio 运行时并承载认证代理，不占用 GTK 主线程。
/// 返回线程句柄以便进程退出时等待 `UnregisterAuthenticationAgent` 完成（有超时保护）。
pub fn spawn(
    events: Sender<UiEvent>,
    actions: UnboundedReceiver<UiAction>,
) -> Option<thread::JoinHandle<()>> {
    let builder = thread::Builder::new().name("papapad-polkit-backend".into());
    match builder.spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("papapad-polkit-tokio")
            .build();
        match runtime {
            Ok(runtime) => runtime.block_on(run(events, actions)),
            Err(error) => error!(%error, "创建 Polkit 后端 tokio 运行时失败"),
        }
    }) {
        Ok(handle) => Some(handle),
        Err(error) => {
            error!(%error, "启动 Polkit 后端线程失败");
            None
        }
    }
}

/// 监听 `SIGTERM` / `SIGINT`：优雅关闭后端（注销认证代理并通知 UI 退出）。
async fn watch_unix_signals(shared: Arc<Shared>, mut shutdown_rx: watch::Receiver<bool>) {
    use tokio::signal::unix::{SignalKind, signal};

    let mut sigterm = match signal(SignalKind::terminate()) {
        Ok(stream) => stream,
        Err(error) => {
            warn!(%error, "注册 SIGTERM 监听器失败");
            return;
        }
    };
    let mut sigint = match signal(SignalKind::interrupt()) {
        Ok(stream) => stream,
        Err(error) => {
            warn!(%error, "注册 SIGINT 监听器失败");
            return;
        }
    };

    tokio::select! {
        _ = sigterm.recv() => {
            info!("收到 SIGTERM，开始优雅关闭 Polkit 认证代理");
            shared.shutdown("收到终止信号");
        }
        _ = sigint.recv() => {
            info!("收到 SIGINT，开始优雅关闭 Polkit 认证代理");
            shared.shutdown("收到中断信号");
        }
        _ = shutdown_rx.changed() => {}
    }
}

async fn run(events: Sender<UiEvent>, actions: UnboundedReceiver<UiAction>) {
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let shared = Arc::new(Shared::new(events, shutdown_tx));
    info!("Polkit 认证代理后端启动");

    let signals = tokio::spawn(watch_unix_signals(shared.clone(), shutdown_rx.clone()));
    let pump = tokio::spawn(action_pump(shared.clone(), actions));
    let dispatch = tokio::spawn(dispatcher(shared.clone(), shutdown_rx.clone()));
    let supervisor = tokio::spawn(dbus_supervisor(shared.clone(), shutdown_rx.clone()));

    let mut wait_rx = shutdown_rx.clone();
    while !*wait_rx.borrow() {
        if wait_rx.changed().await.is_err() {
            break;
        }
    }

    // 给 D-Bus 任务留一点时间尽力 UnregisterAuthenticationAgent，然后结束运行时。
    let _ = tokio::time::timeout(Duration::from_millis(1500), supervisor).await;
    signals.abort();
    pump.abort();
    dispatch.abort();
    info!("Polkit 认证代理后端已退出");
}

// ---------------------------------------------------------------------------
// 单元测试（不依赖真实 system bus / polkitd / logind）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    fn identity(uid: u32) -> (String, HashMap<String, zbus::OwnedVariant>) {
        let mut details = HashMap::new();
        details.insert("uid".to_string(), zbus::OwnedVariant::from(uid));
        ("unix-user".to_string(), details)
    }

    fn passwd_entries() -> &'static str {
        "root:x:0:0:root:/root:/bin/bash\n\
         alice:x:1000:1000:Alice:/home/alice:/bin/bash\n\
         bob:x:1001:1001:Bob:/home/bob:/bin/bash\n\
         broken:x:notanumber:1:x:/:/bin/sh\n"
    }

    fn groups_entries() -> &'static str {
        "root:x:0:\n\
         wheel:x:10:alice\n\
         sudo:x:27:\n\
         admin:x:33:bob\n\
         other:x:99:alice\n"
    }

    fn test_request(id: u64, cookie: &str) -> (Arc<Request>, oneshot::Receiver<RequestOutcome>) {
        let view = AuthView {
            action_id: "org.example.test".to_string(),
            message: "需要验证".to_string(),
            icon_name: String::new(),
            identities: vec![AuthIdentity {
                username: "alice".to_string(),
                uid: 1000,
                is_admin: true,
            }],
            selected_identity: 0,
            details: Vec::new(),
            queued: 0,
        };
        Request::new(id, cookie.to_string(), view)
    }

    fn temp_socket_path(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "papapad-polkit-test-{}-{tag}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        path
    }

    // ----- helper 协议 -----

    #[test]
    fn unescape_matches_g_strcompress_semantics() {
        assert_eq!(unescape_g_strcompress(b"a\\nb"), b"a\nb");
        assert_eq!(unescape_g_strcompress(b"a\\tb"), b"a\tb");
        assert_eq!(unescape_g_strcompress(b"a\\303\\251b"), b"a\xc3\xa9b");
        assert_eq!(unescape_g_strcompress(b"a\\101b"), b"aAb");
        assert_eq!(unescape_g_strcompress(b"a\\1b"), b"a\x01b");
        assert_eq!(unescape_g_strcompress(b"a\\qb"), b"aqb");
        assert_eq!(unescape_g_strcompress(b"a\\"), b"a");
        assert_eq!(unescape_g_strcompress(b"a\\\\b"), b"a\\b");
        assert_eq!(unescape_g_strcompress(b"a\\\"b"), b"a\"b");
        assert_eq!(unescape_g_strcompress(b"a\\0b"), b"a");
        assert_eq!(unescape_g_strcompress(b"a\\0777b"), b"a?7b");
        assert_eq!(unescape_g_strcompress(b"\\777x"), [0xff, b'x']);
        assert_eq!(unescape_g_strcompress(b"\\400x"), Vec::<u8>::new());
        assert_eq!(unescape_g_strcompress(b"\\378x"), [0x1f, b'8', b'x']);
        assert_eq!(unescape_g_strcompress(b"\\8"), b"8");
    }

    #[test]
    fn parse_helper_lines_and_escapes() {
        assert_eq!(
            parse_helper_line(b"PAM_PROMPT_ECHO_OFF Password: "),
            HelperLine::Prompt {
                label: "Password:".to_string(),
                secret: true
            }
        );
        assert_eq!(
            parse_helper_line(b"PAM_PROMPT_ECHO_OFF Password:\\n"),
            HelperLine::Prompt {
                label: "Password:".to_string(),
                secret: true
            }
        );
        assert_eq!(
            parse_helper_line(b"PAM_PROMPT_ECHO_ON Username: "),
            HelperLine::Prompt {
                label: "Username:".to_string(),
                secret: false
            }
        );
        assert_eq!(
            parse_helper_line(b"PAM_ERROR_MSG Login\\nfailed"),
            HelperLine::ErrorMsg("Login\nfailed".to_string())
        );
        assert_eq!(
            parse_helper_line(b"PAM_TEXT_INFO Info"),
            HelperLine::TextInfo("Info".to_string())
        );
        assert_eq!(parse_helper_line(b"SUCCESS\n"), HelperLine::Success);
        assert_eq!(parse_helper_line(b"FAILURE\r\n"), HelperLine::Failure);
        assert_eq!(
            parse_helper_line(b"PAM_PROMPT_ECHO_OFF"),
            HelperLine::Prompt {
                label: String::new(),
                secret: true
            }
        );
        assert_eq!(
            parse_helper_line(b"PAM_PROMPT_ECHO_OFFX"),
            HelperLine::Unknown
        );
        assert_eq!(parse_helper_line(b"PAM_UNKNOWN text"), HelperLine::Unknown);
        assert_eq!(parse_helper_line(b""), HelperLine::Unknown);
    }

    #[test]
    fn secret_input_is_single_line_and_empty_is_allowed() {
        assert!(secret_is_safe(""));
        assert!(secret_is_safe("correct horse battery staple"));
        assert!(!secret_is_safe("line1\nline2"));
        assert!(!secret_is_safe("line1\rline2"));
        assert!(!secret_is_safe("nul\0inside"));
    }

    #[tokio::test]
    async fn helper_task_handshake_prompt_and_success() {
        let (client, server) = UnixStream::pair().expect("socketpair");
        let (server_read, mut server_write) = server.into_split();
        let mut server_reader = BufReader::new(server_read);

        let (input_tx, input_rx) = mpsc::unbounded_channel();
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let (client_read, client_write) = client.into_split();
        let task = tokio::spawn(helper_session_task(
            client_read,
            client_write,
            "alice".to_string(),
            "cookie-1".to_string(),
            input_rx,
            events_tx,
        ));

        let mut line = String::new();
        server_reader.read_line(&mut line).await.unwrap();
        assert_eq!(line, "alice\n");
        line.clear();
        server_reader.read_line(&mut line).await.unwrap();
        assert_eq!(line, "cookie-1\n");

        server_write
            .write_all(b"PAM_PROMPT_ECHO_OFF Password: \n")
            .await
            .unwrap();
        server_write.flush().await.unwrap();

        match events_rx.recv().await {
            Some(HelperEvent::Prompt { label, secret }) => {
                assert_eq!(label, "Password:");
                assert!(secret);
            }
            other => panic!("unexpected helper event: {other:?}"),
        }

        input_tx.send(Zeroizing::new("s3cr3t".to_string())).unwrap();
        line.clear();
        server_reader.read_line(&mut line).await.unwrap();
        assert_eq!(line, "s3cr3t\n");

        // 多步 PAM：错误信息（转义换行）+ 第二个提示。
        server_write
            .write_all(b"PAM_ERROR_MSG Wrong\\npassword\nPAM_PROMPT_ECHO_OFF Password: \n")
            .await
            .unwrap();
        server_write.flush().await.unwrap();
        match events_rx.recv().await {
            Some(HelperEvent::Info { text, critical }) => {
                assert_eq!(text, "Wrong\npassword");
                assert!(critical);
            }
            other => panic!("unexpected helper event: {other:?}"),
        }
        match events_rx.recv().await {
            Some(HelperEvent::Prompt { label, secret }) => {
                assert_eq!(label, "Password:");
                assert!(secret);
            }
            other => panic!("unexpected helper event: {other:?}"),
        }
        input_tx
            .send(Zeroizing::new("second-secret".to_string()))
            .unwrap();
        line.clear();
        server_reader.read_line(&mut line).await.unwrap();
        assert_eq!(line, "second-secret\n");

        server_write.write_all(b"SUCCESS\n").await.unwrap();
        server_write.flush().await.unwrap();
        assert_eq!(events_rx.recv().await, Some(HelperEvent::Success));
        task.await.unwrap();
    }

    #[test]
    fn agent_error_names_match_polkit() {
        use zbus::DBusError as _;
        assert_eq!(
            AgentError::Cancelled("x".to_string()).name().as_str(),
            "org.freedesktop.PolicyKit1.Error.Cancelled"
        );
        assert_eq!(
            AgentError::Failed("x".to_string()).name().as_str(),
            "org.freedesktop.PolicyKit1.Error.Failed"
        );
    }

    #[test]
    fn interface_introspection_matches_polkit_contract() {
        use zbus::object_server::Interface;

        let (events, _events_rx) = async_channel::unbounded::<UiEvent>();
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        let interface = AgentInterface {
            shared: Arc::new(Shared::new(events, shutdown_tx)),
        };
        assert_eq!(
            AgentInterface::name().as_str(),
            "org.freedesktop.PolicyKit1.AuthenticationAgent"
        );
        let mut xml = String::new();
        interface.introspect_to_writer(&mut xml, 0);
        for expected in [
            "<method name=\"BeginAuthentication\">",
            "<arg name=\"action_id\" type=\"s\" direction=\"in\"/>",
            "<arg name=\"message\" type=\"s\" direction=\"in\"/>",
            "<arg name=\"icon_name\" type=\"s\" direction=\"in\"/>",
            "<arg name=\"details\" type=\"a{ss}\" direction=\"in\"/>",
            "<arg name=\"cookie\" type=\"s\" direction=\"in\"/>",
            "<arg name=\"identities\" type=\"a(sa{sv})\" direction=\"in\"/>",
            "<method name=\"CancelAuthentication\">",
        ] {
            assert!(
                xml.contains(expected),
                "introspection 缺少 {expected}:\n{xml}"
            );
        }
        // BeginAuthentication 的参数顺序必须严格与 polkit 一致。
        let begin = xml
            .find("<method name=\"BeginAuthentication\">")
            .expect("BeginAuthentication");
        let cancel = xml
            .find("<method name=\"CancelAuthentication\">")
            .expect("CancelAuthentication");
        let begin_xml = &xml[begin..cancel];
        let positions: Vec<usize> = [
            "name=\"action_id\"",
            "name=\"message\"",
            "name=\"icon_name\"",
            "name=\"details\"",
            "name=\"cookie\"",
            "name=\"identities\"",
        ]
        .into_iter()
        .map(|arg| begin_xml.find(arg).expect("arg present"))
        .collect();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    }

    // ----- 身份与 details -----

    #[test]
    fn identity_prefers_current_uid_then_first_usable() {
        let identities = vec![identity(1001), identity(1000)];
        let (list, selected) =
            collect_identities(&identities, 1000, passwd_entries(), groups_entries())
                .expect("current user present");
        assert_eq!(list.len(), 2);
        assert_eq!(list[selected].username, "alice");
        assert_eq!(list[selected].uid, 1000);
        assert!(list[selected].is_admin);

        let (list, selected) =
            collect_identities(&identities, 4242, passwd_entries(), groups_entries())
                .expect("fall back to first usable");
        assert_eq!(selected, 0);
        assert_eq!(list[selected].username, "bob");
        assert_eq!(list[selected].uid, 1001);
        assert!(list[selected].is_admin);
    }

    #[test]
    fn identity_ignores_non_unix_user_and_unknown_uid() {
        let identities = vec![
            ("unix-group".to_string(), {
                let mut details = HashMap::new();
                details.insert("gid".to_string(), zbus::OwnedVariant::from(10u32));
                details
            }),
            identity(5555),
            identity(1000),
            identity(1000),
        ];
        let (list, selected) =
            collect_identities(&identities, 4242, passwd_entries(), groups_entries())
                .expect("should skip unknown uid");
        assert_eq!(list.len(), 1);
        assert_eq!(list[selected].username, "alice");
        assert!(
            collect_identities(&[identity(5555)], 4242, passwd_entries(), groups_entries())
                .is_none()
        );
        assert!(collect_identities(&[], 0, passwd_entries(), groups_entries()).is_none());
    }

    #[test]
    fn identity_without_admin_groups_is_not_admin() {
        let (list, selected) = collect_identities(
            &[identity(1000)],
            1000,
            passwd_entries(),
            "wheel:x:10:\nsudo:x:27:\nadmin:x:33:\n",
        )
        .unwrap();
        assert!(!list[selected].is_admin);
    }

    #[test]
    fn details_filter_drops_polkit_reserved_keys_and_sorts() {
        let mut details = HashMap::new();
        details.insert("polkit.message".to_string(), "secret".to_string());
        details.insert("polkit.gettext_domain".to_string(), "polkit".to_string());
        details.insert("device".to_string(), "/dev/nvme0n1".to_string());
        details.insert("action".to_string(), "mount".to_string());
        let filtered = filter_details(&details);
        assert_eq!(
            filtered,
            vec![
                ("action".to_string(), "mount".to_string()),
                ("device".to_string(), "/dev/nvme0n1".to_string()),
            ]
        );
    }

    #[test]
    fn details_and_text_sanitization_truncates_and_strips_controls() {
        let mut details = HashMap::new();
        for index in 0..20 {
            details.insert(format!("k{index:02}"), format!("val\n\x07{index}"));
        }
        let filtered = filter_details(&details);
        assert_eq!(filtered.len(), MAX_DETAILS_COUNT);
        assert_eq!(filtered[0].0, "k00");
        assert_eq!(filtered[0].1, "val 0");

        let long_single = sanitize_single_line(&"a".repeat(200), 10);
        assert_eq!(long_single.chars().count(), 10);
        assert!(long_single.ends_with('…'));

        let multi = sanitize_multiline("line1\r\n\x1bline2\x07", 50);
        assert_eq!(multi, "line1\nline2");
    }

    #[test]
    fn build_auth_view_rejects_when_no_usable_identity() {
        let details = HashMap::new();
        let error = build_auth_view(
            "org.example".into(),
            "msg".into(),
            "icon".into(),
            &details,
            &[identity(5555)],
            1000,
            passwd_entries(),
            groups_entries(),
        )
        .unwrap_err();
        assert!(error.contains("身份"));
    }

    // ----- 队列 / 取消状态机 -----

    #[test]
    fn queue_is_fifo_and_only_one_active() {
        let mut state = QueueState::default();
        assert_eq!(state.queue.len(), 0);

        let (a, _a_rx) = test_request(1, "cookie-a");
        let (b, _b_rx) = test_request(2, "cookie-b");
        let (c, _c_rx) = test_request(3, "cookie-c");
        state.admit(a).unwrap();
        state.admit(b).unwrap();
        state.admit(c).unwrap();
        assert_eq!(state.queue.len(), 3);

        let first = state.promote().expect("first request");
        assert_eq!(first.request.id, 1);
        assert_eq!(first.view.queued, 2);
        assert!(
            state.promote().is_none(),
            "only one active request at a time"
        );
        assert!(state.active_input(1).is_some());
        assert!(
            state.active_input(2).is_none(),
            "queued request cannot receive input"
        );

        assert!(state.finish_active(1));
        let second = state.promote().expect("second request");
        assert_eq!(second.request.id, 2);
        assert_eq!(second.view.queued, 1);
        assert!(!state.finish_active(1), "stale id is ignored");
    }

    #[test]
    fn queue_rejects_duplicate_cookie() {
        let mut state = QueueState::default();
        let (a, _a_rx) = test_request(1, "cookie-a");
        state.admit(a).unwrap();
        let (duplicate, _dup_rx) = test_request(2, "cookie-a");
        assert_eq!(
            state.admit(duplicate).unwrap_err(),
            AdmitError::DuplicateCookie
        );
        assert_eq!(state.queue.len(), 1);
    }

    #[test]
    fn queue_caps_waiting_requests_but_keeps_active() {
        let mut state = QueueState::default();
        let mut receivers = Vec::new();
        for index in 0..=MAX_QUEUED {
            let (request, receiver) = test_request(index as u64 + 1, &format!("cookie-{index}"));
            state.admit(request).unwrap();
            receivers.push(receiver);
        }
        let first = state.promote().expect("first request");
        assert_eq!(first.request.id, 1);
        assert_eq!(state.queue.len(), MAX_QUEUED);

        let (too_many, _too_many_rx) = test_request(999, "cookie-too-many");
        assert_eq!(state.admit(too_many).unwrap_err(), AdmitError::TooMany);
        assert_eq!(state.queue.len(), MAX_QUEUED);
        drop(receivers);
    }

    #[test]
    fn cancel_queued_request_completes_immediately_without_touching_active() {
        let mut state = QueueState::default();
        let (a, _a_rx) = test_request(1, "cookie-a");
        let (b, mut b_rx) = test_request(2, "cookie-b");
        let (c, _c_rx) = test_request(3, "cookie-c");
        state.admit(a).unwrap();
        state.admit(b).unwrap();
        state.admit(c).unwrap();
        let first = state.promote().unwrap();
        assert_eq!(first.request.id, 1);

        match state.cancel_cookie("cookie-b", CancelOrigin::Polkit) {
            CancelEffect::RemovedQueued {
                request,
                active_queued,
            } => {
                assert_eq!(request.id, 2);
                assert_eq!(active_queued, Some((1, 1)));
                request.complete(RequestOutcome::Cancelled);
            }
            _ => panic!("queued request should be removed"),
        }
        assert_eq!(b_rx.try_recv().unwrap(), RequestOutcome::Cancelled);
        assert!(state.active.is_some(), "active request is unaffected");
        assert_eq!(state.queue.len(), 1);
        assert!(matches!(
            state.cancel_cookie("cookie-b", CancelOrigin::Polkit),
            CancelEffect::Unknown
        ));

        assert!(state.finish_active(1));
        let second = state.promote().expect("skip removed queued request");
        assert_eq!(second.request.id, 3);
    }

    #[test]
    fn cancel_active_request_signals_watch_and_ui_actions_route_by_id() {
        let mut state = QueueState::default();
        let (a, _a_rx) = test_request(1, "cookie-a");
        let (b, _b_rx) = test_request(2, "cookie-b");
        state.admit(a).unwrap();
        state.admit(b).unwrap();
        let promotion = state.promote().unwrap();
        let cancel_rx = promotion.cancel_rx;
        assert!(cancel_rx.borrow().is_none());

        assert!(!state.cancel_user(999), "stale UI cancel id is ignored");
        assert!(
            state.active_input(2).is_none(),
            "stale UI submit id is ignored"
        );
        assert!(state.cancel_user(1));
        assert_eq!(*cancel_rx.borrow(), Some(CancelOrigin::User));

        // 第一次取消原因保留，后续 polkit 取消不覆盖。
        assert!(matches!(
            state.cancel_cookie("cookie-a", CancelOrigin::Polkit),
            CancelEffect::ActiveSignalled(1)
        ));
        assert_eq!(*cancel_rx.borrow(), Some(CancelOrigin::User));
        assert!(state.finish_active(1));
    }

    #[test]
    fn cancel_all_clears_queue_and_signals_active() {
        let (events, _events_rx) = async_channel::unbounded::<UiEvent>();
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        let shared = Shared::new(events, shutdown_tx);

        let (a, mut a_rx) = test_request(1, "cookie-a");
        let (b, mut b_rx) = test_request(2, "cookie-b");
        let (c, mut c_rx) = test_request(3, "cookie-c");
        shared.enqueue(a).unwrap();
        shared.enqueue(b).unwrap();
        shared.enqueue(c.clone()).unwrap();
        let promotion = shared.lock_state().promote().expect("active request");
        let cancel_rx = promotion.cancel_rx;

        shared.cancel_all(CancelOrigin::Polkit);

        assert_eq!(*cancel_rx.borrow(), Some(CancelOrigin::Polkit));
        assert_eq!(b_rx.try_recv().unwrap(), RequestOutcome::Cancelled);
        assert_eq!(c_rx.try_recv().unwrap(), RequestOutcome::Cancelled);
        assert!(
            a_rx.try_recv().is_err(),
            "active request is completed by its task"
        );
        assert_eq!(shared.lock_state().queue.len(), 0);
    }

    #[test]
    fn queue_updates_active_count_on_admit_and_queued_cancel() {
        let mut state = QueueState::default();
        let (a, _a_rx) = test_request(1, "cookie-a");
        let (b, _b_rx) = test_request(2, "cookie-b");
        let (c, _c_rx) = test_request(3, "cookie-c");

        assert_eq!(state.admit(a).unwrap(), None);
        let first = state.promote().unwrap();
        assert_eq!(first.request.id, 1);

        assert_eq!(state.admit(b).unwrap(), Some((1, 1)));
        assert_eq!(state.admit(c).unwrap(), Some((1, 2)));

        match state.cancel_cookie("cookie-b", CancelOrigin::Polkit) {
            CancelEffect::RemovedQueued {
                request,
                active_queued,
            } => {
                assert_eq!(request.id, 2);
                assert_eq!(active_queued, Some((1, 1)));
            }
            _ => panic!("expected queued removal"),
        }
    }

    // ----- 惰性 helper 连接、多身份切换与 faillock 绕过 -----

    #[tokio::test]
    async fn cancel_before_submit_never_connects_helper() {
        let path = temp_socket_path("cancel-before-submit");
        let listener = tokio::net::UnixListener::bind(&path).expect("bind mock socket");
        let (events, events_rx) = async_channel::unbounded::<UiEvent>();
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        let shared = Arc::new(Shared::new(events, shutdown_tx));

        let (request, done_rx) = test_request(1, "cookie-lazy");
        shared.enqueue(request).unwrap();
        let promotion = shared.lock_state().promote().unwrap();
        let task = tokio::spawn(run_request_with_socket(
            shared.clone(),
            promotion.request,
            promotion.cancel_rx,
            promotion.input_rx,
            path.clone(),
        ));

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(shared.cancel_user(1));
        assert_eq!(done_rx.await.unwrap(), RequestOutcome::Cancelled);
        task.await.unwrap();

        assert!(matches!(events_rx.try_recv(), Ok(UiEvent::Close { id: 1 })));
        let accepted = tokio::time::timeout(Duration::from_millis(50), listener.accept()).await;
        assert!(
            accepted.is_err(),
            "helper socket must not be connected before Submit"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn lazy_submit_retry_and_success_via_mock_helper() {
        let path = temp_socket_path("lazy-retry");
        let listener = tokio::net::UnixListener::bind(&path).expect("bind mock socket");
        let (events, events_rx) = async_channel::unbounded::<UiEvent>();
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        let shared = Arc::new(Shared::new(events, shutdown_tx));

        let (request, done_rx) = test_request(1, "cookie-retry");
        shared.enqueue(request).unwrap();
        let promotion = shared.lock_state().promote().unwrap();
        let input_tx = shared.active_input(1).unwrap();
        let task = tokio::spawn(run_request_with_socket(
            shared.clone(),
            promotion.request,
            promotion.cancel_rx,
            promotion.input_rx,
            path.clone(),
        ));

        // 第一次提交错误密码 → FAILURE，不立即重连。
        input_tx
            .send(RequestInput::Submit(Zeroizing::new("wrong".to_string())))
            .unwrap();
        let (conn1, _) = listener.accept().await.unwrap();
        let (r1, mut w1) = conn1.into_split();
        let mut r1 = BufReader::new(r1);
        let mut line = String::new();
        r1.read_line(&mut line).await.unwrap();
        assert_eq!(line, "alice\n");
        line.clear();
        r1.read_line(&mut line).await.unwrap();
        assert_eq!(line, "cookie-retry\n");
        w1.write_all(b"PAM_PROMPT_ECHO_OFF Password:\n")
            .await
            .unwrap();
        w1.flush().await.unwrap();
        line.clear();
        r1.read_line(&mut line).await.unwrap();
        assert_eq!(line, "wrong\n");
        w1.write_all(b"FAILURE\n").await.unwrap();
        w1.flush().await.unwrap();

        assert!(matches!(events_rx.recv().await, Ok(UiEvent::Busy { id: 1 })));
        assert!(matches!(
            events_rx.recv().await,
            Ok(UiEvent::Message {
                id: 1,
                critical: true,
                ..
            })
        ));
        assert!(matches!(
            events_rx.recv().await,
            Ok(UiEvent::Prompt {
                id: 1,
                secret: true,
                ..
            })
        ));

        // 确认 FAILURE 后没有自动发起第二次连接。
        let premature = tokio::time::timeout(Duration::from_millis(80), listener.accept()).await;
        assert!(
            premature.is_err(),
            "helper must not auto-reconnect after FAILURE"
        );

        // 第二次提交正确密码 → SUCCESS。
        input_tx
            .send(RequestInput::Submit(Zeroizing::new("right".to_string())))
            .unwrap();
        let (conn2, _) = listener.accept().await.unwrap();
        let (r2, mut w2) = conn2.into_split();
        let mut r2 = BufReader::new(r2);
        line.clear();
        r2.read_line(&mut line).await.unwrap();
        assert_eq!(line, "alice\n");
        line.clear();
        r2.read_line(&mut line).await.unwrap();
        assert_eq!(line, "cookie-retry\n");
        w2.write_all(b"PAM_PROMPT_ECHO_OFF Password:\n")
            .await
            .unwrap();
        w2.flush().await.unwrap();
        line.clear();
        r2.read_line(&mut line).await.unwrap();
        assert_eq!(line, "right\n");
        w2.write_all(b"SUCCESS\n").await.unwrap();
        w2.flush().await.unwrap();

        assert!(matches!(events_rx.recv().await, Ok(UiEvent::Busy { id: 1 })));
        assert!(matches!(
            events_rx.recv().await,
            Ok(UiEvent::Success { id: 1 })
        ));
        assert_eq!(done_rx.await.unwrap(), RequestOutcome::Success);
        task.await.unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn select_identity_uses_chosen_user_without_opening_default_helper() {
        let path = temp_socket_path("select-identity");
        let listener = tokio::net::UnixListener::bind(&path).expect("bind mock socket");
        let (events, events_rx) = async_channel::unbounded::<UiEvent>();
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        let shared = Arc::new(Shared::new(events, shutdown_tx));

        let view = AuthView {
            action_id: "org.example.multi".to_string(),
            message: "选择账户".to_string(),
            icon_name: String::new(),
            identities: vec![
                AuthIdentity {
                    username: "bob".to_string(),
                    uid: 1001,
                    is_admin: true,
                },
                AuthIdentity {
                    username: "alice".to_string(),
                    uid: 1000,
                    is_admin: true,
                },
            ],
            selected_identity: 1,
            details: Vec::new(),
            queued: 0,
        };
        let (request, done_rx) = Request::new(1, "cookie-multi".to_string(), view);
        shared.enqueue(request).unwrap();
        let promotion = shared.lock_state().promote().unwrap();
        let input_tx = shared.active_input(1).unwrap();
        let task = tokio::spawn(run_request_with_socket(
            shared.clone(),
            promotion.request,
            promotion.cancel_rx,
            promotion.input_rx,
            path.clone(),
        ));

        input_tx.send(RequestInput::SelectIdentity(0)).unwrap();
        input_tx
            .send(RequestInput::Submit(Zeroizing::new("bobpw".to_string())))
            .unwrap();

        let (conn, _) = listener.accept().await.unwrap();
        let (r, mut w) = conn.into_split();
        let mut r = BufReader::new(r);
        let mut line = String::new();
        r.read_line(&mut line).await.unwrap();
        assert_eq!(line, "bob\n");
        line.clear();
        r.read_line(&mut line).await.unwrap();
        assert_eq!(line, "cookie-multi\n");
        w.write_all(b"PAM_PROMPT_ECHO_OFF Password:\n")
            .await
            .unwrap();
        w.flush().await.unwrap();
        line.clear();
        r.read_line(&mut line).await.unwrap();
        assert_eq!(line, "bobpw\n");
        w.write_all(b"SUCCESS\n").await.unwrap();
        w.flush().await.unwrap();

        assert!(matches!(events_rx.recv().await, Ok(UiEvent::Busy { id: 1 })));
        assert!(matches!(
            events_rx.recv().await,
            Ok(UiEvent::Success { id: 1 })
        ));
        assert_eq!(done_rx.await.unwrap(), RequestOutcome::Success);
        task.await.unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn missing_helper_socket_enters_fatal_before_input() {
        let path = temp_socket_path("missing-socket");
        let (events, events_rx) = async_channel::unbounded::<UiEvent>();
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        let shared = Arc::new(Shared::new(events, shutdown_tx));

        let (request, done_rx) = test_request(1, "cookie-missing");
        shared.enqueue(request).unwrap();
        let promotion = shared.lock_state().promote().unwrap();
        let task = tokio::spawn(run_request_with_socket(
            shared.clone(),
            promotion.request,
            promotion.cancel_rx,
            promotion.input_rx,
            path,
        ));

        assert!(matches!(
            events_rx.recv().await,
            Ok(UiEvent::Fatal { id: 1, .. })
        ));
        assert!(shared.cancel_user(1));
        assert!(matches!(done_rx.await.unwrap(), RequestOutcome::Failed(_)));
        task.await.unwrap();
    }

    #[test]
    fn shutdown_fails_all_pending_and_signals_active() {
        let (events, _events_rx) = async_channel::unbounded::<UiEvent>();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let shared = Shared::new(events, shutdown_tx);

        let (a, mut a_rx) = test_request(1, "cookie-a");
        let (b, mut b_rx) = test_request(2, "cookie-b");
        shared.enqueue(a).unwrap();
        shared.enqueue(b).unwrap();
        let promotion = shared.lock_state().promote().expect("active request");
        let cancel_rx = promotion.cancel_rx;

        shared.shutdown("测试关闭");

        assert!(shared.stop_requested());
        assert!(
            matches!(a_rx.try_recv().unwrap(), RequestOutcome::Failed(reason) if reason.contains("测试关闭"))
        );
        assert!(
            matches!(b_rx.try_recv().unwrap(), RequestOutcome::Failed(reason) if reason.contains("测试关闭"))
        );
        assert_eq!(*cancel_rx.borrow(), Some(CancelOrigin::User));
        assert!(shutdown_rx.has_changed().unwrap());
        assert!(shared.lock_state().active.is_none());
        assert_eq!(shared.lock_state().queue.len(), 0);

        // 幂等：第二次关闭不会 panic / 覆盖已完成结果。
        shared.shutdown("再次关闭");
    }

    #[test]
    fn should_auto_face_skips_gaze_admin_actions() {
        assert!(!should_auto_face("com.gundulabs.gaze.manage-faces"));
        assert!(!should_auto_face("com.gundulabs.gaze.manage-config"));
        assert!(is_face_confirm_prompt(
            "Face Verified. Type 'yes' to confirm.",
            false
        ));
        assert!(!is_face_confirm_prompt(
            "Face Verified. Type 'yes' to confirm.",
            true
        ));
    }

    #[tokio::test]
    async fn auto_face_confirm_flow_emits_confirm_ready_and_submits_yes() {
        let path = temp_socket_path("auto-face-confirm");
        let listener = tokio::net::UnixListener::bind(&path).expect("bind mock socket");
        let (events, events_rx) = async_channel::unbounded::<UiEvent>();
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        let shared = Arc::new(Shared::new(events, shutdown_tx));

        let (request, done_rx) = test_request(1, "cookie-face-confirm");
        shared.enqueue(request).unwrap();
        let promotion = shared.lock_state().promote().unwrap();
        let input_tx = shared.active_input(1).unwrap();
        let task = tokio::spawn(run_request_with_options(
            shared.clone(),
            promotion.request,
            promotion.cancel_rx,
            promotion.input_rx,
            path.clone(),
            true,
        ));

        let (conn, _) = listener.accept().await.unwrap();
        let (r, mut w) = conn.into_split();
        let mut r = BufReader::new(r);
        let mut line = String::new();
        r.read_line(&mut line).await.unwrap();
        assert_eq!(line, "alice\n");
        line.clear();
        r.read_line(&mut line).await.unwrap();
        assert_eq!(line, "cookie-face-confirm\n");
        w.write_all(b"PAM_TEXT_INFO Please look at the camera\n")
            .await
            .unwrap();
        w.write_all(b"PAM_PROMPT_ECHO_ON Face Verified. Type 'yes' to confirm.\n")
            .await
            .unwrap();
        w.flush().await.unwrap();

        assert!(matches!(
            events_rx.recv().await,
            Ok(UiEvent::FaceState {
                id: 1,
                state: PolkitFaceState::Scanning(_)
            })
        ));
        assert!(matches!(
            events_rx.recv().await,
            Ok(UiEvent::FaceState {
                id: 1,
                state: PolkitFaceState::Scanning(_)
            })
        ));
        assert!(matches!(
            events_rx.recv().await,
            Ok(UiEvent::FaceState {
                id: 1,
                state: PolkitFaceState::ConfirmReady
            })
        ));

        input_tx
            .send(RequestInput::Submit(Zeroizing::new("yes".to_string())))
            .unwrap();
        line.clear();
        r.read_line(&mut line).await.unwrap();
        assert_eq!(line, "yes\n");
        w.write_all(b"SUCCESS\n").await.unwrap();
        w.flush().await.unwrap();

        assert!(matches!(events_rx.recv().await, Ok(UiEvent::Busy { id: 1 })));
        assert!(matches!(
            events_rx.recv().await,
            Ok(UiEvent::Success { id: 1 })
        ));
        assert_eq!(done_rx.await.unwrap(), RequestOutcome::Success);
        task.await.unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn auto_face_fallback_and_early_password_submit() {
        let path = temp_socket_path("auto-face-early");
        let listener = tokio::net::UnixListener::bind(&path).expect("bind mock socket");
        let (events, events_rx) = async_channel::unbounded::<UiEvent>();
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        let shared = Arc::new(Shared::new(events, shutdown_tx));

        let (request, done_rx) = test_request(1, "cookie-face-early");
        shared.enqueue(request).unwrap();
        let promotion = shared.lock_state().promote().unwrap();
        let input_tx = shared.active_input(1).unwrap();
        let task = tokio::spawn(run_request_with_options(
            shared.clone(),
            promotion.request,
            promotion.cancel_rx,
            promotion.input_rx,
            path.clone(),
            true,
        ));

        let (conn, _) = listener.accept().await.unwrap();
        let (r, mut w) = conn.into_split();
        let mut r = BufReader::new(r);
        let mut line = String::new();
        r.read_line(&mut line).await.unwrap();
        line.clear();
        r.read_line(&mut line).await.unwrap();
        w.write_all(b"PAM_TEXT_INFO Please look at the camera\n")
            .await
            .unwrap();
        w.flush().await.unwrap();

        assert!(matches!(
            events_rx.recv().await,
            Ok(UiEvent::FaceState {
                id: 1,
                state: PolkitFaceState::Scanning(_)
            })
        ));
        assert!(matches!(
            events_rx.recv().await,
            Ok(UiEvent::FaceState {
                id: 1,
                state: PolkitFaceState::Scanning(_)
            })
        ));

        // 刷脸期间用户直接输入密码。
        input_tx
            .send(RequestInput::Submit(Zeroizing::new("secret".to_string())))
            .unwrap();
        assert!(matches!(events_rx.recv().await, Ok(UiEvent::Busy { id: 1 })));

        w.write_all(b"PAM_PROMPT_ECHO_OFF Password:\n")
            .await
            .unwrap();
        w.flush().await.unwrap();
        line.clear();
        r.read_line(&mut line).await.unwrap();
        assert_eq!(line, "secret\n");
        w.write_all(b"SUCCESS\n").await.unwrap();
        w.flush().await.unwrap();

        assert!(matches!(
            events_rx.recv().await,
            Ok(UiEvent::Success { id: 1 })
        ));
        assert_eq!(done_rx.await.unwrap(), RequestOutcome::Success);
        task.await.unwrap();
        let _ = std::fs::remove_file(&path);
    }
}

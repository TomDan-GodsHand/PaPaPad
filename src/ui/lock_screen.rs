//! 自研锁屏组件：GTK4 + ext-session-lock（gtk4-session-lock）+ PAM 双通道认证。
//! 进入认证态后并行运行：
//! - 红外人脸通道（`/etc/pam.d/papapad-face`，不含 `pam_faillock authfail`，失败不锁账号）；
//! - 密码通道（`/etc/pam.d/login`），随时输入密码即可立即解锁，无需等待刷脸超时。
//! 视觉与交互完全复用 `auth_screen`，与开机登录界面（Greeter）保持 100% 统一。

use std::cell::Cell;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_session_lock::{Instance, is_supported};
use tracing::{info, warn};
use zeroize::Zeroize;

use crate::ui::auth_screen::{self, AuthConfig, AuthSessionHandle, AuthUiEvent, AuthUser};

const FACE_PAM_SERVICE: &str = "papapad-face";
const FACE_PAM_PATH: &str = "/etc/pam.d/papapad-face";

pub fn run() {
    let app = gtk::Application::builder()
        .application_id("io.github.tomdan.papapad.lock")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(build_lock_ui);
    // 不要把 `--lock` 透传给 GtkApplication（会被当作未知选项）。
    let _ = app.run_with_args(&["papapad-lock"]);
    info!("自研锁屏进程退出");
}

fn build_lock_ui(app: &gtk::Application) {
    if !is_supported() {
        warn!("当前合成器不支持 ext-session-lock，无法锁屏");
        app.quit();
        return;
    }

    auth_screen::install_css();

    let instance = Instance::new();
    let failed = Rc::new(Cell::new(false));

    let app_for_failed = app.clone();
    let failed_for_signal = Rc::clone(&failed);
    instance.connect_failed(move |_| {
        failed_for_signal.set(true);
        warn!("锁屏请求失败（可能已有锁屏持有者）");
        app_for_failed.quit();
    });
    let app_for_unlocked = app.clone();
    instance.connect_unlocked(move |_| {
        info!("锁屏已解除");
        app_for_unlocked.quit();
    });

    let started = instance.lock();
    if !started || failed.get() {
        if !failed.get() {
            warn!("请求 ext-session-lock 立即失败");
        }
        app.quit();
        return;
    }

    let username = current_username();
    let display = auth_screen::resolve_user_display(&username);
    let mut any = false;
    if let Some(display_obj) = gtk::gdk::Display::default() {
        let monitors = display_obj.monitors();
        for i in 0..monitors.n_items() {
            let Some(monitor) = monitors.item(i).and_downcast::<gtk::gdk::Monitor>() else {
                continue;
            };
            let inst_for_unlock = instance.clone();
            let window = auth_screen::build_window(
                app,
                AuthConfig {
                    title: "PaPaPad 锁屏",
                    users: vec![AuthUser {
                        username: username.clone(),
                        display: display.clone(),
                    }],
                    authenticating_label: "正在解锁…",
                    error_label: "密码错误，请重试",
                    show_logout_action: true,
                    show_power_actions: true,
                },
                start_lock_session,
                move || {
                    info!("认证成功，解锁");
                    inst_for_unlock.unlock();
                },
            );
            instance.assign_window_to_monitor(&window, &monitor);
            any = true;
        }
    }
    if !any {
        warn!("没有找到任何显示器，取消锁屏");
        instance.unlock();
        app.quit();
        return;
    }
    info!("自研锁屏已请求锁定，等待刷脸或 PAM 密码解锁");
}

fn start_lock_session(username: &str) -> AuthSessionHandle {
    let (ev_tx, ev_rx) = async_channel::unbounded();
    let done = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::new(AtomicBool::new(false));
    let user_owned = username.to_string();

    if Path::new(FACE_PAM_PATH).is_file() {
        let tx = ev_tx.clone();
        let done_f = Arc::clone(&done);
        let cancel_f = Arc::clone(&cancelled);
        let user_f = user_owned.clone();
        std::thread::spawn(move || {
            let _ = tx.send_blocking(AuthUiEvent::FaceScanning("正在识别人脸…".into()));
            let res = authenticate_face(&user_f, &tx, &done_f, &cancel_f);
            if cancel_f.load(Ordering::Acquire) || done_f.load(Ordering::Acquire) {
                return;
            }
            match res {
                Ok(()) => {
                    if !done_f.swap(true, Ordering::AcqRel) {
                        info!("锁屏红外人脸验证成功");
                        let _ = tx.send_blocking(AuthUiEvent::Unlocked);
                    }
                }
                Err(detail) => {
                    info!(%detail, "锁屏人脸未匹配，回落密码输入");
                    let _ = tx.send_blocking(AuthUiEvent::FaceFailed(
                        "未识别到人脸，请输入密码".into(),
                    ));
                }
            }
        });
    } else {
        let _ = ev_tx.try_send(AuthUiEvent::FaceUnavailable);
    }

    let submit_tx = ev_tx;
    let submit_done = Arc::clone(&done);
    let submit_cancel = Arc::clone(&cancelled);
    let submit_user = user_owned;
    let cancel_flag = Arc::clone(&cancelled);

    AuthSessionHandle::new(
        ev_rx,
        move |mut password| {
            let tx = submit_tx.clone();
            let done_p = Arc::clone(&submit_done);
            let cancel_p = Arc::clone(&submit_cancel);
            let user_p = submit_user.clone();
            std::thread::spawn(move || {
                let res = authenticate_password(&user_p, &password);
                password.zeroize();
                if cancel_p.load(Ordering::Acquire) || done_p.load(Ordering::Acquire) {
                    return;
                }
                match res {
                    Ok(()) => {
                        if !done_p.swap(true, Ordering::AcqRel) {
                            info!("锁屏密码 PAM 验证成功");
                            let _ = tx.send_blocking(AuthUiEvent::Unlocked);
                        }
                    }
                    Err(detail) => {
                        let _ = tx.send_blocking(AuthUiEvent::PasswordError(detail));
                    }
                }
            });
        },
        move || {
            cancel_flag.store(true, Ordering::Release);
        },
    )
}

fn current_username() -> String {
    let uid = unsafe { libc::getuid() };
    let passwd = unsafe { libc::getpwuid(uid) };
    if !passwd.is_null() {
        let name = unsafe { CStr::from_ptr((*passwd).pw_name) };
        if let Ok(name) = name.to_str() {
            return name.to_string();
        }
    }
    std::env::var("USER").unwrap_or_else(|_| "tomdan".to_string())
}

// ── PAM 对话式认证（libpam，最小 FFI） ─────────────────────────────────────

const PAM_SUCCESS: c_int = 0;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;
const PAM_CONV_ERR: c_int = 19;
const PAM_BUF_ERR: c_int = 5;

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

#[repr(C)]
struct PamConv {
    conv: Option<
        unsafe extern "C" fn(
            c_int,
            *mut *const PamMessage,
            *mut *mut PamResponse,
            *mut c_void,
        ) -> c_int,
    >,
    appdata_ptr: *mut c_void,
}

#[link(name = "pam")]
unsafe extern "C" {
    fn pam_start(
        service: *const c_char,
        user: *const c_char,
        conv: *const PamConv,
        pamh: *mut *mut c_void,
    ) -> c_int;
    fn pam_authenticate(pamh: *mut c_void, flags: c_int) -> c_int;
    fn pam_acct_mgmt(pamh: *mut c_void, flags: c_int) -> c_int;
    fn pam_end(pamh: *mut c_void, pam_status: c_int) -> c_int;
}

struct FaceConvCtx {
    tx: async_channel::Sender<AuthUiEvent>,
    done: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
}

unsafe extern "C" fn pam_password_conversation(
    num_msg: c_int,
    msg: *mut *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata: *mut c_void,
) -> c_int {
    if num_msg <= 0 || msg.is_null() || resp.is_null() || appdata.is_null() {
        return PAM_CONV_ERR;
    }
    let password = unsafe { &*(appdata as *const String) };
    let count = num_msg as usize;
    let replies =
        unsafe { libc::calloc(count, std::mem::size_of::<PamResponse>()) } as *mut PamResponse;
    if replies.is_null() {
        return PAM_BUF_ERR;
    }
    for i in 0..count {
        let message = unsafe { &**msg.add(i) };
        if message.msg_style == PAM_PROMPT_ECHO_OFF || message.msg_style == PAM_PROMPT_ECHO_ON {
            let bytes = password.as_bytes();
            let buffer = unsafe { libc::malloc(bytes.len() + 1) } as *mut c_char;
            if buffer.is_null() {
                unsafe {
                    for j in 0..i {
                        let p = (*replies.add(j)).resp;
                        if !p.is_null() {
                            libc::free(p as *mut c_void);
                        }
                    }
                    libc::free(replies as *mut c_void);
                }
                return PAM_BUF_ERR;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer as *mut u8, bytes.len());
                *buffer.add(bytes.len()) = 0;
                (*replies.add(i)).resp = buffer;
                (*replies.add(i)).resp_retcode = 0;
            }
        }
    }
    unsafe {
        *resp = replies;
    }
    PAM_SUCCESS
}

unsafe extern "C" fn pam_face_conversation(
    num_msg: c_int,
    msg: *mut *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata: *mut c_void,
) -> c_int {
    if num_msg <= 0 || msg.is_null() || resp.is_null() || appdata.is_null() {
        return PAM_CONV_ERR;
    }
    let ctx = unsafe { &*(appdata as *const FaceConvCtx) };
    let count = num_msg as usize;
    let replies =
        unsafe { libc::calloc(count, std::mem::size_of::<PamResponse>()) } as *mut PamResponse;
    if replies.is_null() {
        return PAM_BUF_ERR;
    }
    for i in 0..count {
        let message = unsafe { &**msg.add(i) };
        if (message.msg_style == PAM_TEXT_INFO || message.msg_style == PAM_ERROR_MSG)
            && !message.msg.is_null()
            && !ctx.done.load(Ordering::Acquire)
            && !ctx.cancelled.load(Ordering::Acquire)
            && let Ok(text) = unsafe { CStr::from_ptr(message.msg) }.to_str()
        {
            if let Some(hint) = translate_gaze_pam_message(text) {
                let _ = ctx.tx.send_blocking(AuthUiEvent::FaceHint(hint));
            }
        }
    }
    unsafe {
        *resp = replies;
    }
    PAM_SUCCESS
}

fn translate_gaze_pam_message(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let mapped = if lower.contains("look at the camera") {
        "正在识别人脸…"
    } else if lower.contains("verified") {
        "人脸验证通过，正在解锁…"
    } else if lower.contains("too dark") || lower.contains("more light") {
        "光线较暗，请稍靠近屏幕"
    } else if lower.contains("not recognized") || lower.contains("no match") {
        "未识别到匹配人脸"
    } else if lower.contains("timed out") {
        "刷脸超时，请输入密码"
    } else {
        return None;
    };
    Some(mapped.to_string())
}

fn authenticate_password(username: &str, password: &str) -> Result<(), String> {
    let service = CString::new("login").map_err(|_| "PAM 服务名无效".to_string())?;
    let user = CString::new(username).map_err(|_| "用户名无效".to_string())?;
    let mut password_store = password.to_string();
    let conv = PamConv {
        conv: Some(pam_password_conversation),
        appdata_ptr: &password_store as *const String as *mut c_void,
    };
    let mut handle: *mut c_void = std::ptr::null_mut();
    let status = unsafe { pam_start(service.as_ptr(), user.as_ptr(), &conv, &mut handle) };
    if status != PAM_SUCCESS {
        password_store.zeroize();
        return Err(format!("pam_start 失败（PAM {status}）"));
    }
    let auth = unsafe { pam_authenticate(handle, 0) };
    let result = if auth == PAM_SUCCESS {
        unsafe { pam_acct_mgmt(handle, 0) }
    } else {
        auth
    };
    let _ = unsafe { pam_end(handle, result) };
    password_store.zeroize();
    if result == PAM_SUCCESS {
        Ok(())
    } else {
        Err(format!("认证失败（PAM {result}）"))
    }
}

fn authenticate_face(
    username: &str,
    tx: &async_channel::Sender<AuthUiEvent>,
    done: &Arc<AtomicBool>,
    cancelled: &Arc<AtomicBool>,
) -> Result<(), String> {
    let service = CString::new(FACE_PAM_SERVICE).map_err(|_| "PAM 服务名无效".to_string())?;
    let user = CString::new(username).map_err(|_| "用户名无效".to_string())?;
    let ctx = FaceConvCtx {
        tx: tx.clone(),
        done: Arc::clone(done),
        cancelled: Arc::clone(cancelled),
    };
    let conv = PamConv {
        conv: Some(pam_face_conversation),
        appdata_ptr: &ctx as *const FaceConvCtx as *mut c_void,
    };
    let mut handle: *mut c_void = std::ptr::null_mut();
    let status = unsafe { pam_start(service.as_ptr(), user.as_ptr(), &conv, &mut handle) };
    if status != PAM_SUCCESS {
        return Err(format!("pam_start({FACE_PAM_SERVICE}) 失败（PAM {status}）"));
    }
    let auth = unsafe { pam_authenticate(handle, 0) };
    let result = if auth == PAM_SUCCESS {
        unsafe { pam_acct_mgmt(handle, 0) }
    } else {
        auth
    };
    let _ = unsafe { pam_end(handle, result) };
    if result == PAM_SUCCESS {
        Ok(())
    } else {
        Err(format!("人脸认证未通过（PAM {result}）"))
    }
}

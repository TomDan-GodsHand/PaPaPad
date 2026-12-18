//! 自研锁屏组件：GTK4 + ext-session-lock（gtk4-layer-shell 的 GtkSessionLockInstance）
//! + PAM 密码认证。由主进程/快捷方式/niri 自启的 `papapad --lock` 独立进程运行。
//!
//! 运行期间 ext-session-lock 会隐藏所有普通表面并阻止合成器快捷键；解锁后进程退出。

use std::cell::Cell;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use chrono::{Datelike, Local};
use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_session_lock::{Instance, is_supported};
use tracing::{info, warn};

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

    let mut any = false;
    if let Some(display) = gtk::gdk::Display::default() {
        let monitors = display.monitors();
        for i in 0..monitors.n_items() {
            let Some(monitor) = monitors.item(i).and_downcast::<gtk::gdk::Monitor>() else {
                continue;
            };
            let window = build_lock_window(app, instance.clone());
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
    info!("自研锁屏已请求锁定，等待 PAM 解锁");
}

fn build_lock_window(app: &gtk::Application, instance: Instance) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::new(app);
    window.set_title(Some("PaPaPad 锁屏"));
    window.set_decorated(false);
    window.set_resizable(true);
    window.add_css_class("lock-window");

    let root = gtk::Box::new(gtk::Orientation::Vertical, 14);
    root.add_css_class("lock-root");
    root.set_halign(gtk::Align::Center);
    root.set_valign(gtk::Align::Center);

    let brand = gtk::Label::new(Some("PaPaPad"));
    brand.add_css_class("lock-brand");
    let clock = gtk::Label::new(Some("--:--"));
    clock.add_css_class("lock-clock");
    let date = gtk::Label::new(Some(""));
    date.add_css_class("lock-date");
    let hint = gtk::Label::new(Some("输入密码以解锁"));
    hint.add_css_class("lock-hint");

    let entry = gtk::PasswordEntry::new();
    entry.add_css_class("lock-entry");
    entry.set_placeholder_text(Some("密码"));
    entry.set_show_peek_icon(true);
    entry.set_size_request(340, -1);

    let unlock = gtk::Button::with_label("解锁");
    unlock.add_css_class("lock-unlock");
    unlock.set_halign(gtk::Align::Center);
    unlock.set_size_request(140, -1);

    let error = gtk::Label::new(Some(""));
    error.add_css_class("lock-error");

    root.append(&brand);
    root.append(&clock);
    root.append(&date);
    root.append(&hint);
    root.append(&entry);
    root.append(&unlock);
    root.append(&error);
    window.set_child(Some(&root));

    update_lock_time(&clock, &date);
    {
        let clock = clock.clone();
        let date = date.clone();
        glib::timeout_add_seconds_local(1, move || {
            update_lock_time(&clock, &date);
            glib::ControlFlow::Continue
        });
    }

    let (tx, rx) = async_channel::unbounded::<Result<(), String>>();
    let entry_for_submit = entry.clone();
    let unlock_for_submit = unlock.clone();
    let error_for_submit = error.clone();
    let tx_for_submit = tx.clone();
    let submit = Arc::new(move || {
        if !entry_for_submit.is_sensitive() {
            return;
        }
        let password = entry_for_submit.text().to_string();
        if password.is_empty() {
            error_for_submit.set_text("请输入密码");
            return;
        }
        entry_for_submit.set_sensitive(false);
        unlock_for_submit.set_sensitive(false);
        error_for_submit.set_text("验证中…");
        let username = current_username();
        let tx = tx_for_submit.clone();
        std::thread::spawn(move || {
            let result = authenticate(&username, &password);
            let _ = tx.send_blocking(result);
        });
    });
    {
        let submit = Arc::clone(&submit);
        unlock.connect_clicked(move |_| submit());
    }
    {
        let submit = Arc::clone(&submit);
        entry.connect_activate(move |_| submit());
    }

    {
        let instance = instance.clone();
        let entry = entry.clone();
        let unlock = unlock.clone();
        let error = error.clone();
        let _ = glib::timeout_add_local(Duration::from_millis(80), move || {
            while let Ok(result) = rx.try_recv() {
                match result {
                    Ok(()) => {
                        info!("PAM 验证成功，解锁");
                        instance.unlock();
                        return glib::ControlFlow::Break;
                    }
                    Err(detail) => {
                        warn!(%detail, "PAM 验证失败");
                        error.set_text("密码错误，请重试");
                        entry.set_text("");
                        entry.set_sensitive(true);
                        unlock.set_sensitive(true);
                        entry.grab_focus();
                    }
                }
            }
            glib::ControlFlow::Continue
        });
    }

    {
        let entry = entry.clone();
        glib::timeout_add_local_once(Duration::from_millis(150), move || {
            entry.grab_focus();
        });
    }

    window
}

fn update_lock_time(clock: &gtk::Label, date: &gtk::Label) {
    let now = Local::now();
    let weekday = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"]
        [now.weekday().num_days_from_monday() as usize];
    clock.set_text(&now.format("%H:%M").to_string());
    date.set_text(&format!("{}月{}日 {weekday}", now.month(), now.day()));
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

unsafe extern "C" fn pam_conversation(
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

fn authenticate(username: &str, password: &str) -> Result<(), String> {
    let service = CString::new("login").map_err(|_| "PAM 服务名无效".to_string())?;
    let user = CString::new(username).map_err(|_| "用户名无效".to_string())?;
    let password_store = password.to_string();
    let conv = PamConv {
        conv: Some(pam_conversation),
        appdata_ptr: &password_store as *const String as *mut c_void,
    };
    let mut handle: *mut c_void = std::ptr::null_mut();
    let status = unsafe { pam_start(service.as_ptr(), user.as_ptr(), &conv, &mut handle) };
    if status != PAM_SUCCESS {
        return Err(format!("pam_start 失败（PAM {status}）"));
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
        Err(format!("认证失败（PAM {result}）"))
    }
}

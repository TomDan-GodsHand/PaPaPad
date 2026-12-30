//! PaPaPad 自研图形登录界面（greeter）：`papapad --greeter`。
//!
//! 由 greetd 启动（运行在 cage 中），通过交互式 greetd IPC socket 支持：
//! - 进入认证态后立即发起 `CreateSession`，配合 `/etc/pam.d/greetd` 的 `pam_gaze.so` 自动刷脸；
//! - 若人脸通过则直接 `StartSession`（且由 `pam_gnome_keyring.so use_authtok` 解锁密钥环）；
//! - 若人脸未通过或超时则平滑回落到密码输入（也支持在刷脸期间预先提交密码）。
//! 视觉与交互完全复用 `auth_screen`，与锁屏界面保持 100% 统一。

use std::fs;
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::time::Duration;

use greetd_ipc::codec::SyncCodec;
use greetd_ipc::{AuthMessageType, Request, Response};
use gtk4 as gtk;
use gtk4::prelude::*;
use zeroize::Zeroize;

use crate::ui::auth_screen::{self, AuthConfig, AuthSessionHandle, AuthUiEvent, AuthUser};

pub fn run() {
    let app = gtk::Application::builder()
        .application_id("io.github.tomdan.papapad.greeter")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(build_ui);
    let _ = app.run_with_args(&["papapad-greeter"]);
}

fn build_ui(app: &gtk::Application) {
    auth_screen::install_css();

    let app_for_quit = app.clone();
    let window = auth_screen::build_window(
        app,
        AuthConfig {
            title: "PaPaPad 登录",
            users: list_users(),
            authenticating_label: "正在登录…",
            error_label: "密码错误，请重试",
            show_logout_action: false,
            show_power_actions: true,
        },
        |username| {
            let sock =
                std::env::var("GREETD_SOCK").unwrap_or_else(|_| "/run/greetd.sock".to_string());
            start_greetd_session(username, &sock)
        },
        move || {
            app_for_quit.quit();
        },
    );
    window.set_default_size(1368, 912);
    window.present();
    window.fullscreen();
}

fn list_users() -> Vec<AuthUser> {
    let mut users = Vec::new();
    if let Ok(text) = fs::read_to_string("/etc/passwd") {
        for line in text.lines() {
            let parts = line.split(':').collect::<Vec<_>>();
            if parts.len() < 7 {
                continue;
            }
            let Ok(uid) = parts[2].parse::<u32>() else {
                continue;
            };
            if !(1000..65000).contains(&uid) {
                continue;
            }
            let shell = parts[6].trim();
            if shell.ends_with("nologin") || shell.ends_with("false") {
                continue;
            }
            let username = parts[0].to_string();
            let display = auth_screen::resolve_user_display(&username);
            users.push(AuthUser { username, display });
        }
    }
    if users.is_empty() {
        users.push(AuthUser {
            username: std::env::var("USER").unwrap_or_else(|_| "tomdan".into()),
            display: "tomdan".into(),
        });
    }
    users
}

// ── 交互式 greetd IPC 客户端（支持刷脸自动登录与密码回落） ─────────────────

enum GreetdCmd {
    SubmitPassword(String),
    Cancel,
}

fn start_greetd_session(username: &str, sock: &str) -> AuthSessionHandle {
    let (ev_tx, ev_rx) = async_channel::unbounded();
    let (cmd_tx, cmd_rx) = mpsc::channel::<GreetdCmd>();
    let user_owned = username.to_string();
    let sock_owned = sock.to_string();

    std::thread::spawn(move || {
        run_greetd_session(&user_owned, &sock_owned, &ev_tx, &cmd_rx);
    });

    let submit_tx = cmd_tx.clone();
    let cancel_tx = cmd_tx;
    AuthSessionHandle::new(
        ev_rx,
        move |password| {
            let _ = submit_tx.send(GreetdCmd::SubmitPassword(password));
        },
        move || {
            let _ = cancel_tx.send(GreetdCmd::Cancel);
        },
    )
}

fn resolve_session_cmd() -> &'static str {
    if std::path::Path::new("/usr/local/bin/papapad-niri-session").exists() {
        "/usr/local/bin/papapad-niri-session"
    } else if std::path::Path::new("/usr/bin/niri-session").exists() {
        "/usr/bin/niri-session"
    } else if std::path::Path::new("/usr/local/bin/niri-session").exists() {
        "/usr/local/bin/niri-session"
    } else {
        "niri-session"
    }
}

fn cancel_stream(stream: &mut UnixStream) {
    let _ = Request::CancelSession.write_to(stream);
    let _ = Response::read_from(stream);
}

fn drain_queued_cmd(cmd_rx: &mpsc::Receiver<GreetdCmd>) -> Option<GreetdCmd> {
    let mut pending_pw = None;
    while let Ok(cmd) = cmd_rx.try_recv() {
        match cmd {
            GreetdCmd::Cancel => {
                if let Some(mut pw) = pending_pw.take() {
                    let s: &mut String = &mut pw;
                    s.zeroize();
                }
                return Some(GreetdCmd::Cancel);
            }
            GreetdCmd::SubmitPassword(pw) => {
                if let Some(mut old) = pending_pw.take() {
                    let s: &mut String = &mut old;
                    s.zeroize();
                }
                pending_pw = Some(pw);
            }
        }
    }
    pending_pw.map(GreetdCmd::SubmitPassword)
}

fn run_greetd_session(
    username: &str,
    sock: &str,
    ev_tx: &async_channel::Sender<AuthUiEvent>,
    cmd_rx: &mpsc::Receiver<GreetdCmd>,
) {
    let mut stream = match UnixStream::connect(sock) {
        Ok(s) => s,
        Err(error) => {
            let _ = ev_tx.send_blocking(AuthUiEvent::PasswordError(format!(
                "连接 greetd 失败：{error}"
            )));
            return;
        }
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    if let Err(error) = (Request::CreateSession {
        username: username.to_string(),
    })
    .write_to(&mut stream)
    {
        let _ = ev_tx.send_blocking(AuthUiEvent::PasswordError(format!(
            "发送 CreateSession 失败：{error}"
        )));
        return;
    }

    let mut prompts = 0u32;
    let mut saw_face = false;
    let mut password_sent = false;
    let mut queued_pw: Option<String> = None;

    loop {
        if let Some(cmd) = drain_queued_cmd(cmd_rx) {
            match cmd {
                GreetdCmd::Cancel => {
                    if let Some(mut pw) = queued_pw.take() {
                        pw.zeroize();
                    }
                    cancel_stream(&mut stream);
                    return;
                }
                GreetdCmd::SubmitPassword(pw) => {
                    if let Some(mut old) = queued_pw.take() {
                        old.zeroize();
                    }
                    queued_pw = Some(pw);
                }
            }
        }

        let response = match Response::read_from(&mut stream) {
            Ok(r) => r,
            Err(error) => {
                if let Some(mut pw) = queued_pw.take() {
                    pw.zeroize();
                }
                let _ = ev_tx.send_blocking(AuthUiEvent::PasswordError(format!(
                    "读取 greetd 响应失败：{error}"
                )));
                return;
            }
        };

        match response {
            Response::Success => {
                if let Some(mut pw) = queued_pw.take() {
                    pw.zeroize();
                }
                let session = resolve_session_cmd();
                if let Err(error) = (Request::StartSession {
                    cmd: vec![session.to_string()],
                    env: Vec::new(),
                })
                .write_to(&mut stream)
                {
                    let _ = ev_tx.send_blocking(AuthUiEvent::PasswordError(format!(
                        "发送 StartSession 失败：{error}"
                    )));
                    return;
                }
                match Response::read_from(&mut stream) {
                    Ok(Response::Success) => {
                        let _ = ev_tx.send_blocking(AuthUiEvent::Unlocked);
                    }
                    Ok(Response::Error { description, .. }) => {
                        let _ = ev_tx.send_blocking(AuthUiEvent::PasswordError(description));
                    }
                    Ok(Response::AuthMessage { auth_message, .. }) => {
                        let _ = ev_tx.send_blocking(AuthUiEvent::PasswordError(format!(
                            "会话启动前仍需认证：{auth_message}"
                        )));
                    }
                    Err(error) => {
                        let _ = ev_tx.send_blocking(AuthUiEvent::PasswordError(format!(
                            "读取 StartSession 响应失败：{error}"
                        )));
                    }
                }
                return;
            }
            Response::Error { description, .. } => {
                if let Some(mut pw) = queued_pw.take() {
                    pw.zeroize();
                }
                cancel_stream(&mut stream);
                let _ = ev_tx.send_blocking(AuthUiEvent::PasswordError(description));
                return;
            }
            Response::AuthMessage {
                auth_message_type,
                auth_message,
            } => {
                prompts += 1;
                if prompts > 8 {
                    if let Some(mut pw) = queued_pw.take() {
                        pw.zeroize();
                    }
                    cancel_stream(&mut stream);
                    let _ = ev_tx.send_blocking(AuthUiEvent::PasswordError("认证提示过多".into()));
                    return;
                }
                match auth_message_type {
                    AuthMessageType::Info | AuthMessageType::Error => {
                        let lower = auth_message.to_ascii_lowercase();
                        if lower.contains("look at the camera") {
                            saw_face = true;
                            let _ = ev_tx.send_blocking(AuthUiEvent::FaceScanning(
                                "正在识别人脸…".into(),
                            ));
                        } else if lower.contains("verified") {
                            let _ = ev_tx.send_blocking(AuthUiEvent::FaceHint(
                                "人脸验证通过，正在登录…".into(),
                            ));
                        } else if lower.contains("too dark") || lower.contains("more light") {
                            let _ = ev_tx.send_blocking(AuthUiEvent::FaceHint(
                                "光线较暗，请稍靠近屏幕".into(),
                            ));
                        } else if !auth_message.trim().is_empty() {
                            let _ = ev_tx
                                .send_blocking(AuthUiEvent::FaceHint(auth_message.trim().into()));
                        }
                        if let Err(error) = (Request::PostAuthMessageResponse { response: None })
                            .write_to(&mut stream)
                        {
                            let _ = ev_tx.send_blocking(AuthUiEvent::PasswordError(format!(
                                "发送提示确认失败：{error}"
                            )));
                            return;
                        }
                    }
                    AuthMessageType::Secret | AuthMessageType::Visible => {
                        let next_cmd = if let Some(queued) = drain_queued_cmd(cmd_rx) {
                            match queued {
                                GreetdCmd::Cancel => {
                                    if let Some(mut pw) = queued_pw.take() {
                                        pw.zeroize();
                                    }
                                    Some(GreetdCmd::Cancel)
                                }
                                GreetdCmd::SubmitPassword(pw) => {
                                    if let Some(mut old) = queued_pw.take() {
                                        old.zeroize();
                                    }
                                    Some(GreetdCmd::SubmitPassword(pw))
                                }
                            }
                        } else if let Some(pw) = queued_pw.take() {
                            Some(GreetdCmd::SubmitPassword(pw))
                        } else {
                            if saw_face && !password_sent {
                                let _ = ev_tx.send_blocking(AuthUiEvent::FaceFailed(
                                    "未识别到人脸，请输入密码".into(),
                                ));
                            } else if !password_sent {
                                let _ = ev_tx.send_blocking(AuthUiEvent::FaceUnavailable);
                            }
                            cmd_rx.recv().ok()
                        };
                        match next_cmd {
                            Some(GreetdCmd::SubmitPassword(mut pw)) => {
                                password_sent = true;
                                let write_res = (Request::PostAuthMessageResponse {
                                    response: Some(pw.clone()),
                                })
                                .write_to(&mut stream);
                                pw.zeroize();
                                if let Err(error) = write_res {
                                    let _ = ev_tx.send_blocking(AuthUiEvent::PasswordError(
                                        format!("发送密码响应失败：{error}"),
                                    ));
                                    return;
                                }
                            }
                            Some(GreetdCmd::Cancel) | None => {
                                cancel_stream(&mut stream);
                                return;
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn temp_socket(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "papapad-greeter-{name}-{}.sock",
            std::process::id()
        ))
    }

    #[test]
    fn greetd_login_handles_password_prompt_and_start() {
        let path = temp_socket("ok");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = Request::read_from(&mut stream).unwrap();
            assert!(matches!(request, Request::CreateSession { username } if username == "tomdan"));
            Response::AuthMessage {
                auth_message_type: AuthMessageType::Secret,
                auth_message: "Password: ".into(),
            }
            .write_to(&mut stream)
            .unwrap();
            let request = Request::read_from(&mut stream).unwrap();
            assert!(matches!(
                request,
                Request::PostAuthMessageResponse { response: Some(ref value) } if value == "secret"
            ));
            Response::Success.write_to(&mut stream).unwrap();
            let request = Request::read_from(&mut stream).unwrap();
            match request {
                Request::StartSession { cmd, .. } => {
                    assert!(cmd.iter().any(|c| c.contains("niri-session")));
                }
                _ => panic!("expected StartSession"),
            }
            Response::Success.write_to(&mut stream).unwrap();
        });

        let handle = start_greetd_session("tomdan", path.to_str().unwrap());
        handle.submit_password("secret".into());
        let mut unlocked = false;
        while let Ok(ev) = handle.events.recv_blocking() {
            if matches!(ev, AuthUiEvent::Unlocked) {
                unlocked = true;
                break;
            }
        }
        assert!(unlocked);
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn greetd_login_surfaces_error_description() {
        let path = temp_socket("err");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = Request::read_from(&mut stream).unwrap();
            Response::Error {
                error_type: greetd_ipc::ErrorType::AuthError,
                description: "Authentication failed".into(),
            }
            .write_to(&mut stream)
            .unwrap();
            let _ = Request::read_from(&mut stream);
            let _ = Response::Success.write_to(&mut stream);
        });

        let handle = start_greetd_session("tomdan", path.to_str().unwrap());
        let ev = handle.events.recv_blocking().unwrap();
        assert_eq!(ev, AuthUiEvent::PasswordError("Authentication failed".into()));
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn greetd_auto_face_unlock_handles_info_and_immediate_success() {
        let path = temp_socket("face-ok");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = Request::read_from(&mut stream).unwrap();
            Response::AuthMessage {
                auth_message_type: AuthMessageType::Info,
                auth_message: "Please look at the camera".into(),
            }
            .write_to(&mut stream)
            .unwrap();
            let ack = Request::read_from(&mut stream).unwrap();
            assert!(matches!(ack, Request::PostAuthMessageResponse { response: None }));
            Response::Success.write_to(&mut stream).unwrap();
            let start = Request::read_from(&mut stream).unwrap();
            assert!(matches!(start, Request::StartSession { .. }));
            Response::Success.write_to(&mut stream).unwrap();
        });

        let handle = start_greetd_session("tomdan", path.to_str().unwrap());
        let mut seen_scan = false;
        let mut unlocked = false;
        while let Ok(ev) = handle.events.recv_blocking() {
            match ev {
                AuthUiEvent::FaceScanning(_) => seen_scan = true,
                AuthUiEvent::Unlocked => {
                    unlocked = true;
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }
        assert!(seen_scan && unlocked);
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn greetd_face_fallback_waits_for_password_and_starts() {
        let path = temp_socket("face-fallback");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = Request::read_from(&mut stream).unwrap();
            Response::AuthMessage {
                auth_message_type: AuthMessageType::Info,
                auth_message: "Please look at the camera".into(),
            }
            .write_to(&mut stream)
            .unwrap();
            let ack = Request::read_from(&mut stream).unwrap();
            assert!(matches!(ack, Request::PostAuthMessageResponse { response: None }));
            Response::AuthMessage {
                auth_message_type: AuthMessageType::Secret,
                auth_message: "Password: ".into(),
            }
            .write_to(&mut stream)
            .unwrap();
            let pw_req = Request::read_from(&mut stream).unwrap();
            assert!(matches!(
                pw_req,
                Request::PostAuthMessageResponse { response: Some(ref value) } if value == "pw123"
            ));
            Response::Success.write_to(&mut stream).unwrap();
            let start = Request::read_from(&mut stream).unwrap();
            assert!(matches!(start, Request::StartSession { .. }));
            Response::Success.write_to(&mut stream).unwrap();
        });

        let handle = start_greetd_session("tomdan", path.to_str().unwrap());
        let mut saw_scan = false;
        let mut saw_failed = false;
        let mut unlocked = false;
        while let Ok(ev) = handle.events.recv_blocking() {
            match ev {
                AuthUiEvent::FaceScanning(_) => saw_scan = true,
                AuthUiEvent::FaceFailed(_) => {
                    saw_failed = true;
                    handle.submit_password("pw123".into());
                }
                AuthUiEvent::Unlocked => {
                    unlocked = true;
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }
        assert!(saw_scan && saw_failed && unlocked);
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn greetd_cancel_sends_cancel_session() {
        let path = temp_socket("cancel");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = Request::read_from(&mut stream).unwrap();
            Response::AuthMessage {
                auth_message_type: AuthMessageType::Secret,
                auth_message: "Password: ".into(),
            }
            .write_to(&mut stream)
            .unwrap();
            let cancel = Request::read_from(&mut stream).unwrap();
            assert!(matches!(cancel, Request::CancelSession));
            Response::Success.write_to(&mut stream).unwrap();
        });

        let handle = start_greetd_session("tomdan", path.to_str().unwrap());
        let ev = handle.events.recv_blocking().unwrap();
        assert_eq!(ev, AuthUiEvent::FaceUnavailable);
        handle.cancel();
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }
}

//! PaPaPad 自研图形登录界面（greeter）：`papapad --greeter`。
//!
//! 由 greetd 启动（运行在 cage 中），通过 greetd IPC socket 做认证并启动 niri-session。
//! 视觉与交互完全复用 `auth_screen`，与锁屏界面保持 100% 统一。

use std::fs;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use greetd_ipc::codec::SyncCodec;
use greetd_ipc::{Request, Response};
use gtk4 as gtk;
use gtk4::prelude::*;

use crate::ui::auth_screen::{self, AuthConfig, AuthUser};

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
            curtain_hint: "轻触、上滑或按任意键以登录",
            authenticating_label: "正在登录…",
            error_label: "密码错误，请重试",
            show_logout_action: false,
            show_power_actions: true,
        },
        |username, password| greetd_login(&username, &password),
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
            let gecos = parts[4].split(',').next().unwrap_or("").trim();
            let display = if gecos.is_empty() {
                username.clone()
            } else {
                gecos.to_string()
            };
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

// ── greetd IPC 客户端（同步流在后台线程中跑） ─────────────────────────────

fn greetd_login(username: &str, password: &str) -> Result<(), String> {
    let sock = std::env::var("GREETD_SOCK").unwrap_or_else(|_| "/run/greetd.sock".to_string());
    greetd_login_at(username, password, &sock)
}

fn greetd_login_at(username: &str, password: &str, sock: &str) -> Result<(), String> {
    let mut stream =
        UnixStream::connect(sock).map_err(|error| format!("连接 greetd 失败：{error}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    Request::CreateSession {
        username: username.to_string(),
    }
    .write_to(&mut stream)
    .map_err(|error| format!("发送 CreateSession 失败：{error}"))?;

    let mut prompts = 0u32;
    loop {
        let response = Response::read_from(&mut stream)
            .map_err(|error| format!("读取 greetd 响应失败：{error}"))?;
        match response {
            Response::Success => {
                let session =
                    if std::path::Path::new("/usr/local/bin/papapad-niri-session").exists() {
                        "/usr/local/bin/papapad-niri-session"
                    } else if std::path::Path::new("/usr/bin/niri-session").exists() {
                        "/usr/bin/niri-session"
                    } else if std::path::Path::new("/usr/local/bin/niri-session").exists() {
                        "/usr/local/bin/niri-session"
                    } else {
                        "niri-session"
                    };
                Request::StartSession {
                    cmd: vec![session.to_string()],
                    env: Vec::new(),
                }
                .write_to(&mut stream)
                .map_err(|error| format!("发送 StartSession 失败：{error}"))?;
                match Response::read_from(&mut stream)
                    .map_err(|error| format!("读取 StartSession 响应失败：{error}"))?
                {
                    Response::Success => return Ok(()),
                    Response::Error { description, .. } => return Err(description),
                    Response::AuthMessage { auth_message, .. } => {
                        return Err(format!("会话启动前仍需认证：{auth_message}"));
                    }
                }
            }
            Response::Error { description, .. } => return Err(description),
            Response::AuthMessage { .. } => {
                prompts += 1;
                if prompts > 4 {
                    return Err("认证提示过多".into());
                }
                Request::PostAuthMessageResponse {
                    response: Some(password.to_string()),
                }
                .write_to(&mut stream)
                .map_err(|error| format!("发送密码响应失败：{error}"))?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use greetd_ipc::AuthMessageType;

    fn temp_socket(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "papapad-greeter-{name}-{}.sock",
            std::process::id()
        ))
    }

    #[test]
    fn greetd_login_handles_password_prompt_and_start() {
        use std::os::unix::net::UnixListener;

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
        let result = greetd_login_at("tomdan", "secret", path.to_str().unwrap());
        assert!(result.is_ok(), "{result:?}");
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn greetd_login_surfaces_error_description() {
        use std::os::unix::net::UnixListener;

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
        });
        let result = greetd_login_at("tomdan", "wrong", path.to_str().unwrap());
        assert_eq!(result.unwrap_err(), "Authentication failed");
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }
}

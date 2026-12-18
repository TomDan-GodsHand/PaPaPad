//! PaPaPad 自研图形登录界面（greeter）：`papapad --greeter`。
//!
//! 由 greetd 启动（通常运行在 cage 小亭合成器里），通过 greetd IPC socket 做认证并
//! 启动 niri-session。界面/用户选择/时钟/密码输入全部自研；greetd 只作为底层特权会话启动器。

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;
use std::time::Duration;

use chrono::{Datelike, Local};
use greetd_ipc::codec::SyncCodec;
use greetd_ipc::{Request, Response};
use gtk4 as gtk;
use gtk4::prelude::*;
use std::os::unix::net::UnixStream;

const GREETER_CSS: &str = include_str!("../../style/greeter.css");

#[derive(Clone)]
struct User {
    username: String,
    display: String,
}

pub fn run() {
    let app = gtk::Application::builder()
        .application_id("io.github.tomdan.papapad.greeter")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(build_ui);
    let _ = app.run_with_args(&["papapad-greeter"]);
}

fn build_ui(app: &gtk::Application) {
    if let Some(display) = gtk::gdk::Display::default() {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(GREETER_CSS);
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    let window = gtk::ApplicationWindow::new(app);
    window.set_title(Some("PaPaPad 登录"));
    window.set_decorated(false);
    window.set_default_size(1280, 800);
    window.add_css_class("greeter-window");

    let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
    root.set_halign(gtk::Align::Center);
    root.set_valign(gtk::Align::Center);

    let brand = gtk::Label::new(Some("PaPaPad"));
    brand.add_css_class("greeter-brand");
    let clock = gtk::Label::new(Some("--:--"));
    clock.add_css_class("greeter-clock");
    let date = gtk::Label::new(Some(""));
    date.add_css_class("greeter-date");
    let title = gtk::Label::new(Some("选择用户登录"));
    title.add_css_class("greeter-title");

    let users = list_users();
    let selected = Rc::new(RefCell::new(
        users
            .first()
            .map(|user| user.username.clone())
            .unwrap_or_default(),
    ));
    let user_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    user_box.set_halign(gtk::Align::Center);
    user_box.add_css_class("greeter-users");
    let user_buttons = Rc::new(RefCell::new(Vec::<gtk::Button>::new()));
    for (index, user) in users.iter().enumerate() {
        let button = gtk::Button::with_label(&user.display);
        button.add_css_class("greeter-user");
        if index == 0 {
            button.add_css_class("greeter-user-selected");
        }
        let username = user.username.clone();
        let selected = Rc::clone(&selected);
        let buttons = Rc::clone(&user_buttons);
        button.connect_clicked(move |clicked| {
            for other in buttons.borrow().iter() {
                other.remove_css_class("greeter-user-selected");
            }
            clicked.add_css_class("greeter-user-selected");
            *selected.borrow_mut() = username.clone();
        });
        user_buttons.borrow_mut().push(button.clone());
        user_box.append(&button);
    }

    let entry = gtk::PasswordEntry::new();
    entry.add_css_class("greeter-entry");
    entry.set_placeholder_text(Some("密码"));
    entry.set_show_peek_icon(true);
    entry.set_size_request(340, -1);

    let login = gtk::Button::with_label("登录");
    login.add_css_class("greeter-login");
    login.set_halign(gtk::Align::Center);
    login.set_size_request(140, -1);

    let error = gtk::Label::new(Some(""));
    error.add_css_class("greeter-error");
    let hint = gtk::Label::new(Some("niri 会话 · 由 PaPaPad 登录界面启动"));
    hint.add_css_class("greeter-hint");

    root.append(&brand);
    root.append(&clock);
    root.append(&date);
    root.append(&title);
    root.append(&user_box);
    root.append(&entry);
    root.append(&login);
    root.append(&error);
    root.append(&hint);
    window.set_child(Some(&root));

    update_time(&clock, &date);
    {
        let clock = clock.clone();
        let date = date.clone();
        gtk::glib::timeout_add_seconds_local(1, move || {
            update_time(&clock, &date);
            gtk::glib::ControlFlow::Continue
        });
    }

    let (tx, rx) = async_channel::unbounded::<Result<(), String>>();
    let submit = {
        let selected = Rc::clone(&selected);
        let entry = entry.clone();
        let login = login.clone();
        let error = error.clone();
        let tx = tx.clone();
        Rc::new(move || {
            if !entry.is_sensitive() {
                return;
            }
            let username = selected.borrow().clone();
            if username.is_empty() {
                error.set_text("请选择用户");
                return;
            }
            let password = entry.text().to_string();
            if password.is_empty() {
                error.set_text("请输入密码");
                return;
            }
            entry.set_sensitive(false);
            login.set_sensitive(false);
            error.set_text("正在登录…");
            let tx = tx.clone();
            std::thread::spawn(move || {
                let result = greetd_login(&username, &password);
                let _ = tx.send_blocking(result);
            });
        })
    };
    {
        let submit = Rc::clone(&submit);
        login.connect_clicked(move |_| submit());
    }
    {
        let submit = Rc::clone(&submit);
        entry.connect_activate(move |_| submit());
    }

    {
        let entry = entry.clone();
        let login = login.clone();
        let error = error.clone();
        let app = app.clone();
        let _ = gtk::glib::timeout_add_local(Duration::from_millis(80), move || {
            while let Ok(result) = rx.try_recv() {
                match result {
                    Ok(()) => {
                        error.set_text("登录成功，正在启动 niri…");
                        login.set_sensitive(false);
                        entry.set_sensitive(false);
                        app.quit();
                        return gtk::glib::ControlFlow::Break;
                    }
                    Err(detail) => {
                        error.set_text("登录失败，请检查密码后重试");
                        eprintln!("greeter login failed: {detail}");
                        entry.set_text("");
                        entry.set_sensitive(true);
                        login.set_sensitive(true);
                        entry.grab_focus();
                    }
                }
            }
            gtk::glib::ControlFlow::Continue
        });
    }

    {
        let entry = entry.clone();
        gtk::glib::timeout_add_local_once(Duration::from_millis(150), move || {
            entry.grab_focus();
        });
    }

    window.present();
    window.fullscreen();
}

fn update_time(clock: &gtk::Label, date: &gtk::Label) {
    let now = Local::now();
    let weekday = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"]
        [now.weekday().num_days_from_monday() as usize];
    clock.set_text(&now.format("%H:%M").to_string());
    date.set_text(&format!("{}月{}日 {weekday}", now.month(), now.day()));
}

fn list_users() -> Vec<User> {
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
            users.push(User { username, display });
        }
    }
    if users.is_empty() {
        users.push(User {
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

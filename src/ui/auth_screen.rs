//! PaPaPad 统一认证界面：开机登录（Greeter）与锁屏（Lock Screen）共用同一套视觉与交互。
//!
//! 两段式交互：
//! 1. 信息展示幕布（默认首页）：纯净背景/壁纸 + 超大时钟/日期 + 电量/网络 + 轻提示
//! 2. 密码认证态：轻触、上滑或按任意键后平滑淡入，背景微压暗/雾化，浮现头像、密码框与折叠式触控数字键盘；
//!    按 Esc、点击「← 返回」或无操作 25 秒自动退回展示幕布。
//!
//! 视觉支持 `.theme-light` / `.theme-dark` 双色（优先读 `PAPAPAD_AUTH_THEME`，其次读配置文件 `theme.scheme`）。

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, Timelike};
use gtk4 as gtk;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::core::config::{self, Config};
use crate::core::state::ThemeScheme;
use crate::core::theme::build_accent_css;

const AUTH_SCREEN_CSS: &str = include_str!("../../style/auth_screen.css");
const BRAND_LOGO_PNG: &[u8] = include_bytes!("../../assets/logo.png");
const AUTH_IDLE_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Clone)]
pub struct AuthUser {
    pub username: String,
    pub display: String,
}

pub struct AuthConfig {
    pub title: &'static str,
    pub users: Vec<AuthUser>,
    pub curtain_hint: &'static str,
    pub authenticating_label: &'static str,
    pub error_label: &'static str,
    pub show_logout_action: bool,
    pub show_power_actions: bool,
}

/// 加载统一认证界面 CSS（每个进程只需调用一次）。
pub fn install_css() {
    if let Some(display) = gdk::Display::default() {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(AUTH_SCREEN_CSS);
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let (_, _, accent) = load_auth_theme_config();
        let accent_provider = gtk::CssProvider::new();
        accent_provider.load_from_string(&build_accent_css(&accent));
        gtk::style_context_add_provider_for_display(
            &display,
            &accent_provider,
            gtk::STYLE_PROVIDER_PRIORITY_USER,
        );
    }
}

/// 解析认证界面亮暗主题、表面材质与强调色（不提供交互式切换按钮）。
fn load_auth_theme_config() -> (&'static str, &'static str, String) {
    let mut theme_class = "theme-dark";
    let mut material_class = "material-glass";
    let mut accent = "#EB762A".to_string();

    let cfg_path = config::config_path();
    if cfg_path.is_file() {
        if let Ok(cfg) = Config::load_from(&cfg_path) {
            theme_class = match cfg.theme.scheme {
                ThemeScheme::Light => "theme-light",
                ThemeScheme::Dark => "theme-dark",
                ThemeScheme::Auto => {
                    let hour = Local::now().hour();
                    if (7..19).contains(&hour) {
                        "theme-light"
                    } else {
                        "theme-dark"
                    }
                }
            };
            material_class = cfg.theme.material.css_class();
            if !cfg.theme.accent.trim().is_empty() {
                accent = cfg.theme.accent;
            }
        }
    }

    if let Ok(val) = std::env::var("PAPAPAD_AUTH_THEME") {
        let lower = val.trim().to_ascii_lowercase();
        if lower == "light" {
            theme_class = "theme-light";
        } else if lower == "dark" {
            theme_class = "theme-dark";
        }
    }

    (theme_class, material_class, accent)
}

/// 构建两段式统一认证窗口，供 `lock_screen` 与 `greeter` 共用。
pub fn build_window<F, S>(
    app: &gtk::Application,
    config: AuthConfig,
    verify_fn: F,
    on_success: S,
) -> gtk::ApplicationWindow
where
    F: Fn(String, String) -> Result<(), String> + Send + Sync + 'static,
    S: Fn() + 'static,
{
    let (theme_class, material_class, _) = load_auth_theme_config();
    let is_light = theme_class == "theme-light";

    let window = gtk::ApplicationWindow::new(app);
    window.set_title(Some(config.title));
    window.set_decorated(false);
    window.set_resizable(true);
    window.add_css_class("auth-window");
    window.add_css_class(theme_class);
    window.add_css_class(material_class);

    // 主布局：顶栏 + 两段式 Stack（幕布 / 认证）+ 底栏电源按钮
    let shell = gtk::Box::new(gtk::Orientation::Vertical, 0);
    shell.add_css_class("auth-shell");
    shell.set_hexpand(true);
    shell.set_vexpand(true);
    shell.set_halign(gtk::Align::Fill);
    shell.set_valign(gtk::Align::Fill);

    // ── 顶部栏：手绘 Logo（精确 108×36）+ 返回按钮（仅认证态显示）+ 状态胶囊 ─
    let topbar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    topbar.add_css_class("auth-topbar");
    topbar.set_hexpand(true);
    topbar.set_vexpand(false);
    topbar.set_valign(gtk::Align::Start);

    if let Some(tex) = load_scaled_logo_texture(108, 36) {
        let logo = gtk::Picture::for_paintable(&tex);
        logo.add_css_class("auth-logo");
        logo.set_size_request(108, 36);
        logo.set_hexpand(false);
        logo.set_vexpand(false);
        logo.set_halign(gtk::Align::Start);
        logo.set_valign(gtk::Align::Center);
        logo.set_can_shrink(true);
        logo.set_content_fit(gtk::ContentFit::Contain);
        topbar.append(&logo);
    }

    let back_btn = gtk::Button::with_label("← 返回");
    back_btn.add_css_class("auth-back-btn");
    back_btn.set_valign(gtk::Align::Center);
    back_btn.set_focusable(false);
    back_btn.set_can_focus(false);
    back_btn.set_visible(false);
    topbar.append(&back_btn);

    let top_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    top_spacer.set_hexpand(true);
    topbar.append(&top_spacer);

    let status_label = gtk::Label::new(None);
    status_label.add_css_class("auth-status-pill");
    status_label.set_valign(gtk::Align::Center);
    update_status_pill(&status_label);
    topbar.append(&status_label);
    {
        let status_label = status_label.clone();
        glib::timeout_add_seconds_local(30, move || {
            update_status_pill(&status_label);
            glib::ControlFlow::Continue
        });
    }
    shell.append(&topbar);

    // ── 两段式 Stack ────────────────────────────────────────────────────────
    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_transition_duration(260);
    stack.set_hexpand(true);
    stack.set_vexpand(true);

    // 第一段：信息展示幕布
    let curtain_page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    curtain_page.set_hexpand(true);
    curtain_page.set_vexpand(true);
    curtain_page.set_halign(gtk::Align::Fill);
    curtain_page.set_valign(gtk::Align::Fill);

    let curtain_top_spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    curtain_top_spacer.set_vexpand(true);
    curtain_page.append(&curtain_top_spacer);

    let curtain_clock = gtk::Label::new(Some("--:--"));
    curtain_clock.add_css_class("auth-curtain-clock");
    curtain_clock.set_halign(gtk::Align::Center);

    let curtain_date = gtk::Label::new(Some(""));
    curtain_date.add_css_class("auth-curtain-date");
    curtain_date.set_halign(gtk::Align::Center);

    curtain_page.append(&curtain_clock);
    curtain_page.append(&curtain_date);

    let curtain_bottom_spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    curtain_bottom_spacer.set_vexpand(true);
    curtain_page.append(&curtain_bottom_spacer);

    let curtain_hint = gtk::Label::new(Some(config.curtain_hint));
    curtain_hint.add_css_class("auth-curtain-hint");
    curtain_hint.set_halign(gtk::Align::Center);
    curtain_page.append(&curtain_hint);

    stack.add_named(&curtain_page, Some("curtain"));

    // 第二段：密码认证态
    let auth_page = gtk::Box::new(gtk::Orientation::Vertical, 6);
    auth_page.set_halign(gtk::Align::Center);
    auth_page.set_valign(gtk::Align::Center);
    auth_page.set_hexpand(true);
    auth_page.set_vexpand(true);

    let compact_clock = gtk::Label::new(Some("--:--"));
    compact_clock.add_css_class("auth-compact-clock");
    compact_clock.set_halign(gtk::Align::Center);

    let compact_date = gtk::Label::new(Some(""));
    compact_date.add_css_class("auth-compact-date");
    compact_date.set_halign(gtk::Align::Center);

    let card = gtk::Box::new(gtk::Orientation::Vertical, 14);
    card.add_css_class("auth-card");
    card.set_halign(gtk::Align::Center);

    let initial_user = config.users.first().cloned().unwrap_or(AuthUser {
        username: "tomdan".to_string(),
        display: "tomdan".to_string(),
    });
    let selected_username = Rc::new(RefCell::new(initial_user.username.clone()));

    let avatar = gtk::Label::new(Some(&avatar_initial(&initial_user.display)));
    avatar.add_css_class("auth-avatar");
    avatar.set_halign(gtk::Align::Center);
    avatar.set_valign(gtk::Align::Center);
    avatar.set_xalign(0.5);
    avatar.set_yalign(0.5);

    let username_label = gtk::Label::new(Some(&initial_user.display));
    username_label.add_css_class("auth-username");
    username_label.set_halign(gtk::Align::Center);

    card.append(&avatar);
    card.append(&username_label);

    let last_activity = Rc::new(Cell::new(Instant::now()));

    // 多用户时显示胶囊切换栏；单用户保持极简
    if config.users.len() > 1 {
        let user_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        user_row.set_halign(gtk::Align::Center);
        let buttons = Rc::new(RefCell::new(Vec::<gtk::Button>::new()));
        for (index, user) in config.users.iter().enumerate() {
            let btn = gtk::Button::with_label(&user.display);
            btn.add_css_class("auth-user-pill");
            if index == 0 {
                btn.add_css_class("auth-user-pill-selected");
            }
            let uname = user.username.clone();
            let dname = user.display.clone();
            let selected = Rc::clone(&selected_username);
            let buttons_ref = Rc::clone(&buttons);
            let avatar_ref = avatar.clone();
            let uname_label_ref = username_label.clone();
            let activity_ref = Rc::clone(&last_activity);
            btn.connect_clicked(move |clicked| {
                activity_ref.set(Instant::now());
                for other in buttons_ref.borrow().iter() {
                    other.remove_css_class("auth-user-pill-selected");
                }
                clicked.add_css_class("auth-user-pill-selected");
                *selected.borrow_mut() = uname.clone();
                avatar_ref.set_text(&avatar_initial(&dname));
                uname_label_ref.set_text(&dname);
            });
            buttons.borrow_mut().push(btn.clone());
            user_row.append(&btn);
        }
        card.append(&user_row);
    }

    // 密码输入 + 提交按钮
    let input_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    input_row.set_halign(gtk::Align::Center);

    let entry = gtk::PasswordEntry::new();
    entry.add_css_class("auth-entry");
    entry.set_placeholder_text(Some("输入密码"));
    entry.set_show_peek_icon(true);

    let submit_btn = gtk::Button::with_label("→");
    submit_btn.add_css_class("auth-submit");

    input_row.append(&entry);
    input_row.append(&submit_btn);
    card.append(&input_row);

    let error_label = gtk::Label::new(Some(""));
    error_label.add_css_class("auth-error");
    error_label.set_halign(gtk::Align::Center);
    card.append(&error_label);

    // ── 平板触控数字键盘（折叠式） ────────────────────────────────────────
    let keypad_revealer = gtk::Revealer::new();
    keypad_revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
    keypad_revealer.set_transition_duration(180);
    keypad_revealer.set_reveal_child(false);

    let keypad_toggle = gtk::Button::with_label("⌨ 触控数字键盘");
    keypad_toggle.add_css_class("auth-keypad-toggle");
    keypad_toggle.set_halign(gtk::Align::Center);
    {
        let revealer = keypad_revealer.clone();
        let activity_ref = Rc::clone(&last_activity);
        keypad_toggle.connect_clicked(move |_| {
            activity_ref.set(Instant::now());
            revealer.set_reveal_child(!revealer.reveals_child());
        });
    }
    card.append(&keypad_toggle);

    // 认证提交闭包（后台线程验证）
    let (tx, rx) = async_channel::unbounded::<Result<(), String>>();
    let verify_fn = Arc::new(verify_fn);
    let auth_msg = config.authenticating_label;
    let err_msg = config.error_label;
    let verifying = Rc::new(Cell::new(false));

    let submit_action: Rc<dyn Fn()> = {
        let selected = Rc::clone(&selected_username);
        let entry = entry.clone();
        let submit_btn = submit_btn.clone();
        let error_label = error_label.clone();
        let tx = tx.clone();
        let verify_fn = Arc::clone(&verify_fn);
        let activity_ref = Rc::clone(&last_activity);
        let verifying_ref = Rc::clone(&verifying);
        Rc::new(move || {
            activity_ref.set(Instant::now());
            if !entry.is_sensitive() {
                return;
            }
            let password = entry.text().to_string();
            if password.is_empty() {
                error_label.set_text("请输入密码");
                shake_entry(&entry);
                return;
            }
            let username = selected.borrow().clone();
            verifying_ref.set(true);
            entry.set_sensitive(false);
            submit_btn.set_sensitive(false);
            error_label.set_text(auth_msg);

            let tx = tx.clone();
            let verify_fn = Arc::clone(&verify_fn);
            std::thread::spawn(move || {
                let res = verify_fn(username, password);
                let _ = tx.send_blocking(res);
            });
        })
    };

    {
        let submit = Rc::clone(&submit_action);
        submit_btn.connect_clicked(move |_| submit());
    }
    {
        let submit = Rc::clone(&submit_action);
        entry.connect_activate(move |_| submit());
    }
    {
        let activity_ref = Rc::clone(&last_activity);
        entry.connect_changed(move |_| {
            activity_ref.set(Instant::now());
        });
    }

    // 3x4 数字键盘网格
    let keypad_grid = gtk::Grid::new();
    keypad_grid.add_css_class("auth-keypad");
    keypad_grid.set_row_spacing(8);
    keypad_grid.set_column_spacing(8);
    keypad_grid.set_halign(gtk::Align::Center);

    let keys = [
        ("1", 0, 0),
        ("2", 1, 0),
        ("3", 2, 0),
        ("4", 0, 1),
        ("5", 1, 1),
        ("6", 2, 1),
        ("7", 0, 2),
        ("8", 1, 2),
        ("9", 2, 2),
        ("⌫", 0, 3),
        ("0", 1, 3),
        ("✓", 2, 3),
    ];
    for (label, col, row) in keys {
        let btn = gtk::Button::with_label(label);
        btn.add_css_class("auth-key");
        if label == "✓" {
            btn.add_css_class("auth-key-confirm");
            let submit = Rc::clone(&submit_action);
            btn.connect_clicked(move |_| submit());
        } else if label == "⌫" {
            let entry_ref = entry.clone();
            let activity_ref = Rc::clone(&last_activity);
            btn.connect_clicked(move |_| {
                activity_ref.set(Instant::now());
                if !entry_ref.is_sensitive() {
                    return;
                }
                let mut text = entry_ref.text().to_string();
                text.pop();
                entry_ref.set_text(&text);
            });
        } else {
            let entry_ref = entry.clone();
            let activity_ref = Rc::clone(&last_activity);
            btn.connect_clicked(move |_| {
                activity_ref.set(Instant::now());
                if !entry_ref.is_sensitive() {
                    return;
                }
                let mut text = entry_ref.text().to_string();
                text.push_str(label);
                entry_ref.set_text(&text);
            });
        }
        keypad_grid.attach(&btn, col, row, 1, 1);
    }
    keypad_revealer.set_child(Some(&keypad_grid));
    card.append(&keypad_revealer);

    auth_page.append(&compact_clock);
    auth_page.append(&compact_date);
    auth_page.append(&card);
    stack.add_named(&auth_page, Some("auth"));
    stack.set_visible_child_name("curtain");

    shell.append(&stack);

    // 同步两段式时钟
    update_clocks(&curtain_clock, &curtain_date, &compact_clock, &compact_date);

    // ── 底部栏：右下角注销/电源快捷操作（仅认证态显示，防幕布态误触） ───────
    let bottom_bar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    bottom_bar.set_hexpand(true);
    bottom_bar.set_visible(false);
    let bottom_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    bottom_spacer.set_hexpand(true);
    bottom_bar.append(&bottom_spacer);

    if config.show_logout_action {
        let logout_btn = make_confirm_action_button("注销", "确认注销?", move || {
            let _ = Command::new("niri")
                .args(["msg", "action", "quit", "--skip-confirmation"])
                .spawn();
        });
        bottom_bar.append(&logout_btn);
    }

    if config.show_power_actions {
        let sleep_btn = gtk::Button::with_label("睡眠");
        sleep_btn.add_css_class("auth-power-btn");
        sleep_btn.set_focusable(false);
        sleep_btn.set_can_focus(false);
        sleep_btn.connect_clicked(|_| {
            let _ = Command::new("systemctl").arg("suspend").spawn();
        });
        bottom_bar.append(&sleep_btn);

        for (label, confirm_label, action) in [
            ("重启", "确认重启?", "reboot"),
            ("关机", "确认关机?", "poweroff"),
        ] {
            let btn = make_confirm_action_button(label, confirm_label, move || {
                let _ = Command::new("systemctl").arg(action).spawn();
            });
            bottom_bar.append(&btn);
        }
    }
    shell.append(&bottom_bar);

    // ── 背景与轻遮罩层（无论有无壁纸均有丝滑压暗过渡） ──────────────────────
    let scrim = gtk::Box::new(gtk::Orientation::Vertical, 0);
    scrim.add_css_class("auth-scrim");
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);
    scrim.set_halign(gtk::Align::Fill);
    scrim.set_valign(gtk::Align::Fill);

    let overlay = gtk::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);
    if let Some(wall_path) = find_wallpaper_path(is_light) {
        let pic = gtk::Picture::for_filename(&wall_path);
        pic.add_css_class("auth-wallpaper");
        pic.set_size_request(1, 1);
        pic.set_hexpand(true);
        pic.set_vexpand(true);
        pic.set_can_shrink(true);
        pic.set_content_fit(gtk::ContentFit::Cover);
        overlay.set_child(Some(&pic));
    } else {
        let base = gtk::Box::new(gtk::Orientation::Vertical, 0);
        base.set_hexpand(true);
        base.set_vexpand(true);
        overlay.set_child(Some(&base));
    }
    overlay.add_overlay(&scrim);
    overlay.add_overlay(&shell);
    window.set_child(Some(&overlay));

    // ── 两段式切换逻辑 ──────────────────────────────────────────────────────
    let in_auth = Rc::new(Cell::new(false));

    let show_auth: Rc<dyn Fn()> = {
        let stack = stack.clone();
        let scrim = scrim.clone();
        let back_btn = back_btn.clone();
        let bottom_bar = bottom_bar.clone();
        let entry = entry.clone();
        let in_auth = Rc::clone(&in_auth);
        let activity_ref = Rc::clone(&last_activity);
        Rc::new(move || {
            activity_ref.set(Instant::now());
            if in_auth.replace(true) {
                return;
            }
            scrim.add_css_class("auth-scrim-active");
            back_btn.set_visible(true);
            bottom_bar.set_visible(true);
            stack.set_visible_child_name("auth");
            let entry_focus = entry.clone();
            glib::timeout_add_local_once(Duration::from_millis(90), move || {
                entry_focus.grab_focus();
            });
        })
    };

    let show_curtain: Rc<dyn Fn()> = {
        let stack = stack.clone();
        let scrim = scrim.clone();
        let back_btn = back_btn.clone();
        let bottom_bar = bottom_bar.clone();
        let entry = entry.clone();
        let error_label = error_label.clone();
        let keypad_revealer = keypad_revealer.clone();
        let in_auth = Rc::clone(&in_auth);
        Rc::new(move || {
            if !in_auth.replace(false) {
                return;
            }
            scrim.remove_css_class("auth-scrim-active");
            back_btn.set_visible(false);
            bottom_bar.set_visible(false);
            entry.set_text("");
            error_label.set_text("");
            keypad_revealer.set_reveal_child(false);
            stack.set_visible_child_name("curtain");
        })
    };

    // 返回幕布按钮
    {
        let show_curtain = Rc::clone(&show_curtain);
        back_btn.connect_clicked(move |_| show_curtain());
    }

    // 第一段：单击/轻触进入认证态
    {
        let click = gtk::GestureClick::new();
        let show_auth = Rc::clone(&show_auth);
        click.connect_released(move |_, _, _, _| {
            show_auth();
        });
        curtain_page.add_controller(click);
    }

    // 第一段：上滑手势进入认证态
    {
        let drag = gtk::GestureDrag::new();
        let show_auth = Rc::clone(&show_auth);
        drag.connect_drag_update(move |_, _, offset_y| {
            if offset_y < -48.0 {
                show_auth();
            }
        });
        curtain_page.add_controller(drag);
    }

    // 键盘交互：幕布态按任意非修饰键进入认证态；认证态按 Esc 退回幕布
    {
        let key_ctrl = gtk::EventControllerKey::new();
        let show_auth = Rc::clone(&show_auth);
        let show_curtain = Rc::clone(&show_curtain);
        let in_auth_ref = Rc::clone(&in_auth);
        let activity_ref = Rc::clone(&last_activity);
        let verifying_ref = Rc::clone(&verifying);
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if !in_auth_ref.get() {
                if !is_modifier_key(key) {
                    show_auth();
                }
                // 彻底拦截幕布唤醒按键，防止穿透误触任何按钮（如注销/关机）
                return glib::Propagation::Stop;
            }
            activity_ref.set(Instant::now());
            if key == gdk::Key::Escape && !verifying_ref.get() {
                show_curtain();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(key_ctrl);
    }

    // 每秒更新时钟 + 25 秒无操作自动退回幕布
    {
        let curtain_clock = curtain_clock.clone();
        let curtain_date = curtain_date.clone();
        let compact_clock = compact_clock.clone();
        let compact_date = compact_date.clone();
        let show_curtain = Rc::clone(&show_curtain);
        let in_auth_ref = Rc::clone(&in_auth);
        let activity_ref = Rc::clone(&last_activity);
        let verifying_ref = Rc::clone(&verifying);
        glib::timeout_add_seconds_local(1, move || {
            update_clocks(&curtain_clock, &curtain_date, &compact_clock, &compact_date);
            if in_auth_ref.get()
                && !verifying_ref.get()
                && activity_ref.get().elapsed() >= AUTH_IDLE_TIMEOUT
            {
                show_curtain();
            }
            glib::ControlFlow::Continue
        });
    }

    // 监听后台认证结果
    {
        let entry = entry.clone();
        let submit_btn = submit_btn.clone();
        let error_label = error_label.clone();
        let verifying_ref = Rc::clone(&verifying);
        let activity_ref = Rc::clone(&last_activity);
        let _ = glib::timeout_add_local(Duration::from_millis(60), move || {
            while let Ok(result) = rx.try_recv() {
                verifying_ref.set(false);
                activity_ref.set(Instant::now());
                match result {
                    Ok(()) => {
                        on_success();
                        return glib::ControlFlow::Break;
                    }
                    Err(detail) => {
                        eprintln!("auth_screen verify failed: {detail}");
                        error_label.set_text(err_msg);
                        entry.set_text("");
                        entry.set_sensitive(true);
                        submit_btn.set_sensitive(true);
                        entry.grab_focus();
                        shake_entry(&entry);
                    }
                }
            }
            glib::ControlFlow::Continue
        });
    }

    window
}

fn make_confirm_action_button<F>(
    label: &'static str,
    confirm_label: &'static str,
    action: F,
) -> gtk::Button
where
    F: Fn() + 'static,
{
    let btn = gtk::Button::with_label(label);
    btn.add_css_class("auth-power-btn");
    btn.set_focusable(false);
    btn.set_can_focus(false);
    let armed = Rc::new(Cell::new(false));
    let generation = Rc::new(Cell::new(0u64));
    let armed_click = Rc::clone(&armed);
    let gen_click = Rc::clone(&generation);
    let btn_click = btn.clone();
    btn.connect_clicked(move |_| {
        if armed_click.replace(false) {
            gen_click.set(gen_click.get() + 1);
            btn_click.set_label(label);
            action();
            return;
        }
        armed_click.set(true);
        let my_gen = gen_click.get() + 1;
        gen_click.set(my_gen);
        btn_click.set_label(confirm_label);
        let armed_reset = Rc::clone(&armed_click);
        let gen_reset = Rc::clone(&gen_click);
        let btn_reset = btn_click.clone();
        glib::timeout_add_local_once(Duration::from_secs(3), move || {
            if gen_reset.get() == my_gen {
                armed_reset.set(false);
                btn_reset.set_label(label);
            }
        });
    });
    btn
}

fn is_modifier_key(key: gdk::Key) -> bool {
    matches!(
        key,
        gdk::Key::Shift_L
            | gdk::Key::Shift_R
            | gdk::Key::Control_L
            | gdk::Key::Control_R
            | gdk::Key::Alt_L
            | gdk::Key::Alt_R
            | gdk::Key::Super_L
            | gdk::Key::Super_R
            | gdk::Key::Meta_L
            | gdk::Key::Meta_R
            | gdk::Key::Caps_Lock
            | gdk::Key::Num_Lock
    )
}

fn load_scaled_logo_texture(width: u32, height: u32) -> Option<gdk::Texture> {
    let img = image::load_from_memory(BRAND_LOGO_PNG).ok()?.to_rgba8();
    let resized = image::imageops::resize(&img, width, height, image::imageops::FilterType::Lanczos3);
    let stride = (width * 4) as usize;
    let bytes = glib::Bytes::from_owned(resized.into_raw());
    Some(
        gdk::MemoryTexture::new(
            width as i32,
            height as i32,
            gdk::MemoryFormat::R8g8b8a8,
            &bytes,
            stride,
        )
        .upcast(),
    )
}

fn shake_entry(entry: &gtk::PasswordEntry) {
    let entry = entry.clone();
    let step = Rc::new(Cell::new(0u8));
    glib::timeout_add_local(Duration::from_millis(55), move || {
        let s = step.get();
        entry.remove_css_class("auth-entry-shake-left");
        entry.remove_css_class("auth-entry-shake-right");
        match s {
            0 | 2 | 4 => entry.add_css_class("auth-entry-shake-left"),
            1 | 3 => entry.add_css_class("auth-entry-shake-right"),
            _ => return glib::ControlFlow::Break,
        }
        step.set(s + 1);
        glib::ControlFlow::Continue
    });
}

fn avatar_initial(name: &str) -> String {
    name.chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "P".to_string())
}

fn update_clocks(
    curtain_clock: &gtk::Label,
    curtain_date: &gtk::Label,
    compact_clock: &gtk::Label,
    compact_date: &gtk::Label,
) {
    let now = Local::now();
    let weekday = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"]
        [now.weekday().num_days_from_monday() as usize];
    let time_str = now.format("%H:%M").to_string();
    let date_str = format!("{}月{}日 {weekday}", now.month(), now.day());
    curtain_clock.set_text(&time_str);
    curtain_date.set_text(&date_str);
    compact_clock.set_text(&time_str);
    compact_date.set_text(&date_str);
}

fn update_status_pill(label: &gtk::Label) {
    let mut parts = Vec::new();

    // Wi-Fi 在线状态
    if is_wifi_connected() {
        parts.push("Wi-Fi".to_string());
    }

    // 电量
    if let Ok(entries) = fs::read_dir("/sys/class/power_supply") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("BAT") {
                continue;
            }
            let dir = entry.path();
            let cap = fs::read_to_string(dir.join("capacity"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok());
            let status = fs::read_to_string(dir.join("status"))
                .unwrap_or_default()
                .trim()
                .to_string();
            if let Some(pct) = cap {
                let prefix = if status == "Charging" { "⚡ " } else { "" };
                parts.push(format!("{prefix}{pct}%"));
                break;
            }
        }
    }

    if parts.is_empty() {
        label.set_visible(false);
    } else {
        label.set_text(&parts.join("  ·  "));
        label.set_visible(true);
    }
}

fn is_wifi_connected() -> bool {
    let Ok(entries) = fs::read_dir("/sys/class/net") else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("wl") {
            continue;
        }
        if let Ok(state) = fs::read_to_string(entry.path().join("operstate")) {
            if state.trim() == "up" {
                return true;
            }
        }
    }
    false
}

fn find_wallpaper_path(is_light: bool) -> Option<PathBuf> {
    // 1. 优先读取配置文件中对应亮/暗的壁纸
    let cfg_path = config::config_path();
    if cfg_path.is_file() {
        if let Ok(cfg) = Config::load_from(&cfg_path) {
            let ordered = if is_light {
                [&cfg.wallpaper.light, &cfg.wallpaper.dark]
            } else {
                [&cfg.wallpaper.dark, &cfg.wallpaper.light]
            };
            let home = std::env::var("HOME").unwrap_or_default();
            for raw in ordered {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let expanded = if let Some(sub) = trimmed.strip_prefix("~/") {
                    PathBuf::from(&home).join(sub)
                } else {
                    PathBuf::from(trimmed)
                };
                if expanded.is_file() {
                    return Some(expanded);
                }
            }
        }
    }
    // 2. 回退到系统共享壁纸路径（greeter 用户可读）
    for shared in [
        "/usr/share/papapad/lock-wallpaper.jpg",
        "/usr/share/papapad/lock-wallpaper.png",
        "/usr/share/papapad/lock-wallpaper.webp",
    ] {
        let p = PathBuf::from(shared);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

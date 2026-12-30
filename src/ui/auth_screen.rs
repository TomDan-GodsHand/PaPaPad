//! PaPaPad 统一认证界面（方案 A · Windows 11 原生沉浸风 Fluent Spotlight）。
//!
//! 开机登录（Greeter）与锁屏（Lock Screen）共用同一套布局、样式与交互：
//! 1. 幕布态：纯净壁纸（无 Wi-Fi/电量、无文字提示）+ 大时钟/日期 + 底部极简向上箭头；
//! 2. 认证态：异步预模糊壁纸 + Smoke 遮罩（`cage` 与 `niri` 下 100% 视觉一致），
//!    中央无卡片呈现头像、用户名、Fluent 2 `4px` 密码框（底部 `2px` 焦点线）与折叠数字键盘；
//!    多用户 Greeter 在左下角显示 Win11 风格用户切换列表；
//!    右下角仅保留单个电源图标按钮，点击向上展开 Fluent 2 Acrylic 菜单（睡眠/重启/关机/注销）。

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, Timelike};
use gtk4 as gtk;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use image::imageops::FilterType;
use tracing::info;
use zeroize::Zeroize;

use crate::backend::wallpaper::compute_top_band_light_text;
use crate::core::config::{self, Config};
use crate::core::runtime_state;
use crate::core::state::ThemeScheme;
use crate::core::theme::build_accent_css;
use crate::ui::metrics::{
    AUTH_CENTER_SPACING, AUTH_CURTAIN_SPACING, AUTH_INPUT_ROW_SPACING, AUTH_KEYPAD_SPACING,
    AUTH_POWER_ITEM_SPACING, AUTH_POWER_MENU_SPACING, AUTH_TOPBAR_SPACING, AUTH_USER_LIST_SPACING,
    AUTH_USER_ROW_SPACING,
};

const AUTH_SCREEN_CSS: &str = include_str!("../../style/auth_screen.css");
const AUTH_IDLE_TIMEOUT: Duration = Duration::from_secs(25);
const DEFAULT_FLUENT_ACCENT: &str = "#0078D4";
const BLUR_MAX_DIM: u32 = 720;
const BLUR_SIGMA: f32 = 14.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthUser {
    pub username: String,
    pub display: String,
}

pub struct AuthConfig {
    pub title: &'static str,
    pub users: Vec<AuthUser>,
    pub authenticating_label: &'static str,
    pub error_label: &'static str,
    pub show_logout_action: bool,
    pub show_power_actions: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthUiEvent {
    FaceScanning(String),
    FaceHint(String),
    FaceUnavailable,
    FaceFailed(String),
    Unlocked,
    PasswordError(String),
}

#[derive(Clone)]
pub struct AuthSessionHandle {
    pub events: async_channel::Receiver<AuthUiEvent>,
    submit: Arc<dyn Fn(String) + Send + Sync>,
    cancel: Arc<dyn Fn() + Send + Sync>,
}

impl AuthSessionHandle {
    pub fn new<S, C>(events: async_channel::Receiver<AuthUiEvent>, submit: S, cancel: C) -> Self
    where
        S: Fn(String) + Send + Sync + 'static,
        C: Fn() + Send + Sync + 'static,
    {
        Self {
            events,
            submit: Arc::new(submit),
            cancel: Arc::new(cancel),
        }
    }

    pub fn submit_password(&self, password: String) {
        (self.submit)(password);
    }

    pub fn cancel(&self) {
        (self.cancel)();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AuthEnv {
    theme_class: &'static str,
    form_class: &'static str,
    accent: String,
    wallpaper_path: Option<PathBuf>,
}

struct DecodedWallpapers {
    sharp_w: i32,
    sharp_h: i32,
    sharp_rgba: Vec<u8>,
    blur_w: i32,
    blur_h: i32,
    blur_rgba: Vec<u8>,
    light_text: bool,
}

/// 统一加载 CSS 与动态强调色 provider（每个认证进程只需调用一次）。
pub fn install_css() {
    if let Some(display) = gdk::Display::default() {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(AUTH_SCREEN_CSS);
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let env = load_auth_env();
        let accent_provider = gtk::CssProvider::new();
        accent_provider.load_from_string(&build_accent_css(&env.accent));
        gtk::style_context_add_provider_for_display(
            &display,
            &accent_provider,
            gtk::STYLE_PROVIDER_PRIORITY_USER,
        );
    }
}

/// 解析用户名对应的展示名（读取 `/etc/passwd` 的 GECOS 首段，缺失时回退用户名）。
pub fn resolve_user_display(username: &str) -> String {
    if let Ok(text) = fs::read_to_string("/etc/passwd") {
        for line in text.lines() {
            let parts: Vec<&str> = line.split(':').collect();
            if parts.len() >= 5 && parts[0] == username {
                let gecos = parts[4].split(',').next().unwrap_or("").trim();
                if !gecos.is_empty() {
                    return gecos.to_string();
                }
                break;
            }
        }
    }
    username.to_string()
}

fn load_auth_env() -> AuthEnv {
    let mut env = AuthEnv {
        theme_class: "theme-dark",
        form_class: "mode-desktop",
        accent: DEFAULT_FLUENT_ACCENT.to_string(),
        wallpaper_path: None,
    };

    let cfg_path = config::config_path();
    let cfg = if cfg_path.is_file() {
        Config::load_from(&cfg_path).ok()
    } else {
        None
    };
    let live = runtime_state::read();

    if cfg.is_some() || live.is_some() {
        if let Some(ref cfg) = cfg {
            env.theme_class = scheme_to_theme_class(cfg.theme.scheme);
            if !cfg.theme.accent.trim().is_empty() {
                env.accent = cfg.theme.accent.clone();
            }
        }
        if let Some(ref live) = live {
            env.theme_class = normalize_theme_class(&live.theme_class, env.theme_class);
            env.form_class = normalize_form_class(&live.form_factor);
            if !live.accent.trim().is_empty() {
                env.accent = live.accent.clone();
            }
        }
        if let Some(ref cfg) = cfg {
            if cfg.wallpaper.enabled {
                env.wallpaper_path = resolve_config_wallpaper(
                    env.theme_class == "theme-light",
                    &cfg.wallpaper.light,
                    &cfg.wallpaper.dark,
                );
            }
        }
    } else if let Some((sync, dir)) = runtime_state::read_greeter_sync() {
        env.theme_class = normalize_theme_class(&sync.theme_class, env.theme_class);
        env.form_class = normalize_form_class(&sync.form_factor);
        if !sync.accent.trim().is_empty() {
            env.accent = sync.accent;
        }
        if sync.wallpaper_enabled {
            let is_light = env.theme_class == "theme-light";
            let ordered = if is_light {
                [&sync.wallpaper_light_file, &sync.wallpaper_dark_file]
            } else {
                [&sync.wallpaper_dark_file, &sync.wallpaper_light_file]
            };
            for candidate in ordered.into_iter().flatten() {
                let p = dir.join(candidate);
                if p.is_file() {
                    env.wallpaper_path = Some(p);
                    break;
                }
            }
        }
    }

    if env.wallpaper_path.is_none() {
        env.wallpaper_path = fallback_shared_wallpaper();
    }

    if let Ok(val) = std::env::var("PAPAPAD_AUTH_THEME") {
        let lower = val.trim().to_ascii_lowercase();
        if lower == "light" {
            env.theme_class = "theme-light";
        } else if lower == "dark" {
            env.theme_class = "theme-dark";
        }
    }
    if let Ok(val) = std::env::var("PAPAPAD_AUTH_MODE") {
        let lower = val.trim().to_ascii_lowercase();
        if lower == "tablet" {
            env.form_class = "mode-tablet";
        } else if lower == "desktop" {
            env.form_class = "mode-desktop";
        }
    }

    env
}

fn scheme_to_theme_class(scheme: ThemeScheme) -> &'static str {
    match scheme {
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
    }
}

fn normalize_theme_class(raw: &str, fallback: &'static str) -> &'static str {
    match raw.trim() {
        "theme-light" | "light" => "theme-light",
        "theme-dark" | "dark" => "theme-dark",
        _ => fallback,
    }
}

fn normalize_form_class(raw: &str) -> &'static str {
    if raw.trim() == "tablet" {
        "mode-tablet"
    } else {
        "mode-desktop"
    }
}

fn resolve_config_wallpaper(is_light: bool, light: &str, dark: &str) -> Option<PathBuf> {
    let ordered = if is_light { [light, dark] } else { [dark, light] };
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
    None
}

fn fallback_shared_wallpaper() -> Option<PathBuf> {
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

/// 构建统一认证窗口（方案 A · Fluent Spotlight），供 `lock_screen` 与 `greeter` 共用。
pub fn build_window<F, S>(
    app: &gtk::Application,
    config: AuthConfig,
    start_session: F,
    on_success: S,
) -> gtk::ApplicationWindow
where
    F: Fn(&str) -> AuthSessionHandle + 'static,
    S: Fn() + 'static,
{
    let env = load_auth_env();
    info!(
        theme = env.theme_class,
        form = env.form_class,
        accent = %env.accent,
        wallpaper = ?env.wallpaper_path.as_deref().map(|p| p.display().to_string()),
        "认证界面环境已解析"
    );
    let initial_curtain_class = if env.theme_class == "theme-light" {
        "curtain-on-light"
    } else {
        "curtain-on-dark"
    };

    let window = gtk::ApplicationWindow::new(app);
    window.set_title(Some(config.title));
    window.set_decorated(false);
    window.set_resizable(true);
    window.add_css_class("auth-window");
    window.add_css_class(env.theme_class);
    window.add_css_class(env.form_class);
    window.add_css_class(initial_curtain_class);

    // ── 最底层：清晰壁纸 + 预模糊壁纸 + Smoke 遮罩 ─────────────────────────
    let overlay = gtk::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    let bg_base = gtk::Box::new(gtk::Orientation::Vertical, 0);
    bg_base.set_hexpand(true);
    bg_base.set_vexpand(true);
    overlay.set_child(Some(&bg_base));

    let sharp_pic = gtk::Picture::new();
    sharp_pic.add_css_class("auth-wallpaper-sharp");
    sharp_pic.set_hexpand(true);
    sharp_pic.set_vexpand(true);
    sharp_pic.set_can_shrink(true);
    sharp_pic.set_content_fit(gtk::ContentFit::Cover);
    sharp_pic.set_visible(false);
    overlay.add_overlay(&sharp_pic);

    let blur_pic = gtk::Picture::new();
    blur_pic.add_css_class("auth-wallpaper-blur");
    blur_pic.set_hexpand(true);
    blur_pic.set_vexpand(true);
    blur_pic.set_can_shrink(true);
    blur_pic.set_content_fit(gtk::ContentFit::Cover);
    blur_pic.set_visible(false);
    overlay.add_overlay(&blur_pic);

    let scrim = gtk::Box::new(gtk::Orientation::Vertical, 0);
    scrim.add_css_class("auth-scrim");
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);
    overlay.add_overlay(&scrim);

    // 后台线程异步解码与预模糊壁纸，零阻塞 GTK 主线程
    if let Some(wall_path) = env.wallpaper_path.clone() {
        let (tx, rx) = async_channel::bounded::<Option<DecodedWallpapers>>(1);
        std::thread::spawn(move || {
            let decoded = decode_wallpapers(&wall_path);
            let _ = tx.send_blocking(decoded);
        });
        let win_weak = window.downgrade();
        let sharp_ref = sharp_pic.clone();
        let blur_ref = blur_pic.clone();
        glib::spawn_future_local(async move {
            let Ok(Some(decoded)) = rx.recv().await else {
                return;
            };
            let sharp_tex = make_rgba_texture(decoded.sharp_w, decoded.sharp_h, decoded.sharp_rgba);
            let blur_tex = make_rgba_texture(decoded.blur_w, decoded.blur_h, decoded.blur_rgba);
            sharp_ref.set_paintable(Some(&sharp_tex));
            sharp_ref.set_visible(true);
            blur_ref.set_paintable(Some(&blur_tex));
            blur_ref.set_visible(true);
            if let Some(win) = win_weak.upgrade() {
                win.remove_css_class("curtain-on-light");
                win.remove_css_class("curtain-on-dark");
                if decoded.light_text {
                    win.add_css_class("curtain-on-dark");
                } else {
                    win.add_css_class("curtain-on-light");
                }
            }
        });
    }

    // ── 两段式 Stack：幕布态 ↔ Fluent Spotlight 认证态 ─────────────────────
    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_transition_duration(240);
    stack.set_hexpand(true);
    stack.set_vexpand(true);

    // 第一段：纯净幕布态（无 Wi-Fi/电量、无文字提示、仅极简向上箭头）
    let curtain_page = gtk::Box::new(gtk::Orientation::Vertical, AUTH_CURTAIN_SPACING);
    curtain_page.add_css_class("auth-curtain-page");
    curtain_page.set_hexpand(true);
    curtain_page.set_vexpand(true);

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

    let curtain_arrow = gtk::Button::from_icon_name("go-up-symbolic");
    curtain_arrow.add_css_class("auth-curtain-arrow");
    curtain_arrow.set_halign(gtk::Align::Center);
    curtain_arrow.set_focusable(false);
    curtain_arrow.set_can_focus(false);
    curtain_arrow.set_tooltip_text(Some("进入认证"));
    curtain_page.append(&curtain_arrow);

    stack.add_named(&curtain_page, Some("curtain"));

    // 第二段：Fluent Spotlight 认证态（无卡片浮层）
    let auth_overlay = gtk::Overlay::new();
    auth_overlay.set_hexpand(true);
    auth_overlay.set_vexpand(true);

    let auth_stage = gtk::Box::new(gtk::Orientation::Vertical, 0);
    auth_stage.add_css_class("auth-stage-box");
    auth_stage.set_hexpand(true);
    auth_stage.set_vexpand(true);

    // 顶栏：左侧 ← 返回，右侧极简紧凑时间/日期（无 Wi-Fi/电量）
    let topbar = gtk::Box::new(gtk::Orientation::Horizontal, AUTH_TOPBAR_SPACING);
    topbar.add_css_class("auth-topbar");
    topbar.set_hexpand(true);

    let top_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    top_spacer.set_hexpand(true);
    topbar.append(&top_spacer);

    let corner_clock = gtk::Label::new(Some(""));
    corner_clock.add_css_class("auth-corner-clock");
    corner_clock.set_valign(gtk::Align::Center);
    topbar.append(&corner_clock);

    auth_stage.append(&topbar);

    // 中央身份与密码区（无大卡片）
    let center_top = gtk::Box::new(gtk::Orientation::Vertical, 0);
    center_top.set_vexpand(true);
    auth_stage.append(&center_top);

    let center_stack = gtk::Box::new(gtk::Orientation::Vertical, AUTH_CENTER_SPACING);
    center_stack.add_css_class("auth-center-stack");
    center_stack.set_halign(gtk::Align::Center);
    center_stack.set_valign(gtk::Align::Center);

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

    let input_row = gtk::Box::new(gtk::Orientation::Horizontal, AUTH_INPUT_ROW_SPACING);
    input_row.add_css_class("auth-input-row");
    input_row.set_halign(gtk::Align::Center);

    let entry = gtk::PasswordEntry::new();
    entry.add_css_class("auth-entry");
    entry.set_placeholder_text(Some("输入密码"));
    entry.set_show_peek_icon(true);

    let submit_btn = gtk::Button::from_icon_name("go-next-symbolic");
    submit_btn.add_css_class("auth-submit");
    submit_btn.set_tooltip_text(Some("提交"));

    input_row.append(&entry);
    input_row.append(&submit_btn);

    let error_label = gtk::Label::new(Some(""));
    error_label.add_css_class("auth-error");
    error_label.set_halign(gtk::Align::Center);

    let face_retry_btn = gtk::Button::new();
    face_retry_btn.add_css_class("auth-face-retry");
    face_retry_btn.set_halign(gtk::Align::Center);
    face_retry_btn.set_focusable(false);
    face_retry_btn.set_can_focus(false);
    face_retry_btn.set_visible(false);
    let fr_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    fr_box.append(&gtk::Image::from_icon_name("avatar-default-symbolic"));
    fr_box.append(&gtk::Label::new(Some("重新刷脸")));
    face_retry_btn.set_child(Some(&fr_box));

    let last_activity = Rc::new(Cell::new(Instant::now()));

    let keypad_revealer = gtk::Revealer::new();
    keypad_revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
    keypad_revealer.set_transition_duration(180);
    keypad_revealer.set_reveal_child(false);

    let keypad_toggle = gtk::Button::new();
    keypad_toggle.add_css_class("auth-keypad-toggle");
    keypad_toggle.set_halign(gtk::Align::Center);
    keypad_toggle.set_focusable(false);
    keypad_toggle.set_can_focus(false);
    let kt_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    kt_box.append(&gtk::Image::from_icon_name("input-keyboard-symbolic"));
    let keypad_toggle_label = gtk::Label::new(Some("触控数字键盘"));
    kt_box.append(&keypad_toggle_label);
    keypad_toggle.set_child(Some(&kt_box));

    {
        let revealer = keypad_revealer.clone();
        let label_ref = keypad_toggle_label.clone();
        let activity_ref = Rc::clone(&last_activity);
        keypad_toggle.connect_clicked(move |_| {
            activity_ref.set(Instant::now());
            let show = !revealer.reveals_child();
            revealer.set_reveal_child(show);
            label_ref.set_text(if show {
                "收起数字键盘"
            } else {
                "触控数字键盘"
            });
        });
    }

    center_stack.append(&avatar);
    center_stack.append(&username_label);
    center_stack.append(&input_row);
    center_stack.append(&error_label);
    center_stack.append(&face_retry_btn);
    center_stack.append(&keypad_toggle);
    center_stack.append(&keypad_revealer);

    auth_stage.append(&center_stack);

    let center_bottom = gtk::Box::new(gtk::Orientation::Vertical, 0);
    center_bottom.set_vexpand(true);
    auth_stage.append(&center_bottom);

    auth_overlay.set_child(Some(&auth_stage));

    // 交互式认证会话状态（进入认证态自动触发人脸识别，同时密码框随时可输入）
    let start_session: Rc<dyn Fn(&str) -> AuthSessionHandle> = Rc::new(start_session);
    let on_success: Rc<dyn Fn()> = Rc::new(on_success);
    let auth_msg = config.authenticating_label;
    let err_msg = config.error_label;
    let verifying = Rc::new(Cell::new(false));
    let face_scanning = Rc::new(Cell::new(false));
    let face_supported = Rc::new(Cell::new(true));
    let succeeded = Rc::new(Cell::new(false));
    let session_gen = Rc::new(Cell::new(0u64));
    let active_session: Rc<RefCell<Option<AuthSessionHandle>>> = Rc::new(RefCell::new(None));
    let in_auth = Rc::new(Cell::new(false));

    let cancel_session: Rc<dyn Fn()> = {
        let active_session = Rc::clone(&active_session);
        let session_gen = Rc::clone(&session_gen);
        let face_scanning = Rc::clone(&face_scanning);
        let avatar = avatar.clone();
        let face_retry_btn = face_retry_btn.clone();
        Rc::new(move || {
            session_gen.set(session_gen.get().wrapping_add(1));
            if let Some(old) = active_session.borrow_mut().take() {
                old.cancel();
            }
            face_scanning.set(false);
            avatar.remove_css_class("is-face-scanning");
            face_retry_btn.set_visible(false);
        })
    };

    let begin_session: Rc<dyn Fn()> = {
        let start_session = Rc::clone(&start_session);
        let on_success = Rc::clone(&on_success);
        let selected = Rc::clone(&selected_username);
        let active_session = Rc::clone(&active_session);
        let session_gen = Rc::clone(&session_gen);
        let verifying = Rc::clone(&verifying);
        let face_scanning = Rc::clone(&face_scanning);
        let face_supported = Rc::clone(&face_supported);
        let succeeded = Rc::clone(&succeeded);
        let avatar = avatar.clone();
        let entry = entry.clone();
        let submit_btn = submit_btn.clone();
        let error_label = error_label.clone();
        let face_retry_btn = face_retry_btn.clone();
        let activity_ref = Rc::clone(&last_activity);
        Rc::new(move || {
            if succeeded.get() {
                return;
            }
            let my_gen = session_gen.get().wrapping_add(1);
            session_gen.set(my_gen);
            if let Some(old) = active_session.borrow_mut().take() {
                old.cancel();
            }
            face_scanning.set(false);
            avatar.remove_css_class("is-face-scanning");
            avatar.remove_css_class("is-face-ok");
            face_retry_btn.set_visible(false);

            let username = selected.borrow().clone();
            let handle = start_session(&username);
            let rx = handle.events.clone();
            *active_session.borrow_mut() = Some(handle);

            let session_gen_ev = Rc::clone(&session_gen);
            let active_session_ev = Rc::clone(&active_session);
            let verifying_ev = Rc::clone(&verifying);
            let face_scanning_ev = Rc::clone(&face_scanning);
            let face_supported_ev = Rc::clone(&face_supported);
            let succeeded_ev = Rc::clone(&succeeded);
            let on_success_ev = Rc::clone(&on_success);
            let avatar_ev = avatar.clone();
            let entry_ev = entry.clone();
            let submit_ev = submit_btn.clone();
            let error_ev = error_label.clone();
            let retry_ev = face_retry_btn.clone();
            let activity_ev = Rc::clone(&activity_ref);
            glib::spawn_future_local(async move {
                while let Ok(event) = rx.recv().await {
                    if session_gen_ev.get() != my_gen || succeeded_ev.get() {
                        break;
                    }
                    activity_ev.set(Instant::now());
                    match event {
                        AuthUiEvent::FaceScanning(msg) => {
                            face_scanning_ev.set(true);
                            avatar_ev.add_css_class("is-face-scanning");
                            retry_ev.set_visible(false);
                            if !verifying_ev.get() {
                                error_ev.remove_css_class("is-error");
                                error_ev.add_css_class("is-busy");
                                error_ev.set_text(&msg);
                            }
                        }
                        AuthUiEvent::FaceHint(msg) => {
                            if !verifying_ev.get() {
                                error_ev.remove_css_class("is-error");
                                error_ev.add_css_class("is-busy");
                                error_ev.set_text(&msg);
                            }
                        }
                        AuthUiEvent::FaceUnavailable => {
                            face_supported_ev.set(false);
                            face_scanning_ev.set(false);
                            avatar_ev.remove_css_class("is-face-scanning");
                            retry_ev.set_visible(false);
                        }
                        AuthUiEvent::FaceFailed(msg) => {
                            face_scanning_ev.set(false);
                            avatar_ev.remove_css_class("is-face-scanning");
                            if !verifying_ev.get() {
                                error_ev.remove_css_class("is-error");
                                error_ev.remove_css_class("is-busy");
                                error_ev.set_text(&msg);
                                if face_supported_ev.get() {
                                    retry_ev.set_visible(true);
                                }
                            }
                        }
                        AuthUiEvent::Unlocked => {
                            succeeded_ev.set(true);
                            face_scanning_ev.set(false);
                            verifying_ev.set(false);
                            avatar_ev.remove_css_class("is-face-scanning");
                            avatar_ev.add_css_class("is-face-ok");
                            retry_ev.set_visible(false);
                            error_ev.remove_css_class("is-error");
                            error_ev.add_css_class("is-busy");
                            error_ev.set_text("验证通过");
                            if let Some(old) = active_session_ev.borrow_mut().take() {
                                old.cancel();
                            }
                            on_success_ev();
                            break;
                        }
                        AuthUiEvent::PasswordError(detail) => {
                            eprintln!("auth_screen verify failed: {detail}");
                            active_session_ev.borrow_mut().take();
                            verifying_ev.set(false);
                            face_scanning_ev.set(false);
                            avatar_ev.remove_css_class("is-face-scanning");
                            error_ev.remove_css_class("is-busy");
                            error_ev.add_css_class("is-error");
                            error_ev.set_text(err_msg);
                            entry_ev.add_css_class("is-error");
                            entry_ev.set_text("");
                            entry_ev.set_sensitive(true);
                            submit_ev.set_sensitive(true);
                            entry_ev.grab_focus();
                            shake_entry(&entry_ev);
                            if face_supported_ev.get() {
                                retry_ev.set_visible(true);
                            }
                        }
                    }
                }
            });
        })
    };

    {
        let begin_session = Rc::clone(&begin_session);
        let entry = entry.clone();
        let activity_ref = Rc::clone(&last_activity);
        let verifying_ref = Rc::clone(&verifying);
        face_retry_btn.connect_clicked(move |_| {
            activity_ref.set(Instant::now());
            if verifying_ref.get() {
                return;
            }
            entry.remove_css_class("is-error");
            begin_session();
            entry.grab_focus();
        });
    }

    let submit_action: Rc<dyn Fn()> = {
        let active_session = Rc::clone(&active_session);
        let begin_session = Rc::clone(&begin_session);
        let entry = entry.clone();
        let submit_btn = submit_btn.clone();
        let error_label = error_label.clone();
        let face_retry_btn = face_retry_btn.clone();
        let activity_ref = Rc::clone(&last_activity);
        let verifying_ref = Rc::clone(&verifying);
        Rc::new(move || {
            activity_ref.set(Instant::now());
            if !entry.is_sensitive() || verifying_ref.get() {
                return;
            }
            let mut password = entry.text().to_string();
            if password.is_empty() {
                entry.add_css_class("is-error");
                error_label.remove_css_class("is-busy");
                error_label.add_css_class("is-error");
                error_label.set_text("请输入密码");
                shake_entry(&entry);
                return;
            }
            verifying_ref.set(true);
            entry.remove_css_class("is-error");
            entry.set_sensitive(false);
            submit_btn.set_sensitive(false);
            face_retry_btn.set_visible(false);
            error_label.remove_css_class("is-error");
            error_label.add_css_class("is-busy");
            error_label.set_text(auth_msg);

            if active_session.borrow().is_none() {
                begin_session();
            }
            if let Some(handle) = active_session.borrow().as_ref() {
                handle.submit_password(std::mem::take(&mut password));
            }
            password.zeroize();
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
        let entry_ref = entry.clone();
        let error_ref = error_label.clone();
        let activity_ref = Rc::clone(&last_activity);
        let verifying_ref = Rc::clone(&verifying);
        entry.connect_changed(move |_| {
            activity_ref.set(Instant::now());
            if !verifying_ref.get() && entry_ref.has_css_class("is-error") {
                entry_ref.remove_css_class("is-error");
                error_ref.remove_css_class("is-error");
                error_ref.set_text("");
            }
        });
    }

    // 3×4 Fluent 触控数字键盘
    let keypad_grid = gtk::Grid::new();
    keypad_grid.add_css_class("auth-keypad");
    keypad_grid.set_row_spacing(AUTH_KEYPAD_SPACING);
    keypad_grid.set_column_spacing(AUTH_KEYPAD_SPACING);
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
        btn.set_focusable(false);
        btn.set_can_focus(false);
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
                text.zeroize();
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
                text.zeroize();
            });
        }
        keypad_grid.attach(&btn, col, row, 1, 1);
    }
    keypad_revealer.set_child(Some(&keypad_grid));

    // 左下角：多用户切换列表（仅 Greeter 且存在 >1 用户时显示）
    if config.users.len() > 1 {
        let user_list = gtk::Box::new(gtk::Orientation::Vertical, AUTH_USER_LIST_SPACING);
        user_list.add_css_class("auth-user-list");
        user_list.set_halign(gtk::Align::Start);
        user_list.set_valign(gtk::Align::End);

        let rows = Rc::new(RefCell::new(Vec::<gtk::Button>::new()));
        for (index, user) in config.users.iter().enumerate() {
            let row_btn = gtk::Button::new();
            row_btn.add_css_class("auth-user-row");
            row_btn.set_focusable(false);
            row_btn.set_can_focus(false);
            if index == 0 {
                row_btn.add_css_class("is-selected");
            }
            let row_box = gtk::Box::new(gtk::Orientation::Horizontal, AUTH_USER_ROW_SPACING);
            let indicator = gtk::Box::new(gtk::Orientation::Vertical, 0);
            indicator.add_css_class("auth-user-indicator");
            indicator.set_valign(gtk::Align::Center);
            let u_avatar = gtk::Label::new(Some(&avatar_initial(&user.display)));
            u_avatar.add_css_class("auth-user-avatar");
            u_avatar.set_xalign(0.5);
            u_avatar.set_yalign(0.5);
            let u_name = gtk::Label::new(Some(&user.display));
            u_name.set_halign(gtk::Align::Start);
            row_box.append(&indicator);
            row_box.append(&u_avatar);
            row_box.append(&u_name);
            row_btn.set_child(Some(&row_box));

            let uname = user.username.clone();
            let dname = user.display.clone();
            let selected = Rc::clone(&selected_username);
            let rows_ref = Rc::clone(&rows);
            let avatar_ref = avatar.clone();
            let uname_label_ref = username_label.clone();
            let activity_ref = Rc::clone(&last_activity);
            let entry_ref = entry.clone();
            let begin_ref = Rc::clone(&begin_session);
            let in_auth_ref = Rc::clone(&in_auth);
            let verifying_ref = Rc::clone(&verifying);
            row_btn.connect_clicked(move |clicked| {
                activity_ref.set(Instant::now());
                if verifying_ref.get() {
                    return;
                }
                for other in rows_ref.borrow().iter() {
                    other.remove_css_class("is-selected");
                }
                clicked.add_css_class("is-selected");
                *selected.borrow_mut() = uname.clone();
                avatar_ref.set_text(&avatar_initial(&dname));
                uname_label_ref.set_text(&dname);
                if in_auth_ref.get() {
                    begin_ref();
                }
                entry_ref.grab_focus();
            });
            rows.borrow_mut().push(row_btn.clone());
            user_list.append(&row_btn);
        }
        auth_overlay.add_overlay(&user_list);
    }

    // ── 右下角：单一电源图标按钮 + 窗口内 Acrylic 弹出菜单 ─────────────────
    let power_open = Rc::new(Cell::new(false));
    let reset_power_arms = Rc::new(RefCell::new(Vec::<Rc<dyn Fn()>>::new()));
    let power_catcher = gtk::Box::new(gtk::Orientation::Vertical, 0);
    power_catcher.set_hexpand(true);
    power_catcher.set_vexpand(true);
    power_catcher.set_visible(false);
    auth_overlay.add_overlay(&power_catcher);

    let power_menu = gtk::Box::new(gtk::Orientation::Vertical, AUTH_POWER_MENU_SPACING);
    power_menu.add_css_class("auth-power-menu");
    power_menu.set_halign(gtk::Align::End);
    power_menu.set_valign(gtk::Align::End);
    power_menu.set_visible(false);

    let power_trigger = gtk::Button::from_icon_name("system-shutdown-symbolic");
    power_trigger.add_css_class("auth-power-trigger");
    power_trigger.set_halign(gtk::Align::End);
    power_trigger.set_valign(gtk::Align::End);
    power_trigger.set_focusable(false);
    power_trigger.set_can_focus(false);
    power_trigger.set_tooltip_text(Some("电源选项"));

    let close_power_menu: Rc<dyn Fn()> = {
        let power_open = Rc::clone(&power_open);
        let power_menu = power_menu.clone();
        let power_trigger = power_trigger.clone();
        let power_catcher = power_catcher.clone();
        let reset_arms = Rc::clone(&reset_power_arms);
        Rc::new(move || {
            if !power_open.replace(false) {
                return;
            }
            power_menu.set_visible(false);
            power_catcher.set_visible(false);
            power_trigger.remove_css_class("is-open");
            for reset in reset_arms.borrow().iter() {
                reset();
            }
        })
    };

    if config.show_power_actions || config.show_logout_action {
        if config.show_power_actions {
            let sleep_btn = make_power_menu_item("weather-clear-night-symbolic", "睡眠");
            {
                let close = Rc::clone(&close_power_menu);
                let activity_ref = Rc::clone(&last_activity);
                sleep_btn.connect_clicked(move |_| {
                    activity_ref.set(Instant::now());
                    close();
                    let _ = Command::new("systemctl").arg("suspend").spawn();
                });
            }
            power_menu.append(&sleep_btn);

            let (reboot_btn, reset_reboot) = make_armed_power_menu_item(
                "system-reboot-symbolic",
                "重启",
                "确认重启？",
                Rc::clone(&last_activity),
                Rc::clone(&close_power_menu),
                || {
                    let _ = Command::new("systemctl").arg("reboot").spawn();
                },
            );
            reset_power_arms.borrow_mut().push(reset_reboot);
            power_menu.append(&reboot_btn);

            let (off_btn, reset_off) = make_armed_power_menu_item(
                "system-shutdown-symbolic",
                "关机",
                "确认关机？",
                Rc::clone(&last_activity),
                Rc::clone(&close_power_menu),
                || {
                    let _ = Command::new("systemctl").arg("poweroff").spawn();
                },
            );
            reset_power_arms.borrow_mut().push(reset_off);
            power_menu.append(&off_btn);
        }

        if config.show_logout_action {
            if config.show_power_actions {
                let sep = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                sep.add_css_class("auth-power-sep");
                power_menu.append(&sep);
            }
            let (logout_btn, reset_logout) = make_armed_power_menu_item(
                "system-log-out-symbolic",
                "注销",
                "确认注销？",
                Rc::clone(&last_activity),
                Rc::clone(&close_power_menu),
                || {
                    let _ = Command::new("niri")
                        .args(["msg", "action", "quit", "--skip-confirmation"])
                        .spawn();
                },
            );
            reset_power_arms.borrow_mut().push(reset_logout);
            power_menu.append(&logout_btn);
        }

        // 点击遮罩空白处收起电源菜单
        {
            let click = gtk::GestureClick::new();
            let close = Rc::clone(&close_power_menu);
            click.connect_released(move |_, _, _, _| close());
            power_catcher.add_controller(click);
        }

        // 点击右下角电源按钮切换菜单显隐
        {
            let power_open = Rc::clone(&power_open);
            let power_menu = power_menu.clone();
            let power_trigger_ref = power_trigger.clone();
            let power_catcher = power_catcher.clone();
            let close = Rc::clone(&close_power_menu);
            let activity_ref = Rc::clone(&last_activity);
            power_trigger.connect_clicked(move |_| {
                activity_ref.set(Instant::now());
                if power_open.get() {
                    close();
                } else {
                    power_open.set(true);
                    power_catcher.set_visible(true);
                    power_menu.set_visible(true);
                    power_trigger_ref.add_css_class("is-open");
                }
            });
        }

        auth_overlay.add_overlay(&power_menu);
        auth_overlay.add_overlay(&power_trigger);
    }

    stack.add_named(&auth_overlay, Some("auth"));
    stack.set_visible_child_name("curtain");

    overlay.add_overlay(&stack);
    window.set_child(Some(&overlay));

    // 同步时钟
    update_clocks(&curtain_clock, &curtain_date, &corner_clock);

    // ── 两段式切换逻辑 ──────────────────────────────────────────────────────
    let show_auth: Rc<dyn Fn()> = {
        let stack = stack.clone();
        let scrim = scrim.clone();
        let blur_pic = blur_pic.clone();
        let entry = entry.clone();
        let in_auth = Rc::clone(&in_auth);
        let begin_session = Rc::clone(&begin_session);
        let activity_ref = Rc::clone(&last_activity);
        Rc::new(move || {
            activity_ref.set(Instant::now());
            if in_auth.replace(true) {
                return;
            }
            blur_pic.add_css_class("is-active");
            scrim.add_css_class("auth-scrim-active");
            stack.set_visible_child_name("auth");
            begin_session();
            let entry_focus = entry.clone();
            glib::timeout_add_local_once(Duration::from_millis(80), move || {
                entry_focus.grab_focus();
            });
        })
    };

    let show_curtain: Rc<dyn Fn()> = {
        let stack = stack.clone();
        let scrim = scrim.clone();
        let blur_pic = blur_pic.clone();
        let entry = entry.clone();
        let error_label = error_label.clone();
        let keypad_revealer = keypad_revealer.clone();
        let keypad_toggle_label = keypad_toggle_label.clone();
        let close_menu = Rc::clone(&close_power_menu);
        let cancel_session = Rc::clone(&cancel_session);
        let in_auth = Rc::clone(&in_auth);
        Rc::new(move || {
            close_menu();
            cancel_session();
            if !in_auth.replace(false) {
                return;
            }
            blur_pic.remove_css_class("is-active");
            scrim.remove_css_class("auth-scrim-active");
            entry.set_text("");
            entry.remove_css_class("is-error");
            error_label.remove_css_class("is-error");
            error_label.remove_css_class("is-busy");
            error_label.set_text("");
            keypad_revealer.set_reveal_child(false);
            keypad_toggle_label.set_text("触控数字键盘");
            stack.set_visible_child_name("curtain");
        })
    };

    // 第一段：点击底部向上箭头进入认证态
    {
        let show_auth = Rc::clone(&show_auth);
        curtain_arrow.connect_clicked(move |_| show_auth());
    }

    // 第一段：轻触/单击幕布任意处进入认证态
    {
        let click = gtk::GestureClick::new();
        let show_auth = Rc::clone(&show_auth);
        click.connect_released(move |_, _, _, _| show_auth());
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

    // 键盘交互：幕布态任意非修饰键唤醒；认证态 Esc 优先收起电源菜单，再退回幕布
    {
        let key_ctrl = gtk::EventControllerKey::new();
        let show_auth = Rc::clone(&show_auth);
        let show_curtain = Rc::clone(&show_curtain);
        let close_menu = Rc::clone(&close_power_menu);
        let power_open_ref = Rc::clone(&power_open);
        let in_auth_ref = Rc::clone(&in_auth);
        let activity_ref = Rc::clone(&last_activity);
        let verifying_ref = Rc::clone(&verifying);
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if !in_auth_ref.get() {
                if !is_modifier_key(key) {
                    show_auth();
                }
                return glib::Propagation::Stop;
            }
            activity_ref.set(Instant::now());
            if key == gdk::Key::Escape {
                if power_open_ref.get() {
                    close_menu();
                    return glib::Propagation::Stop;
                }
                if !verifying_ref.get() {
                    show_curtain();
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        window.add_controller(key_ctrl);
    }

    // 每秒更新时钟 + 25 秒无操作自动退回幕布
    {
        let curtain_clock = curtain_clock.clone();
        let curtain_date = curtain_date.clone();
        let corner_clock = corner_clock.clone();
        let show_curtain = Rc::clone(&show_curtain);
        let in_auth_ref = Rc::clone(&in_auth);
        let activity_ref = Rc::clone(&last_activity);
        let verifying_ref = Rc::clone(&verifying);
        let face_scanning_ref = Rc::clone(&face_scanning);
        glib::timeout_add_seconds_local(1, move || {
            update_clocks(&curtain_clock, &curtain_date, &corner_clock);
            if in_auth_ref.get()
                && !verifying_ref.get()
                && !face_scanning_ref.get()
                && activity_ref.get().elapsed() >= AUTH_IDLE_TIMEOUT
            {
                show_curtain();
            }
            glib::ControlFlow::Continue
        });
    }

    // 窗口关闭时释放认证会话，确保红外补光灯熄灭
    {
        let cancel_on_close = Rc::clone(&cancel_session);
        window.connect_close_request(move |_| {
            cancel_on_close();
            glib::Propagation::Proceed
        });
    }

    window
}

fn make_power_menu_item(icon_name: &str, label: &str) -> gtk::Button {
    let btn = gtk::Button::new();
    btn.add_css_class("auth-power-item");
    btn.set_focusable(false);
    btn.set_can_focus(false);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, AUTH_POWER_ITEM_SPACING);
    row.set_halign(gtk::Align::Start);
    row.append(&gtk::Image::from_icon_name(icon_name));
    row.append(&gtk::Label::new(Some(label)));
    btn.set_child(Some(&row));
    btn
}

fn make_armed_power_menu_item<F>(
    icon_name: &str,
    label: &'static str,
    confirm_label: &'static str,
    activity: Rc<Cell<Instant>>,
    close_menu: Rc<dyn Fn()>,
    action: F,
) -> (gtk::Button, Rc<dyn Fn()>)
where
    F: Fn() + 'static,
{
    let btn = gtk::Button::new();
    btn.add_css_class("auth-power-item");
    btn.set_focusable(false);
    btn.set_can_focus(false);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, AUTH_POWER_ITEM_SPACING);
    row.set_halign(gtk::Align::Start);
    let icon = gtk::Image::from_icon_name(icon_name);
    let text = gtk::Label::new(Some(label));
    row.append(&icon);
    row.append(&text);
    btn.set_child(Some(&row));

    let armed = Rc::new(Cell::new(false));
    let generation = Rc::new(Cell::new(0u64));

    let reset: Rc<dyn Fn()> = {
        let armed = Rc::clone(&armed);
        let generation = Rc::clone(&generation);
        let btn = btn.clone();
        let text = text.clone();
        Rc::new(move || {
            generation.set(generation.get().wrapping_add(1));
            armed.set(false);
            btn.remove_css_class("is-armed");
            text.set_text(label);
        })
    };

    {
        let armed = Rc::clone(&armed);
        let generation = Rc::clone(&generation);
        let btn_click = btn.clone();
        let text_click = text.clone();
        btn.connect_clicked(move |_| {
            activity.set(Instant::now());
            if armed.replace(false) {
                generation.set(generation.get().wrapping_add(1));
                btn_click.remove_css_class("is-armed");
                text_click.set_text(label);
                close_menu();
                action();
                return;
            }
            armed.set(true);
            let my_gen = generation.get().wrapping_add(1);
            generation.set(my_gen);
            btn_click.add_css_class("is-armed");
            text_click.set_text(confirm_label);
            let armed_reset = Rc::clone(&armed);
            let gen_reset = Rc::clone(&generation);
            let btn_reset = btn_click.clone();
            let text_reset = text_click.clone();
            glib::timeout_add_local_once(Duration::from_secs(3), move || {
                if gen_reset.get() == my_gen {
                    armed_reset.set(false);
                    btn_reset.remove_css_class("is-armed");
                    text_reset.set_text(label);
                }
            });
        });
    }

    (btn, reset)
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

fn decode_wallpapers(path: &Path) -> Option<DecodedWallpapers> {
    let img = image::open(path).ok()?;
    let sharp = img.to_rgba8();
    let (sharp_w, sharp_h) = (sharp.width(), sharp.height());
    if sharp_w == 0 || sharp_h == 0 {
        return None;
    }
    let light_text = compute_top_band_light_text(sharp.as_raw(), sharp_w, sharp_h);

    let max_dim = sharp_w.max(sharp_h);
    let (small_w, small_h) = if max_dim > BLUR_MAX_DIM {
        let ratio = BLUR_MAX_DIM as f32 / max_dim as f32;
        (
            ((sharp_w as f32 * ratio).round() as u32).max(1),
            ((sharp_h as f32 * ratio).round() as u32).max(1),
        )
    } else {
        (sharp_w, sharp_h)
    };
    let small = image::imageops::resize(&sharp, small_w, small_h, FilterType::Triangle);
    let blurred = image::imageops::blur(&small, BLUR_SIGMA);

    Some(DecodedWallpapers {
        sharp_w: sharp_w as i32,
        sharp_h: sharp_h as i32,
        sharp_rgba: sharp.into_raw(),
        blur_w: blurred.width() as i32,
        blur_h: blurred.height() as i32,
        blur_rgba: blurred.into_raw(),
        light_text,
    })
}

fn make_rgba_texture(width: i32, height: i32, rgba: Vec<u8>) -> gdk::Texture {
    let stride = (width * 4) as usize;
    let bytes = glib::Bytes::from_owned(rgba);
    gdk::MemoryTexture::new(width, height, gdk::MemoryFormat::R8g8b8a8, &bytes, stride).upcast()
}

fn shake_entry(entry: &gtk::PasswordEntry) {
    let entry = entry.clone();
    let step = Rc::new(Cell::new(0u8));
    glib::timeout_add_local(Duration::from_millis(50), move || {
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
    corner_clock: &gtk::Label,
) {
    let now = Local::now();
    let weekday = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"]
        [now.weekday().num_days_from_monday() as usize];
    let time_str = now.format("%H:%M").to_string();
    let date_str = format!("{}月{}日 {weekday}", now.month(), now.day());
    curtain_clock.set_text(&time_str);
    curtain_date.set_text(&date_str);
    corner_clock.set_text(&format!("{time_str} · {}月{}日", now.month(), now.day()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_accent_constant_is_fluent_blue() {
        assert_eq!(DEFAULT_FLUENT_ACCENT, "#0078D4");
    }

    #[test]
    fn normalizes_theme_and_form_factor_classes() {
        assert_eq!(normalize_theme_class("theme-light", "theme-dark"), "theme-light");
        assert_eq!(normalize_theme_class("dark", "theme-light"), "theme-dark");
        assert_eq!(normalize_theme_class("invalid", "theme-light"), "theme-light");
        assert_eq!(normalize_form_class("tablet"), "mode-tablet");
        assert_eq!(normalize_form_class("desktop"), "mode-desktop");
        assert_eq!(normalize_form_class("unknown"), "mode-desktop");
    }

    #[test]
    fn avatar_initial_uppercases_first_char_and_falls_back() {
        assert_eq!(avatar_initial("tomdan"), "T");
        assert_eq!(avatar_initial("访客"), "访");
        assert_eq!(avatar_initial(""), "P");
    }
}

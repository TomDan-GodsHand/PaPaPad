//! PaPaPad 自研 Polkit 认证代理的 GTK4 界面（`papapad --polkit-agent`）。
//!
//! 与主 Shell 一样遵守 GTK4 / tokio 线程隔离：
//! - tokio 线程（`backend::polkit`）只通过 `UiEvent` / `UiAction` 通道与这里交互；
//! - 本文件所有控件操作都在 GLib 主线程（事件循环使用 `glib::spawn_future_local`）；
//! - 密码只经 `UiAction::Submit` 单向通道传给后端，不写日志、不放进 `Debug` 输出。
//!
//! 窗口结构（layer-shell 可用时）：
//! - `papapad-polkit-backdrop`：全屏 Smoke 遮罩，`Layer::Top`，位于 wvkbd 的 Overlay 之下；
//! - `papapad-polkit-dialog`：只包住 400px 卡片的紧凑窗口，`Layer::Overlay`，
//!   桌面居中 / 平板靠上锚定，显示时独占键盘，隐藏时 `KeyboardMode::None`。
//! 没有 layer-shell 时退化为一个普通居中窗口，功能不变。
//!
//! 主题与双态来自主 Shell 发布的 `surface-state.json`；强调色通过
//! `build_accent_css()` 生成的独立 provider 热替换，不重建窗口与控件。

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use async_channel::Receiver;
use gtk4 as gtk;
use gtk4::gio;
use gtk4::gio::prelude::*;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc::UnboundedSender;
use tracing::{info, warn};
use zeroize::Zeroize;

use crate::backend::polkit::{AuthIdentity, AuthView, PolkitFaceState, UiAction, UiEvent};
use crate::core::config::{Config, config_path, style_path};
use crate::core::runtime_state::{self, SurfaceState};
use crate::core::state::FormFactor;
use crate::core::theme::build_accent_css;
use crate::ui::metrics::{
    POLKIT_ACCOUNT_SPACING, POLKIT_ACTIONS_SPACING, POLKIT_DETAILS_MAX_HEIGHT,
    POLKIT_DETAILS_MAX_WIDTH_CHARS, POLKIT_DETAILS_SPACING, POLKIT_FALLBACK_WINDOW_HEIGHT,
    POLKIT_FALLBACK_WINDOW_WIDTH, POLKIT_HEADER_SPACING, POLKIT_HINT_MAX_WIDTH_CHARS,
    POLKIT_INLINE_SPACING, POLKIT_MESSAGE_MAX_WIDTH_CHARS, POLKIT_SUBTITLE_MAX_WIDTH_CHARS,
    POLKIT_TABLET_TOP_MARGIN, POLKIT_TITLE_MAX_WIDTH_CHARS, POLKIT_USERNAME_MAX_WIDTH_CHARS,
};

/// 独立的 GtkApplication ID（`NON_UNIQUE`），绝不复用主 Shell 的 `io.github.tomdan.papapad`。
const APP_ID: &str = "io.github.tomdan.papapad.polkit";

/// 与主 Shell 的 `ThemeManager` 相同的优先级：主 CSS 略高于应用级，accent 用用户级覆盖。
const STYLE_PRIORITY: u32 = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1;
const ACCENT_PRIORITY: u32 = gtk::STYLE_PROVIDER_PRIORITY_USER;

const EYEBROW_TEXT: &str = "PaPaPad 系统验证";
const TITLE_FALLBACK: &str = "此操作需要验证您的身份";
const SUBTITLE_TEXT: &str = "输入账户密码以确认此项系统操作";
const PASSWORD_LABEL: &str = "密码";
const HINT_TEXT: &str = "密码仅用于本次系统授权，不会被保存。";
const ADMIN_ROLE: &str = "管理员";
const LOCAL_ROLE: &str = "本机账户";
const ADMIN_DESC: &str = "管理员账户";
const LOCAL_DESC: &str = "本机账户";
const UNKNOWN_ACCOUNT: &str = "未知账户";
const VERIFY_LABEL: &str = "验证";
const VERIFY_CONFIRM_LABEL: &str = "确认授权";
const VERIFY_BUSY_LABEL: &str = "正在验证…";
const VERIFY_SUCCESS_LABEL: &str = "验证成功";
const CANCEL_LABEL: &str = "取消";
const CLOSE_LABEL: &str = "关闭";
const DETAILS_SHOW_LABEL: &str = "查看详情  ▾";
const DETAILS_HIDE_LABEL: &str = "收起详情  ▴";
const FATAL_FALLBACK: &str = "系统认证服务不可用";
const PLACEHOLDER_TEXT: &str = "输入密码";
const VISIBLE_PLACEHOLDER_TEXT: &str = "请输入";

/// 成功态短暂停留后再收起（设计稿要求 250–400ms）。
const SUCCESS_HOLD: Duration = Duration::from_millis(380);
/// Show / Prompt 之后等窗口映射完成再抢焦点；期间若换了请求则取消。
const FOCUS_DELAY: Duration = Duration::from_millis(60);
/// 连续快速修改 accent / CSS 时合并通知，避免无意义的重排与重复加载。
const RUNTIME_DEBOUNCE: Duration = Duration::from_millis(80);
const STYLE_DEBOUNCE: Duration = Duration::from_millis(80);

/// 认证卡片的状态机（与后端 §5.3 的状态一致，但只关心界面可交互性）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Prompting,
    Busy,
    Success,
    Fatal,
}

/// `papapad --polkit-agent` 的独立进程入口。
pub fn run() {
    // 后端 → UI / UI → 后端。密码只走 UiAction::Submit，因此 UiAction 故意不实现 Debug。
    let (event_tx, event_rx) = async_channel::bounded::<UiEvent>(32);
    let (action_tx, action_rx) = tokio::sync::mpsc::unbounded_channel::<UiAction>();
    let backend_handle = crate::backend::polkit::spawn(event_tx, action_rx);
    let shutdown_actions = action_tx.clone();
    info!("PaPaPad Polkit 认证代理启动");

    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::NON_UNIQUE);
    {
        let actions = action_tx.clone();
        app.connect_shutdown(move |_| {
            let _ = actions.send(UiAction::Shutdown);
        });
    }
    app.connect_activate(move |app| {
        // GtkApplication 可能多次 activate；界面只建一次，窗口由请求驱动显示/隐藏。
        if !app.windows().is_empty() {
            return;
        }
        present_ui(app, event_rx.clone(), action_tx.clone());
    });
    // 清洗掉参数，避免 `--polkit-agent` 被 GtkApplication 当作未知选项。
    let _exit_code = app.run_with_args(&["papapad-polkit-agent"]);

    // 任意退出路径都通知后端注销代理（后端内部有 1.5s 超时保护）。
    let _ = shutdown_actions.send(UiAction::Shutdown);
    drop(app);
    drop(shutdown_actions);
    if let Some(handle) = backend_handle {
        let _ = handle.join();
    }
}

fn present_ui(
    app: &gtk::Application,
    events: Receiver<UiEvent>,
    actions: UnboundedSender<UiAction>,
) {
    let config = load_config();
    let initial_state =
        runtime_state::read().unwrap_or_else(|| SurfaceState::fallback_from_config(&config));
    let style_file = style_path();

    let Some(display) = gtk::gdk::Display::default() else {
        warn!("未取得默认显示，Polkit 认证代理无法创建窗口");
        return;
    };

    // ── 样式：主 CSS 与 accent 分开，热重载时保留上一版成功 provider ──────────
    let base_provider = gtk::CssProvider::new();
    if let Err(error) = load_css_provider(&base_provider, &style_file) {
        warn!(%error, "Polkit 验证框初始样式加载失败，等待热重载");
    }
    gtk::style_context_add_provider_for_display(&display, &base_provider, STYLE_PRIORITY);

    let accent_provider = match load_accent_provider(&initial_state.accent) {
        Ok(provider) => {
            gtk::style_context_add_provider_for_display(&display, &provider, ACCENT_PRIORITY);
            Some(provider)
        }
        Err(error) => {
            warn!(%error, "Polkit 验证框强调色样式加载失败，使用默认强调色");
            None
        }
    };

    let layer_shell = gtk4_layer_shell::is_supported();
    if layer_shell {
        info!("Polkit 认证代理使用 layer-shell：backdrop(Top) + dialog(Overlay)");
    } else {
        warn!("当前显示服务器不支持 layer-shell，Polkit 验证框退化为单个普通窗口");
    }

    // ── 监听：运行时镜像（父目录）+ 样式文件（父目录，覆盖原子替换） ──────────
    // 容量给足：notify 一次原子写会冒出多个事件，配合主线程的防抖/排空避免末端状态被丢弃。
    let (runtime_tx, runtime_rx) = async_channel::bounded::<()>(256);
    let runtime_watcher = match runtime_state::watch(runtime_tx) {
        Ok(watcher) => Some(watcher),
        Err(error) => {
            warn!(%error, "无法监听 surface-state.json，主题与双态保持启动时的值");
            None
        }
    };
    let watch_runtime = runtime_watcher.is_some();

    let (style_tx, style_rx) = async_channel::bounded::<()>(64);
    let style_watcher = if config.theme.css_hot_reload {
        match watch_style_dir(&style_file, style_tx) {
            Ok(watcher) => Some(watcher),
            Err(error) => {
                warn!(%error, "无法监听 style/main.css 变化");
                None
            }
        }
    } else {
        info!("CSS 热重载已在配置中关闭");
        None
    };
    let watch_style = style_watcher.is_some();

    // ── 两个 Layer Shell 窗口 / 退化单窗口 ────────────────────────────────────
    let dialog_window = gtk::ApplicationWindow::new(app);
    dialog_window.set_title(Some(EYEBROW_TEXT));
    dialog_window.set_decorated(false);
    dialog_window.set_resizable(false);
    dialog_window.add_css_class("papapad-surface");
    dialog_window.add_css_class("papapad-polkit-window");
    dialog_window.add_css_class("polkit-dialog-window");
    dialog_window.set_accessible_role(gtk::AccessibleRole::Dialog);
    dialog_window.update_property(&[
        gtk::accessible::Property::Label(EYEBROW_TEXT),
        gtk::accessible::Property::Modal(true),
    ]);
    if layer_shell {
        dialog_window.init_layer_shell();
        dialog_window.set_namespace(Some("papapad-polkit-dialog"));
        dialog_window.set_layer(Layer::Overlay);
        dialog_window.set_keyboard_mode(KeyboardMode::None);
        // 不占用、也不避让其它 surface 的 exclusive zone；仅覆盖整屏/居中所需。
        dialog_window.set_exclusive_zone(-1);
    } else {
        dialog_window.set_default_size(POLKIT_FALLBACK_WINDOW_WIDTH, POLKIT_FALLBACK_WINDOW_HEIGHT);
    }
    dialog_window.set_visible(false);

    let mut backdrop_window: Option<gtk::ApplicationWindow> = None;
    let mut backdrop_root: Option<gtk::Box> = None;
    if layer_shell {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad 系统验证遮罩"));
        window.set_decorated(false);
        // 全屏四边锚定的 layer-shell 窗口必须保持默认 resizable=true，否则 GTK4 会
        // 忽略合成器下发的全屏 configure 尺寸，导致 Smoke 遮罩停留在左上角默认小框。
        window.add_css_class("papapad-surface");
        window.add_css_class("papapad-polkit-window");
        window.add_css_class("polkit-backdrop-window");
        // 纯遮罩：不让辅助技术把它当成一个普通窗口来播报。
        window.set_accessible_role(gtk::AccessibleRole::Presentation);
        window.init_layer_shell();
        window.set_namespace(Some("papapad-polkit-backdrop"));
        window.set_layer(Layer::Top);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("polkit-backdrop-root");
        root.set_hexpand(true);
        root.set_vexpand(true);
        let smoke = gtk::Box::new(gtk::Orientation::Vertical, 0);
        smoke.add_css_class("polkit-backdrop");
        smoke.set_hexpand(true);
        smoke.set_vexpand(true);
        install_backdrop_click_blocker(&smoke);
        root.append(&smoke);
        window.set_child(Some(&root));
        window.set_visible(false);
        backdrop_window = Some(window);
        backdrop_root = Some(root);
    }

    let card = build_card(&display);
    let dialog_root = gtk::Overlay::new();
    dialog_root.add_css_class("polkit-dialog-root");
    dialog_root.set_hexpand(true);
    dialog_root.set_vexpand(true);
    if layer_shell {
        // 紧凑对话框：根节点下只有卡片；透明 pad 给 Acrylic 阴影留出绘制区域，
        // 避免阴影被 layer-shell surface 边缘裁掉（surface 仍只比卡片大一圈）。
        let pad = gtk::Box::new(gtk::Orientation::Vertical, 0);
        pad.add_css_class("polkit-dialog-pad");
        pad.set_halign(gtk::Align::Center);
        pad.set_valign(gtk::Align::Center);
        pad.append(&card.card);
        dialog_root.set_child(Some(&pad));
    } else {
        // 退化路径：一个普通窗口内叠放 Smoke 遮罩 + 居中卡片。
        let fallback = gtk::Box::new(gtk::Orientation::Vertical, 0);
        fallback.add_css_class("polkit-backdrop");
        fallback.set_hexpand(true);
        fallback.set_vexpand(true);
        fallback.set_size_request(POLKIT_FALLBACK_WINDOW_WIDTH, POLKIT_FALLBACK_WINDOW_HEIGHT);
        install_backdrop_click_blocker(&fallback);
        dialog_root.set_child(Some(&fallback));
        dialog_root.add_overlay(&card.card);
    }
    dialog_window.set_child(Some(&dialog_root));

    // Polkit 密码框（GtkPasswordEntry）不触发 fcitx5 的输入上下文焦点桥，因此平板模式下
    // 由 UI 显式请主 Shell 的 VkbdBridge 显示/收回 wvkbd。控制 socket 写入放在专用线程，
    // 绝不在 GTK 主线程做阻塞 I/O。
    let (auth_vkbd_tx, auth_vkbd_rx) = std::sync::mpsc::channel::<bool>();
    let _ = std::thread::Builder::new()
        .name("polkit-vkbd-ipc".into())
        .spawn(move || {
            use std::io::Write as _;
            use std::os::unix::net::UnixStream;
            while let Ok(show) = auth_vkbd_rx.recv() {
                let command: &[u8] = if show {
                    b"vkbd-auth-show\n"
                } else {
                    b"vkbd-auth-hide\n"
                };
                if let Ok(mut stream) = UnixStream::connect(crate::backend::control::socket_path()) {
                    let _ = stream.write_all(command);
                    let _ = stream.flush();
                }
            }
        });

    let ui = Rc::new(PolkitUi {
        display,
        layer_shell,
        dialog_window,
        dialog_root,
        backdrop_window,
        backdrop_root,
        icon: card.icon,
        title_label: card.title_label,
        avatar_label: card.avatar_label,
        identity_stack: card.identity_stack,
        username_label: card.username_label,
        identity_dropdown: card.identity_dropdown,
        account_desc_label: card.account_desc_label,
        role_pill: card.role_pill,
        face_banner: card.face_banner,
        face_icon: card.face_icon,
        face_label: card.face_label,
        face_retry_btn: card.face_retry_btn,
        prompt_label: card.prompt_label,
        entry_stack: card.entry_stack,
        password_entry: card.password_entry,
        text_entry: card.text_entry,
        message_row: card.message_row,
        message_icon: card.message_icon,
        message_label: card.message_label,
        queued_label: card.queued_label,
        details_toggle: card.details_toggle,
        details_revealer: card.details_revealer,
        details_box: card.details_box,
        cancel_button: card.cancel_button,
        verify_button: card.verify_button,
        actions: actions.clone(),
        auth_vkbd: auth_vkbd_tx,
        auth_vkbd_requested: Cell::new(false),
        identities: RefCell::new(Vec::new()),
        updating_identities: Cell::new(false),
        current_id: Cell::new(None),
        phase: Cell::new(Phase::Idle),
        secret: Cell::new(true),
        face_confirm_mode: Cell::new(false),
        submitted: Cell::new(false),
        generation: Cell::new(0),
        details_expanded: Cell::new(false),
        applied_state: RefCell::new(initial_state.clone()),
        style_file,
        base_provider: RefCell::new(base_provider),
        accent_provider: RefCell::new(accent_provider),
        _runtime_watcher: runtime_watcher,
        _style_watcher: style_watcher,
    });

    ui.connect_signals();
    ui.apply_surface_chrome(&initial_state);
    ui.finish_request();
    info!(
        form = initial_state.form_factor,
        theme = %initial_state.theme_class,
        "Polkit 验证框界面已就绪（无请求时不映射任何窗口）"
    );

    // 后端事件循环：所有亮相同步处理，密码不经这里以外的任何地方。
    // 后端因 SIGTERM / SIGINT 优雅退出后会关闭 events 通道，此处联动收起窗口并退出 GTK 主循环。
    let ui_events = Rc::clone(&ui);
    let app_for_exit = app.clone();
    let _event_loop = glib::spawn_future_local(async move {
        while let Ok(event) = events.recv().await {
            ui_events.handle_event(event);
        }
        info!("Polkit 事件通道关闭，界面退出");
        ui_events.finish_request();
        app_for_exit.quit();
    });

    // 运行时镜像变化（accent / 主题 / 双态 / 材质）：读取父目录通知，防抖后重读。
    if watch_runtime {
        let weak = Rc::downgrade(&ui);
        let _runtime_loop = glib::spawn_future_local(async move {
            while runtime_rx.recv().await.is_ok() {
                glib::timeout_future(RUNTIME_DEBOUNCE).await;
                while runtime_rx.try_recv().is_ok() {}
                let Some(ui) = weak.upgrade() else {
                    break;
                };
                ui.reload_surface_state();
            }
        });
    }

    // 主 CSS 变化：只替换 base provider，解析失败保留上一版。
    if watch_style {
        let weak = Rc::downgrade(&ui);
        let _style_loop = glib::spawn_future_local(async move {
            while style_rx.recv().await.is_ok() {
                glib::timeout_future(STYLE_DEBOUNCE).await;
                while style_rx.try_recv().is_ok() {}
                let Some(ui) = weak.upgrade() else {
                    break;
                };
                ui.reload_base_css();
            }
        });
    }
}

struct CardWidgets {
    card: gtk::Box,
    icon: gtk::Image,
    title_label: gtk::Label,
    avatar_label: gtk::Label,
    identity_stack: gtk::Stack,
    username_label: gtk::Label,
    identity_dropdown: gtk::DropDown,
    account_desc_label: gtk::Label,
    role_pill: gtk::Label,
    face_banner: gtk::Box,
    face_icon: gtk::Image,
    face_label: gtk::Label,
    face_retry_btn: gtk::Button,
    prompt_label: gtk::Label,
    entry_stack: gtk::Stack,
    password_entry: gtk::PasswordEntry,
    text_entry: gtk::Entry,
    message_row: gtk::Box,
    message_icon: gtk::Image,
    message_label: gtk::Label,
    queued_label: gtk::Label,
    details_toggle: gtk::Button,
    details_revealer: gtk::Revealer,
    details_box: gtk::Box,
    cancel_button: gtk::Button,
    verify_button: gtk::Button,
}

impl PolkitUi {
    // ── 事件入口 ─────────────────────────────────────────────────────────────

    fn handle_event(self: &Rc<Self>, event: UiEvent) {
        match event {
            UiEvent::Show { id, view } => self.handle_show(id, view),
            UiEvent::QueueUpdated { id, queued } => {
                if self.current_id.get() == Some(id) {
                    self.update_queued_label(queued);
                }
            }
            UiEvent::FaceState { id, state } => self.handle_face_state(id, state),
            UiEvent::Prompt { id, label, secret } => self.handle_prompt(id, &label, secret),
            UiEvent::Busy { id } => {
                if self.current_id.get() == Some(id)
                    && matches!(self.phase.get(), Phase::Prompting | Phase::Busy)
                {
                    self.enter_busy();
                }
            }
            UiEvent::Message { id, text, critical } => {
                if self.current_id.get() == Some(id) && self.phase.get() != Phase::Success {
                    // 输入校验失败时后端只回 Message（不发送 Busy），要允许用户再次提交。
                    self.submitted.set(false);
                    self.set_message(&text, critical);
                }
            }
            UiEvent::Fatal { id, text } => {
                if self.current_id.get() == Some(id) && self.phase.get() != Phase::Success {
                    let shown = if text.trim().is_empty() {
                        FATAL_FALLBACK
                    } else {
                        text.trim()
                    };
                    self.set_message(shown, true);
                    self.enter_fatal();
                    warn!(id, "Polkit 认证请求进入致命错误状态");
                }
            }
            UiEvent::Success { id } => {
                if self.current_id.get() == Some(id) && self.phase.get() != Phase::Success {
                    self.handle_success(id);
                }
            }
            UiEvent::Close { id } => {
                if self.current_id.get() == Some(id) {
                    self.handle_close(id);
                }
            }
        }
    }

    fn handle_show(self: &Rc<Self>, id: u64, view: AuthView) {
        // 取消可能尚未触发的成功收起定时器，避免旧请求把新窗口隐藏掉。
        self.bump_generation();
        self.current_id.set(Some(id));
        self.phase.set(Phase::Prompting);
        self.submitted.set(false);
        self.secret.set(true);
        self.face_confirm_mode.set(false);
        self.set_face_banner_hidden();
        self.prompt_label.set_visible(true);
        self.entry_stack.set_visible(true);
        self.entry_stack.set_visible_child_name("password");
        self.set_entry_placeholder(true);
        self.clear_inputs();
        self.set_message_hidden();
        self.collapse_details();
        self.apply_view(&view);
        self.enter_prompting();
        self.show_windows();
        self.focus_active_entry(id);
        self.sync_auth_keyboard();
        info!(id, queued = view.queued, "显示 Polkit 认证请求");
    }

    fn handle_face_state(self: &Rc<Self>, id: u64, state: PolkitFaceState) {
        if self.current_id.get() != Some(id) || self.phase.get() == Phase::Success {
            return;
        }
        self.face_banner.remove_css_class("is-scanning");
        self.face_banner.remove_css_class("is-confirm");
        self.face_banner.remove_css_class("is-fallback");
        match state {
            PolkitFaceState::Scanning(text) => {
                self.face_confirm_mode.set(false);
                self.prompt_label.set_visible(true);
                self.entry_stack.set_visible(true);
                self.face_banner.add_css_class("is-scanning");
                self.face_icon.set_icon_name(Some("avatar-default-symbolic"));
                self.face_label
                    .set_text(&format!("{text}（也可直接输入密码）"));
                self.face_retry_btn.set_visible(false);
                self.face_banner.set_visible(true);
                if self.phase.get() == Phase::Prompting {
                    self.verify_button.set_label(VERIFY_LABEL);
                }
            }
            PolkitFaceState::ConfirmReady => {
                self.face_confirm_mode.set(true);
                self.phase.set(Phase::Prompting);
                self.submitted.set(false);
                self.clear_inputs();
                self.set_message_hidden();
                self.prompt_label.set_visible(false);
                self.entry_stack.set_visible(false);
                self.face_banner.add_css_class("is-confirm");
                self.face_icon.set_icon_name(Some("emblem-ok-symbolic"));
                self.face_label
                    .set_text("红外人脸已验证 · 点击「确认授权」或按回车放行");
                self.face_retry_btn.set_visible(false);
                self.face_banner.set_visible(true);
                self.verify_button.set_sensitive(true);
                self.verify_button.set_label(VERIFY_CONFIRM_LABEL);
                self.verify_button.remove_css_class("is-success");
                let btn = self.verify_button.clone();
                glib::idle_add_local_once(move || {
                    btn.grab_focus();
                });
                self.sync_auth_keyboard();
            }
            PolkitFaceState::Fallback(text) => {
                self.face_confirm_mode.set(false);
                self.prompt_label.set_visible(true);
                self.entry_stack.set_visible(true);
                self.face_banner.add_css_class("is-fallback");
                self.face_icon.set_icon_name(Some("avatar-default-symbolic"));
                self.face_label.set_text(&text);
                self.face_retry_btn.set_visible(true);
                self.face_banner.set_visible(true);
                if self.phase.get() == Phase::Prompting {
                    self.verify_button.set_label(VERIFY_LABEL);
                }
            }
        }
    }

    fn set_face_banner_hidden(&self) {
        self.face_banner.set_visible(false);
        self.face_banner.remove_css_class("is-scanning");
        self.face_banner.remove_css_class("is-confirm");
        self.face_banner.remove_css_class("is-fallback");
        self.face_retry_btn.set_visible(false);
        self.face_label.set_text("");
    }

    fn handle_prompt(self: &Rc<Self>, id: u64, label: &str, secret: bool) {
        if self.current_id.get() != Some(id) {
            return;
        }
        // Busy 之后的 Prompt 是重试/下一步，必须重新允许输入；Fatal/Success 忽略。
        if !matches!(self.phase.get(), Phase::Prompting | Phase::Busy) {
            return;
        }
        self.face_confirm_mode.set(false);
        self.prompt_label.set_visible(true);
        self.entry_stack.set_visible(true);
        self.secret.set(secret);
        self.entry_stack
            .set_visible_child_name(if secret { "password" } else { "text" });
        self.set_entry_placeholder(secret);
        let label = normalize_prompt_label(label);
        self.prompt_label.set_text(&label);
        self.set_entry_accessible_labels(&label);
        self.clear_inputs();
        self.enter_prompting();
        // 上一次的错误在重试时保留，直到新请求或下一次提交才清除。
        self.focus_active_entry(id);
        self.sync_auth_keyboard();
    }

    fn handle_success(self: &Rc<Self>, id: u64) {
        self.enter_success();
        let generation = self.bump_generation();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(SUCCESS_HOLD, move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if ui.generation.get() == generation
                && ui.current_id.get() == Some(id)
                && ui.phase.get() == Phase::Success
            {
                info!(id, "Polkit 验证成功，收起验证框");
                ui.finish_request();
            }
        });
    }

    fn handle_close(&self, id: u64) {
        if self.phase.get() == Phase::Success {
            // 认证已成功，保留成功态短暂展示，由 handle_success 的定时器收起。
            return;
        }
        info!(id, "后端关闭 Polkit 验证请求");
        self.finish_request();
    }

    fn submit_current(&self) {
        if self.phase.get() != Phase::Prompting || self.submitted.get() {
            return;
        }
        let Some(id) = self.current_id.get() else {
            return;
        };
        let text = if self.face_confirm_mode.get() {
            "yes".to_string()
        } else if self.secret.get() {
            self.password_entry.text().to_string()
        } else {
            self.text_entry.text().to_string()
        };
        self.face_confirm_mode.set(false);
        // 发送前立即清空控件，密码不在输入框里多停留一刻。
        self.clear_inputs();
        self.set_message_hidden();
        // 真正的 Busy 态由 `UiEvent::Busy` 驱动；这里只防止 Busy 到达前的重复提交。
        self.submitted.set(true);
        if let Err(error) = self.actions.send(UiAction::Submit { id, text }) {
            self.submitted.set(false);
            // 后端已退出：把还留在动作里的密码清零，再降级显示不可恢复错误。
            if let UiAction::Submit {
                text: mut password, ..
            } = error.0
            {
                password.zeroize();
            }
            warn!(id, "Polkit 提交动作发送失败，后端通道已关闭");
            self.set_message(FATAL_FALLBACK, true);
            self.enter_fatal();
        }
    }

    fn cancel_current(&self) {
        let Some(id) = self.current_id.get() else {
            return;
        };
        if self.phase.get() == Phase::Success {
            self.finish_request();
            return;
        }
        if self.actions.send(UiAction::Cancel { id }).is_err() {
            warn!(id, "Polkit 取消动作发送失败，后端通道已关闭");
        }
        info!(id, "用户取消 Polkit 验证请求");
        self.finish_request();
    }

    fn toggle_details(&self) {
        let expanded = !self.details_expanded.get();
        self.details_expanded.set(expanded);
        self.details_revealer.set_reveal_child(expanded);
        self.details_toggle.set_label(if expanded {
            DETAILS_HIDE_LABEL
        } else {
            DETAILS_SHOW_LABEL
        });
        self.details_toggle
            .update_property(&[gtk::accessible::Property::Description(if expanded {
                "收起操作详情"
            } else {
                "展开操作详情"
            })]);
        self.details_toggle
            .update_state(&[gtk::accessible::State::Expanded(Some(expanded))]);
    }

    fn collapse_details(&self) {
        self.details_expanded.set(false);
        self.details_revealer.set_reveal_child(false);
        self.details_toggle.set_label(DETAILS_SHOW_LABEL);
        self.details_toggle
            .update_property(&[gtk::accessible::Property::Description("展开操作详情")]);
        self.details_toggle
            .update_state(&[gtk::accessible::State::Expanded(Some(false))]);
    }

    // ── 状态机 UI ────────────────────────────────────────────────────────────

    fn enter_prompting(&self) {
        self.phase.set(Phase::Prompting);
        self.submitted.set(false);
        self.set_input_sensitive(true);
        self.identity_dropdown.set_sensitive(true);
        self.verify_button.set_sensitive(true);
        self.verify_button.set_label(VERIFY_LABEL);
        self.verify_button.remove_css_class("is-success");
        self.verify_button
            .update_property(&[gtk::accessible::Property::Description("提交输入并验证身份")]);
        self.cancel_button.set_sensitive(true);
        self.cancel_button.set_label(CANCEL_LABEL);
        self.cancel_button
            .update_property(&[gtk::accessible::Property::Description("取消本次系统验证")]);
    }

    fn enter_busy(&self) {
        self.phase.set(Phase::Busy);
        self.submitted.set(false);
        self.set_input_sensitive(false);
        self.identity_dropdown.set_sensitive(false);
        self.verify_button.set_sensitive(false);
        self.verify_button.set_label(VERIFY_BUSY_LABEL);
        self.face_retry_btn.set_visible(false);
        self.verify_button
            .update_property(&[gtk::accessible::Property::Description("正在验证，请稍候")]);
        // 取消保持可用：设计 §5.3 允许在 Verifying 期间取消。
        self.cancel_button.set_sensitive(true);
        self.cancel_button
            .update_property(&[gtk::accessible::Property::Description("取消正在进行的验证")]);
    }

    fn enter_fatal(&self) {
        self.phase.set(Phase::Fatal);
        self.submitted.set(false);
        self.face_confirm_mode.set(false);
        self.set_face_banner_hidden();
        self.prompt_label.set_visible(true);
        self.entry_stack.set_visible(true);
        self.clear_inputs();
        self.set_input_sensitive(false);
        self.identity_dropdown.set_sensitive(false);
        self.verify_button.set_sensitive(false);
        self.verify_button.set_label(VERIFY_LABEL);
        self.verify_button
            .update_property(&[gtk::accessible::Property::Description("认证服务不可用")]);
        self.cancel_button.set_sensitive(true);
        self.cancel_button.set_label(CLOSE_LABEL);
        self.cancel_button
            .update_property(&[gtk::accessible::Property::Description(
                "关闭验证窗口并结束本次请求",
            )]);
        let button = self.cancel_button.clone();
        glib::idle_add_local_once(move || {
            button.grab_focus();
        });
        self.sync_auth_keyboard();
    }

    fn enter_success(&self) {
        self.phase.set(Phase::Success);
        self.submitted.set(false);
        self.face_confirm_mode.set(false);
        self.set_face_banner_hidden();
        self.clear_inputs();
        self.set_message_hidden();
        self.set_input_sensitive(false);
        self.identity_dropdown.set_sensitive(false);
        self.verify_button.set_sensitive(false);
        self.cancel_button.set_sensitive(false);
        self.verify_button.set_label(VERIFY_SUCCESS_LABEL);
        self.verify_button.add_css_class("is-success");
        self.verify_button
            .update_property(&[gtk::accessible::Property::Description("验证成功")]);
        self.cancel_button
            .update_property(&[gtk::accessible::Property::Description("即将关闭")]);
        self.sync_auth_keyboard();
    }

    fn finish_request(&self) {
        self.bump_generation();
        self.current_id.set(None);
        self.phase.set(Phase::Idle);
        self.submitted.set(false);
        self.face_confirm_mode.set(false);
        self.set_face_banner_hidden();
        self.prompt_label.set_visible(true);
        self.entry_stack.set_visible(true);
        self.clear_inputs();
        self.set_message_hidden();
        self.queued_label.set_text("");
        self.queued_label.set_visible(false);
        self.collapse_details();
        self.set_input_sensitive(false);
        self.identity_dropdown.set_sensitive(false);
        self.identities.borrow_mut().clear();
        self.verify_button.set_sensitive(false);
        self.verify_button.set_label(VERIFY_LABEL);
        self.verify_button.remove_css_class("is-success");
        self.cancel_button.set_sensitive(false);
        self.cancel_button.set_label(CANCEL_LABEL);
        self.hide_windows();
        self.sync_auth_keyboard();
    }

    // ── 视图填充 ────────────────────────────────────────────────────────────

    fn apply_view(&self, view: &AuthView) {
        let icon_name = resolve_icon_name(&self.display, &view.icon_name);
        self.icon.set_icon_name(Some(&icon_name));

        let title = view.message.trim();
        self.title_label.set_text(if title.is_empty() {
            TITLE_FALLBACK
        } else {
            title
        });

        *self.identities.borrow_mut() = view.identities.clone();
        if view.identities.len() > 1 {
            let names: Vec<&str> = view
                .identities
                .iter()
                .map(|identity| identity.username.as_str())
                .collect();
            let model = gtk::StringList::new(&names);
            self.updating_identities.set(true);
            self.identity_dropdown.set_model(Some(&model));
            let selected = view.selected_identity.min(view.identities.len() - 1);
            self.identity_dropdown.set_selected(selected as u32);
            self.identity_stack.set_visible_child_name("multi");
            self.updating_identities.set(false);
        } else {
            let display_name = view
                .active_identity()
                .map(|identity| identity.username.trim())
                .filter(|name| !name.is_empty())
                .unwrap_or(UNKNOWN_ACCOUNT);
            self.username_label.set_text(display_name);
            self.username_label.set_tooltip_text(Some(display_name));
            self.identity_stack.set_visible_child_name("single");
        }
        if let Some(active) = view.active_identity() {
            self.apply_identity_chrome(active);
        } else {
            self.avatar_label.set_text("P");
            self.account_desc_label.set_text(LOCAL_DESC);
            self.role_pill.set_text(LOCAL_ROLE);
        }

        self.prompt_label.set_text(PASSWORD_LABEL);
        self.set_entry_accessible_labels(PASSWORD_LABEL);
        self.populate_details(view);
        self.update_queued_label(view.queued);
    }

    fn apply_identity_chrome(&self, identity: &AuthIdentity) {
        let username = identity.username.trim();
        let initial = if username.is_empty() {
            "P".to_string()
        } else {
            avatar_initial(username)
        };
        self.avatar_label.set_text(&initial);
        if identity.is_admin {
            self.account_desc_label.set_text(ADMIN_DESC);
            self.role_pill.set_text(ADMIN_ROLE);
        } else {
            self.account_desc_label.set_text(LOCAL_DESC);
            self.role_pill.set_text(LOCAL_ROLE);
        }
    }

    fn update_queued_label(&self, queued: usize) {
        if queued > 0 {
            self.queued_label
                .set_text(&format!("还有 {queued} 个验证请求"));
            self.queued_label.set_visible(true);
        } else {
            self.queued_label.set_text("");
            self.queued_label.set_visible(false);
        }
    }

    fn populate_details(&self, view: &AuthView) {
        while let Some(child) = self.details_box.first_child() {
            self.details_box.remove(&child);
        }
        let mut has_details = false;
        let action_id = view.action_id.trim();
        if !action_id.is_empty() {
            self.append_detail_row("操作标识", action_id);
            has_details = true;
        }
        for (key, value) in &view.details {
            let key = key.trim();
            let value = value.trim();
            if key.is_empty() && value.is_empty() {
                continue;
            }
            self.append_detail_row(if key.is_empty() { "详情" } else { key }, value);
            has_details = true;
        }
        self.details_toggle.set_visible(has_details);
        if !has_details {
            self.details_revealer.set_reveal_child(false);
            self.details_expanded.set(false);
            self.details_toggle.set_label(DETAILS_SHOW_LABEL);
        }
    }

    fn append_detail_row(&self, key: &str, value: &str) {
        let key_label = gtk::Label::new(Some(key));
        key_label.add_css_class("polkit-details-key");
        key_label.set_use_markup(false);
        key_label.set_xalign(0.0);
        key_label.set_wrap(true);
        key_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        key_label.set_max_width_chars(POLKIT_DETAILS_MAX_WIDTH_CHARS);
        key_label.set_hexpand(true);

        let value_label = gtk::Label::new(Some(value));
        value_label.add_css_class("polkit-details-value");
        value_label.set_use_markup(false);
        value_label.set_xalign(0.0);
        value_label.set_wrap(true);
        value_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        value_label.set_max_width_chars(POLKIT_DETAILS_MAX_WIDTH_CHARS);
        value_label.set_hexpand(true);

        self.details_box.append(&key_label);
        self.details_box.append(&value_label);
    }

    fn set_message(&self, text: &str, critical: bool) {
        let text = text.trim();
        if text.is_empty() {
            // 空文本不覆盖上一条错误：错误要保留到新请求或下一次提交。
            return;
        }
        self.message_label.set_text(text);
        if critical {
            self.message_row.add_css_class("is-critical");
            self.message_icon
                .set_icon_name(Some("dialog-error-symbolic"));
            self.password_entry.add_css_class("is-error");
            self.text_entry.add_css_class("is-error");
        } else {
            self.message_row.remove_css_class("is-critical");
            self.message_icon
                .set_icon_name(Some("dialog-information-symbolic"));
            self.password_entry.remove_css_class("is-error");
            self.text_entry.remove_css_class("is-error");
        }
        self.message_row.set_visible(true);
    }

    fn set_message_hidden(&self) {
        self.message_row.set_visible(false);
        self.message_row.remove_css_class("is-critical");
        self.message_label.set_text("");
        self.password_entry.remove_css_class("is-error");
        self.text_entry.remove_css_class("is-error");
    }

    fn set_entry_accessible_labels(&self, label: &str) {
        self.password_entry
            .update_property(&[gtk::accessible::Property::Label(label)]);
        self.text_entry
            .update_property(&[gtk::accessible::Property::Label(label)]);
    }

    fn set_entry_placeholder(&self, secret: bool) {
        let placeholder = if secret {
            PLACEHOLDER_TEXT
        } else {
            VISIBLE_PLACEHOLDER_TEXT
        };
        self.password_entry.set_placeholder_text(Some(placeholder));
        self.text_entry.set_placeholder_text(Some(placeholder));
    }

    // ── 输入、焦点与窗口显示 ────────────────────────────────────────────────

    fn active_entry(&self) -> gtk::Widget {
        if self.secret.get() {
            self.password_entry.clone().upcast()
        } else {
            self.text_entry.clone().upcast()
        }
    }

    fn clear_inputs(&self) {
        self.password_entry.set_text("");
        self.text_entry.set_text("");
    }

    fn set_input_sensitive(&self, sensitive: bool) {
        self.password_entry.set_sensitive(sensitive);
        self.text_entry.set_sensitive(sensitive);
    }

    fn focus_active_entry(self: &Rc<Self>, id: u64) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(FOCUS_DELAY, move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if ui.current_id.get() == Some(id) && ui.phase.get() == Phase::Prompting {
                ui.active_entry().grab_focus();
            }
        });
    }

    fn show_windows(&self) {
        // layer-shell 属性需要在 map 之前生效；桌面无锚点居中，平板顶部锚定。
        self.apply_dialog_placement(self.applied_state.borrow().form_factor());
        // 先映射 Smoke 遮罩，再显示验证卡片。
        if let Some(backdrop) = &self.backdrop_window {
            backdrop.present();
        }
        if self.layer_shell {
            self.dialog_window
                .set_keyboard_mode(KeyboardMode::Exclusive);
        }
        self.dialog_window.present();
    }

    fn hide_windows(&self) {
        if self.layer_shell {
            self.dialog_window.set_keyboard_mode(KeyboardMode::None);
        }
        self.dialog_window.set_visible(false);
        if let Some(backdrop) = &self.backdrop_window {
            backdrop.set_visible(false);
        }
    }

    // ── 主题、双态与热更新 ──────────────────────────────────────────────────

    fn apply_surface_chrome(&self, state: &SurfaceState) {
        let theme = if state.theme_class == "theme-dark" {
            "theme-dark"
        } else {
            "theme-light"
        };
        let form = state.form_factor();
        let form_class = form.css_class();
        let material = if state.material_class == "material-glass" {
            "material-glass"
        } else {
            "material-mica"
        };
        let mut targets: Vec<gtk::Widget> = vec![
            self.dialog_window.clone().upcast(),
            self.dialog_root.clone().upcast(),
        ];
        if let Some(window) = &self.backdrop_window {
            targets.push(window.clone().upcast());
        }
        if let Some(root) = &self.backdrop_root {
            targets.push(root.clone().upcast());
        }
        for target in targets {
            replace_css_class(&target, &["theme-light", "theme-dark"], theme);
            replace_css_class(&target, &["mode-desktop", "mode-tablet"], form_class);
            replace_css_class(&target, &["material-glass", "material-mica"], material);
        }
        self.apply_dialog_placement(form);
        self.sync_auth_keyboard();
    }

    /// 平板模式下由认证弹窗显式请求/收回 wvkbd。
    /// 只在输入阶段（Prompting/Busy）且请求仍活跃时显示；Fatal/Success/Idle 隐藏。
    /// 通过 `auth_vkbd_requested` 去重，避免桌面或空闲时反复连接控制 socket。
    fn sync_auth_keyboard(&self) {
        let want = self.applied_state.borrow().form_factor() == FormFactor::Tablet
            && self.current_id.get().is_some()
            && matches!(self.phase.get(), Phase::Prompting | Phase::Busy);
        if self.auth_vkbd_requested.get() == want {
            return;
        }
        self.auth_vkbd_requested.set(want);
        let _ = self.auth_vkbd.send(want);
    }

    /// 用户手动收起软键盘后再次点击输入框时，绕过去重直接请求重唤 wvkbd。
    fn force_show_auth_keyboard(&self) {
        if self.applied_state.borrow().form_factor() == FormFactor::Tablet
            && self.current_id.get().is_some()
            && self.phase.get() == Phase::Prompting
        {
            self.auth_vkbd_requested.set(true);
            let _ = self.auth_vkbd.send(true);
        }
    }

    fn apply_dialog_placement(&self, form: FormFactor) {
        if !self.layer_shell {
            return;
        }
        let tablet = form == FormFactor::Tablet;
        // 桌面：不锚定任何边 → 合成器在输出上水平/垂直居中。
        // 平板：只锚定上边 → 居中靠上，窗口高度只到卡片底部，避开底部 wvkbd。
        self.dialog_window.set_anchor(Edge::Top, tablet);
        self.dialog_window.set_anchor(Edge::Bottom, false);
        self.dialog_window.set_anchor(Edge::Left, false);
        self.dialog_window.set_anchor(Edge::Right, false);
        let top = if tablet { POLKIT_TABLET_TOP_MARGIN } else { 0 };
        self.dialog_window.set_margin(Edge::Top, top);
        self.dialog_window.set_margin(Edge::Bottom, 0);
        self.dialog_window.set_margin(Edge::Left, 0);
        self.dialog_window.set_margin(Edge::Right, 0);
    }

    fn reload_surface_state(self: &Rc<Self>) {
        let Some(state) = runtime_state::read() else {
            return;
        };
        let previous = self.applied_state.borrow().clone();
        if previous == state {
            return;
        }
        if previous.accent != state.accent {
            self.swap_accent_provider(&state.accent);
        }
        if previous.theme_class != state.theme_class
            || previous.form_factor != state.form_factor
            || previous.material_class != state.material_class
        {
            // 先更新镜像，apply_surface_chrome 里的 sync_auth_keyboard 才能使用新形态。
            *self.applied_state.borrow_mut() = state.clone();
            self.apply_surface_chrome(&state);
            // 主题/双态切换不应清空输入或抢走已有焦点；只有焦点因重排丢失时才补回输入框。
            if self.current_id.get().is_some()
                && self.phase.get() == Phase::Prompting
                && gtk::prelude::GtkWindowExt::focus(&self.dialog_window).is_none()
            {
                if let Some(id) = self.current_id.get() {
                    self.focus_active_entry(id);
                }
            }
            info!(
                form = state.form_factor,
                theme = %state.theme_class,
                "Polkit 验证框主题/双态已热更新"
            );
        }
        *self.applied_state.borrow_mut() = state;
    }

    fn swap_accent_provider(&self, accent: &str) {
        let candidate = match load_accent_provider(accent) {
            Ok(provider) => provider,
            Err(error) => {
                // 解析失败保留上一版 provider，当前认证流程不中断。
                warn!(%error, "新的强调色样式解析失败，保留上一版");
                return;
            }
        };
        // 先安装新 provider（同优先级、后安装者生效），再移除旧的，避免掉回默认色。
        gtk::style_context_add_provider_for_display(&self.display, &candidate, ACCENT_PRIORITY);
        let old = self.accent_provider.replace(Some(candidate));
        if let Some(old) = old {
            gtk::style_context_remove_provider_for_display(&self.display, &old);
        }
        info!("Polkit 验证框强调色已热更新（未重建窗口/控件）");
    }

    fn reload_base_css(&self) {
        let candidate = gtk::CssProvider::new();
        if let Err(error) = load_css_provider(&candidate, &self.style_file) {
            warn!(%error, "style/main.css 解析失败，保留上一版 Polkit 样式");
            return;
        }
        gtk::style_context_add_provider_for_display(&self.display, &candidate, STYLE_PRIORITY);
        let old = self.base_provider.replace(candidate);
        gtk::style_context_remove_provider_for_display(&self.display, &old);
        info!("Polkit 验证框样式热重载完成");
    }

    fn bump_generation(&self) -> u64 {
        let next = self.generation.get().wrapping_add(1);
        self.generation.set(next);
        next
    }

    // ── 信号连接 ────────────────────────────────────────────────────────────

    fn connect_signals(self: &Rc<Self>) {
        {
            let weak = Rc::downgrade(self);
            self.identity_dropdown
                .connect_selected_notify(move |dropdown| {
                    let Some(ui) = weak.upgrade() else {
                        return;
                    };
                    if ui.updating_identities.get() || ui.phase.get() != Phase::Prompting {
                        return;
                    }
                    let Some(id) = ui.current_id.get() else {
                        return;
                    };
                    let index = dropdown.selected() as usize;
                    let selected = ui.identities.borrow().get(index).cloned();
                    let Some(identity) = selected else {
                        return;
                    };
                    ui.apply_identity_chrome(&identity);
                    ui.clear_inputs();
                    ui.set_message_hidden();
                    if ui
                        .actions
                        .send(UiAction::SelectIdentity { id, index })
                        .is_err()
                    {
                        warn!(id, "Polkit 身份切换动作发送失败，后端通道已关闭");
                    }
                    ui.focus_active_entry(id);
                });
        }
        for entry in [
            self.password_entry.clone().upcast::<gtk::Widget>(),
            self.text_entry.clone().upcast::<gtk::Widget>(),
        ] {
            let click = gtk::GestureClick::new();
            click.set_propagation_phase(gtk::PropagationPhase::Capture);
            let weak = Rc::downgrade(self);
            click.connect_pressed(move |_, _, _, _| {
                if let Some(ui) = weak.upgrade() {
                    ui.force_show_auth_keyboard();
                }
            });
            entry.add_controller(click);
        }
        {
            let weak = Rc::downgrade(self);
            self.verify_button.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.submit_current();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.face_retry_btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    if let Some(id) = ui.current_id.get() {
                        ui.submitted.set(false);
                        ui.face_confirm_mode.set(false);
                        ui.set_message_hidden();
                        if ui.actions.send(UiAction::RetryFace { id }).is_err() {
                            warn!(id, "Polkit 重新刷脸动作发送失败，后端通道已关闭");
                        }
                    }
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.cancel_button.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.cancel_current();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.details_toggle.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.toggle_details();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.password_entry.connect_activate(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.submit_current();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.text_entry.connect_activate(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.submit_current();
                }
            });
        }

        // Esc 在任何子控件之前捕获；成功后短暂态不响应 Esc。
        let key_controller = gtk::EventControllerKey::new();
        key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let weak = Rc::downgrade(self);
            key_controller.connect_key_pressed(move |_, key, _, _| {
                if key == gtk::gdk::Key::Escape {
                    if let Some(ui) = weak.upgrade() {
                        if ui.current_id.get().is_some() && ui.phase.get() != Phase::Success {
                            ui.cancel_current();
                        }
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        self.dialog_window.add_controller(key_controller);

        // 窗口关闭请求等同取消；返回 Stop 以免 GTK 直接销毁窗口，下一次 Show 仍可复用。
        {
            let weak = Rc::downgrade(self);
            self.dialog_window.connect_close_request(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.cancel_current();
                }
                glib::Propagation::Stop
            });
        }
        if let Some(backdrop) = self.backdrop_window.clone() {
            let weak = Rc::downgrade(self);
            backdrop.connect_close_request(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.cancel_current();
                }
                glib::Propagation::Stop
            });
        }

        // 窗口（重新）映射后补一次焦点：layer-shell 的 map 可能比 Show/Prompt 里的
        // 延时抓焦点更晚；仅在当前没有焦点控件时补，避免主题/双态重排抢走用户焦点。
        {
            let weak = Rc::downgrade(self);
            self.dialog_window.connect_map(move |_| {
                let weak = weak.clone();
                glib::idle_add_local_once(move || {
                    let Some(ui) = weak.upgrade() else {
                        return;
                    };
                    if ui.current_id.get().is_some()
                        && ui.phase.get() == Phase::Prompting
                        && gtk::prelude::GtkWindowExt::focus(&ui.dialog_window).is_none()
                    {
                        ui.active_entry().grab_focus();
                    }
                });
            });
        }
    }
}

struct PolkitUi {
    display: gtk::gdk::Display,
    layer_shell: bool,
    dialog_window: gtk::ApplicationWindow,
    dialog_root: gtk::Overlay,
    backdrop_window: Option<gtk::ApplicationWindow>,
    backdrop_root: Option<gtk::Box>,

    icon: gtk::Image,
    title_label: gtk::Label,
    avatar_label: gtk::Label,
    identity_stack: gtk::Stack,
    username_label: gtk::Label,
    identity_dropdown: gtk::DropDown,
    account_desc_label: gtk::Label,
    role_pill: gtk::Label,
    face_banner: gtk::Box,
    face_icon: gtk::Image,
    face_label: gtk::Label,
    face_retry_btn: gtk::Button,
    prompt_label: gtk::Label,
    entry_stack: gtk::Stack,
    password_entry: gtk::PasswordEntry,
    text_entry: gtk::Entry,
    message_row: gtk::Box,
    message_icon: gtk::Image,
    message_label: gtk::Label,
    queued_label: gtk::Label,
    details_toggle: gtk::Button,
    details_revealer: gtk::Revealer,
    details_box: gtk::Box,
    cancel_button: gtk::Button,
    verify_button: gtk::Button,

    actions: UnboundedSender<UiAction>,
    auth_vkbd: std::sync::mpsc::Sender<bool>,
    auth_vkbd_requested: Cell<bool>,
    identities: RefCell<Vec<AuthIdentity>>,
    updating_identities: Cell<bool>,
    current_id: Cell<Option<u64>>,
    phase: Cell<Phase>,
    secret: Cell<bool>,
    face_confirm_mode: Cell<bool>,
    /// 已发出 Submit、但尚未收到 Busy / Prompt / Message 的本地防抖，
    /// 避免用户在 Busy 事件到达前重复提交（尤其是换行等输入校验失败的路径）。
    submitted: Cell<bool>,
    generation: Cell<u64>,
    details_expanded: Cell<bool>,
    applied_state: RefCell<SurfaceState>,
    style_file: PathBuf,
    base_provider: RefCell<gtk::CssProvider>,
    accent_provider: RefCell<Option<gtk::CssProvider>>,
    // 仅用于保活：watcher 被 drop 时监听会停止。
    _runtime_watcher: Option<RecommendedWatcher>,
    _style_watcher: Option<RecommendedWatcher>,
}

// ── 控件构建 ─────────────────────────────────────────────────────────────────

fn build_card(display: &gtk::gdk::Display) -> CardWidgets {
    let fallback_icon = available_icon(
        display,
        &[
            "dialog-password-symbolic",
            "channel-secure-symbolic",
            "dialog-information-symbolic",
        ],
    );
    let info_icon = available_icon(
        display,
        &["dialog-information-symbolic", "dialog-warning-symbolic"],
    );
    let hint_icon_name = available_icon(
        display,
        &[
            "changes-prevent-symbolic",
            "system-lock-screen-symbolic",
            "dialog-password-symbolic",
        ],
    );

    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("polkit-card");
    card.set_halign(gtk::Align::Center);
    card.set_valign(gtk::Align::Center);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("polkit-card-body");
    body.set_hexpand(true);
    card.append(&body);

    // 头部：48px 徽章 + “PaPaPad 系统验证” / 标题 / 副标题
    let head = gtk::Box::new(gtk::Orientation::Horizontal, POLKIT_HEADER_SPACING);
    head.add_css_class("polkit-head");
    head.set_hexpand(true);

    let badge = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    badge.add_css_class("polkit-badge");
    badge.set_halign(gtk::Align::Start);
    badge.set_valign(gtk::Align::Start);
    let icon = gtk::Image::from_icon_name(&fallback_icon);
    icon.set_hexpand(true);
    icon.set_vexpand(true);
    icon.set_halign(gtk::Align::Center);
    icon.set_valign(gtk::Align::Center);
    badge.append(&icon);
    head.append(&badge);

    let head_text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    head_text.add_css_class("polkit-head-text");
    head_text.set_hexpand(true);
    head_text.set_valign(gtk::Align::Start);

    let eyebrow = text_label(EYEBROW_TEXT, "polkit-eyebrow");
    let title_label = text_label(TITLE_FALLBACK, "polkit-title");
    title_label.set_wrap(true);
    title_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    title_label.set_max_width_chars(POLKIT_TITLE_MAX_WIDTH_CHARS);
    title_label.set_hexpand(true);
    let subtitle = text_label(SUBTITLE_TEXT, "polkit-subtitle");
    subtitle.set_wrap(true);
    subtitle.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    subtitle.set_max_width_chars(POLKIT_SUBTITLE_MAX_WIDTH_CHARS);
    subtitle.set_hexpand(true);

    head_text.append(&eyebrow);
    head_text.append(&title_label);
    head_text.append(&subtitle);
    head.append(&head_text);
    body.append(&head);

    // 账户行：头像首字母 + 用户名 + 说明 + 角色胶囊
    let account_row = gtk::Box::new(gtk::Orientation::Horizontal, POLKIT_ACCOUNT_SPACING);
    account_row.add_css_class("polkit-account-row");
    account_row.set_hexpand(true);

    let avatar_label = text_label("", "polkit-avatar");
    avatar_label.set_xalign(0.5);
    avatar_label.set_yalign(0.5);
    avatar_label.set_halign(gtk::Align::Center);
    avatar_label.set_valign(gtk::Align::Center);

    let account_text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    account_text.add_css_class("polkit-account-text");
    account_text.set_hexpand(true);
    account_text.set_valign(gtk::Align::Center);

    let identity_stack = gtk::Stack::new();
    identity_stack.set_hhomogeneous(false);
    identity_stack.set_vhomogeneous(false);
    identity_stack.set_hexpand(true);

    let username_label = text_label("", "polkit-account-name");
    username_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    username_label.set_max_width_chars(POLKIT_USERNAME_MAX_WIDTH_CHARS);
    username_label.set_hexpand(true);

    let identity_dropdown = gtk::DropDown::new(None::<gtk::gio::ListModel>, None::<gtk::Expression>);
    identity_dropdown.add_css_class("polkit-account-dropdown");
    identity_dropdown.set_hexpand(true);
    identity_dropdown.set_halign(gtk::Align::Fill);
    identity_dropdown.update_property(&[gtk::accessible::Property::Label("选择认证账户")]);

    identity_stack.add_named(&username_label, Some("single"));
    identity_stack.add_named(&identity_dropdown, Some("multi"));
    identity_stack.set_visible_child_name("single");

    let account_desc_label = text_label("", "polkit-account-desc");
    account_desc_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    account_desc_label.set_max_width_chars(POLKIT_USERNAME_MAX_WIDTH_CHARS);

    account_text.append(&identity_stack);
    account_text.append(&account_desc_label);

    let role_pill = text_label("", "polkit-pill");
    role_pill.set_halign(gtk::Align::End);
    role_pill.set_valign(gtk::Align::Center);

    account_row.append(&avatar_label);
    account_row.append(&account_text);
    account_row.append(&role_pill);
    body.append(&account_row);

    // 红外人脸识别状态条（扫描中 / 等待点击确认 / 回落密码重试）
    let face_banner = gtk::Box::new(gtk::Orientation::Horizontal, POLKIT_INLINE_SPACING);
    face_banner.add_css_class("polkit-face-banner");
    face_banner.set_visible(false);
    face_banner.set_hexpand(true);
    let face_icon = gtk::Image::from_icon_name("avatar-default-symbolic");
    face_icon.set_valign(gtk::Align::Center);
    let face_label = text_label("", "polkit-face-label");
    face_label.set_wrap(true);
    face_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    face_label.set_hexpand(true);
    face_label.set_valign(gtk::Align::Center);
    let face_retry_btn = gtk::Button::with_label("重新刷脸");
    face_retry_btn.add_css_class("w11-btn-std");
    face_retry_btn.add_css_class("polkit-face-retry");
    face_retry_btn.set_valign(gtk::Align::Center);
    face_retry_btn.set_visible(false);
    face_banner.append(&face_icon);
    face_banner.append(&face_label);
    face_banner.append(&face_retry_btn);
    body.append(&face_banner);

    // 密码标签 + 输入（密码 / 可见两页）
    let prompt_label = text_label(PASSWORD_LABEL, "polkit-field-label");
    prompt_label.set_wrap(true);
    prompt_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    prompt_label.set_max_width_chars(POLKIT_MESSAGE_MAX_WIDTH_CHARS);
    prompt_label.set_hexpand(true);
    body.append(&prompt_label);

    let entry_stack = gtk::Stack::new();
    entry_stack.set_hhomogeneous(false);
    entry_stack.set_vhomogeneous(false);
    entry_stack.set_hexpand(true);

    let password_entry = gtk::PasswordEntry::new();
    password_entry.add_css_class("polkit-entry");
    password_entry.set_placeholder_text(Some(PLACEHOLDER_TEXT));
    password_entry.set_show_peek_icon(true);
    password_entry.set_hexpand(true);

    let text_entry = gtk::Entry::new();
    text_entry.add_css_class("polkit-entry");
    text_entry.add_css_class("polkit-entry-text");
    text_entry.set_placeholder_text(Some(PLACEHOLDER_TEXT));
    text_entry.set_hexpand(true);

    entry_stack.add_named(&password_entry, Some("password"));
    entry_stack.add_named(&text_entry, Some("text"));
    entry_stack.set_visible_child_name("password");
    body.append(&entry_stack);

    password_entry.update_property(&[gtk::accessible::Property::Label(PASSWORD_LABEL)]);
    text_entry.update_property(&[gtk::accessible::Property::Label(PASSWORD_LABEL)]);
    password_entry.update_relation(&[gtk::accessible::Relation::LabelledBy(&[
        prompt_label.upcast_ref()
    ])]);
    text_entry.update_relation(&[gtk::accessible::Relation::LabelledBy(&[
        prompt_label.upcast_ref()
    ])]);

    // 错误 / 信息区 + 队列剩余数
    let message_row = gtk::Box::new(gtk::Orientation::Horizontal, POLKIT_INLINE_SPACING);
    message_row.add_css_class("polkit-message");
    message_row.set_visible(false);
    message_row.set_hexpand(true);
    let message_icon = gtk::Image::from_icon_name(&info_icon);
    message_icon.add_css_class("polkit-message-icon");
    message_icon.set_valign(gtk::Align::Start);
    let message_label = text_label("", "polkit-message-label");
    message_label.set_wrap(true);
    message_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    message_label.set_max_width_chars(POLKIT_MESSAGE_MAX_WIDTH_CHARS);
    message_label.set_hexpand(true);
    message_row.append(&message_icon);
    message_row.append(&message_label);

    let queued_label = text_label("", "polkit-queued");
    queued_label.set_visible(false);
    queued_label.set_wrap(true);
    queued_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    queued_label.set_max_width_chars(POLKIT_MESSAGE_MAX_WIDTH_CHARS);

    let status = gtk::Box::new(gtk::Orientation::Vertical, 0);
    status.add_css_class("polkit-status");
    status.set_hexpand(true);
    status.append(&message_row);
    status.append(&queued_label);
    body.append(&status);

    // 安全提示
    let hint = gtk::Box::new(gtk::Orientation::Horizontal, POLKIT_INLINE_SPACING);
    hint.add_css_class("polkit-hint");
    hint.set_hexpand(true);
    let hint_image = gtk::Image::from_icon_name(&hint_icon_name);
    hint_image.add_css_class("polkit-hint-icon");
    hint_image.set_valign(gtk::Align::Start);
    let hint_label = text_label(HINT_TEXT, "polkit-hint-text");
    hint_label.set_wrap(true);
    hint_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    hint_label.set_max_width_chars(POLKIT_HINT_MAX_WIDTH_CHARS);
    hint_label.set_hexpand(true);
    hint.append(&hint_image);
    hint.append(&hint_label);
    body.append(&hint);

    // 可展开详情
    let details_toggle = gtk::Button::with_label(DETAILS_SHOW_LABEL);
    details_toggle.add_css_class("polkit-details-toggle");
    details_toggle.set_halign(gtk::Align::Start);
    details_toggle.set_visible(false);
    details_toggle.update_property(&[gtk::accessible::Property::Description("展开操作详情")]);

    let details_revealer = gtk::Revealer::new();
    details_revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
    details_revealer.set_transition_duration(140);
    details_revealer.set_reveal_child(false);

    let details_scroll = gtk::ScrolledWindow::new();
    details_scroll.add_css_class("polkit-details-scroll");
    details_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    details_scroll.set_propagate_natural_height(true);
    details_scroll.set_max_content_height(POLKIT_DETAILS_MAX_HEIGHT);
    details_scroll.set_hexpand(true);

    let details_box = gtk::Box::new(gtk::Orientation::Vertical, POLKIT_DETAILS_SPACING);
    details_box.add_css_class("polkit-details");
    details_box.set_hexpand(true);
    details_scroll.set_child(Some(&details_box));
    details_revealer.set_child(Some(&details_scroll));
    body.append(&details_toggle);
    body.append(&details_revealer);

    // 操作区
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, POLKIT_ACTIONS_SPACING);
    actions.add_css_class("polkit-actions");
    actions.set_homogeneous(true);
    actions.set_hexpand(true);

    let cancel_button = gtk::Button::with_label(CANCEL_LABEL);
    cancel_button.add_css_class("polkit-button");
    cancel_button.add_css_class("polkit-cancel");
    cancel_button.set_hexpand(true);
    cancel_button.update_property(&[gtk::accessible::Property::Description("取消本次系统验证")]);

    let verify_button = gtk::Button::with_label(VERIFY_LABEL);
    verify_button.add_css_class("polkit-button");
    verify_button.add_css_class("polkit-primary");
    verify_button.set_hexpand(true);
    verify_button.update_property(&[gtk::accessible::Property::Description("提交输入并验证身份")]);

    actions.append(&cancel_button);
    actions.append(&verify_button);
    body.append(&actions);

    CardWidgets {
        card,
        icon,
        title_label,
        avatar_label,
        identity_stack,
        username_label,
        identity_dropdown,
        account_desc_label,
        role_pill,
        face_banner,
        face_icon,
        face_label,
        face_retry_btn,
        prompt_label,
        entry_stack,
        password_entry,
        text_entry,
        message_row,
        message_icon,
        message_label,
        queued_label,
        details_toggle,
        details_revealer,
        details_box,
        cancel_button,
        verify_button,
    }
}

// ── 小工具 ───────────────────────────────────────────────────────────────────

fn text_label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class(class);
    label.set_use_markup(false);
    label.set_xalign(0.0);
    label
}

fn install_backdrop_click_blocker(widget: &impl IsA<gtk::Widget>) {
    // 遮罩只负责拦截点击，绝不因点击遮罩而取消请求。
    let click = gtk::GestureClick::new();
    click.connect_pressed(|_, _, _, _| {});
    widget.add_controller(click);
}

fn avatar_initial(username: &str) -> String {
    let mut chars = username.trim().chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect(),
        None => "P".to_string(),
    }
}

/// 将标准英文 PAM 密码提示（`Password:` 等）本地化为“密码”，自定义提示（如 OTP/PIN）原样保留。
fn normalize_prompt_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return PASSWORD_LABEL.to_string();
    }
    let stripped = trimmed
        .trim_end_matches([':', '：'])
        .trim();
    if stripped.eq_ignore_ascii_case("password") {
        PASSWORD_LABEL.to_string()
    } else {
        trimmed.to_string()
    }
}

fn available_icon(display: &gtk::gdk::Display, candidates: &[&str]) -> String {
    let theme = gtk::IconTheme::for_display(display);
    for candidate in candidates {
        if theme.has_icon(candidate) {
            return (*candidate).to_string();
        }
    }
    if let Some(first) = candidates.first() {
        first.to_string()
    } else {
        "dialog-password-symbolic".to_string()
    }
}

fn resolve_icon_name(display: &gtk::gdk::Display, requested: &str) -> String {
    let theme = gtk::IconTheme::for_display(display);
    let requested = requested.trim();
    if !requested.is_empty() && theme.has_icon(requested) {
        return requested.to_string();
    }
    available_icon(
        display,
        &[
            "dialog-password-symbolic",
            "channel-secure-symbolic",
            "dialog-information-symbolic",
        ],
    )
}

fn replace_css_class(widget: &gtk::Widget, candidates: &[&str], value: &str) {
    for candidate in candidates {
        widget.remove_css_class(candidate);
    }
    widget.add_css_class(value);
}

fn load_config() -> Config {
    let path = config_path();
    if !path.is_file() {
        info!(path = %path.display(), "未找到配置文件，Polkit 代理使用默认配置");
        return Config::default();
    }
    match Config::load_from(&path) {
        Ok(config) => config,
        Err(error) => {
            warn!(%error, "读取配置失败，Polkit 代理使用默认配置");
            Config::default()
        }
    }
}

/// 加载 CSS 到 provider；解析错误通过 `parsing-error` 信号同步收集。
fn load_css_provider(provider: &gtk::CssProvider, path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err(format!("样式文件不存在：{}", path.display()));
    }
    let last_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let error_slot = Rc::clone(&last_error);
    provider.connect_parsing_error(move |_provider, _section, error| {
        let message = error.to_string();
        warn!(%message, "style/main.css 解析错误");
        *error_slot.borrow_mut() = Some(message);
    });
    provider.load_from_path(path);
    match last_error.borrow_mut().take() {
        Some(message) => Err(message),
        None => Ok(()),
    }
}

/// 由 `theme.accent` 生成并加载 accent provider；无效色值由 `build_accent_css` 内部回退。
fn load_accent_provider(accent: &str) -> Result<gtk::CssProvider, String> {
    let provider = gtk::CssProvider::new();
    let css = build_accent_css(accent);
    let last_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let error_slot = Rc::clone(&last_error);
    provider.connect_parsing_error(move |_provider, _section, error| {
        let message = error.to_string();
        warn!(%message, "accent CSS 解析错误");
        *error_slot.borrow_mut() = Some(message);
    });
    provider.load_from_string(&css);
    match last_error.borrow_mut().take() {
        Some(message) => Err(message),
        None => Ok(provider),
    }
}

/// 监听样式文件所在目录（原子替换会更换文件句柄，监听文件本身不可靠）。
fn watch_style_dir(
    path: &Path,
    events: async_channel::Sender<()>,
) -> Result<RecommendedWatcher, String> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let mut watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
        let Ok(event) = result else {
            return;
        };
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        // 目录里任何非访问类变化都触发一次防抖重载；不按文件名过滤，
        // 以便覆盖“写临时文件再 rename 到 main.css”的原子替换场景。
        let _ = events.try_send(());
    })
    .map_err(|error| format!("创建样式监听器失败：{error}"))?;
    watcher
        .watch(&directory, RecursiveMode::NonRecursive)
        .map_err(|error| format!("监听 {} 失败：{error}", directory.display()))?;
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_prompt_label_maps_standard_password_and_preserves_custom() {
        assert_eq!(normalize_prompt_label(""), PASSWORD_LABEL);
        assert_eq!(normalize_prompt_label("   "), PASSWORD_LABEL);
        assert_eq!(normalize_prompt_label("Password:"), PASSWORD_LABEL);
        assert_eq!(normalize_prompt_label("password："), PASSWORD_LABEL);
        assert_eq!(normalize_prompt_label("  PASSWORD : "), PASSWORD_LABEL);
        assert_eq!(normalize_prompt_label("OTP code:"), "OTP code:");
        assert_eq!(normalize_prompt_label("请输入 PIN："), "请输入 PIN：");
    }
}

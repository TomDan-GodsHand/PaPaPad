//! VkbdBridge：原生 Fluent 2 平板软键盘后端（uinput 按键注入 + fcitx5 双向命令）。
//!
//! - 不再启动 `wvkbd-mobintl`，也不再抢占 Wayland `input-method-v2`；
//! - 所有按键通过 `/dev/uinput` 创建的 `"PaPaPad Virtual Keyboard"` 注入，
//!   完整经过 `libinput → niri → fcitx5` 原生管线，天然支持中文拼音与所有密码框；
//! - 显隐状态通过 `AppEvent::VkbdVisibilityChanged` 通知 GTK 主线程绘制；
//! - Desktop 形态绝不因 `focused` 自动弹出，但允许控制中心手动临时开关。

use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::time::Duration;

use async_channel::Sender;
use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, EventType, InputEvent, KeyCode};
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

use crate::core::config::Config;
use crate::core::state::FormFactor;
use crate::protocol::AppEvent;

const UNFOCUS_DEBOUNCE: Duration = Duration::from_millis(180);
const MANUAL_HIDE_GRACE: Duration = Duration::from_millis(1500);
const KEY_HOLD_MS: u64 = 4;

pub enum VkbdCommand {
    Toggle,
    HideByUser,
    SetAuthVisible(bool),
    SendKey { code: u16, shift: bool, ctrl: bool },
    ToggleIm,
    SelectCandidate(usize),
    PageCandidates { next: bool },
}

pub fn spawn(
    events: Sender<AppEvent>,
    mut form_rx: watch::Receiver<FormFactor>,
    mut focus_rx: watch::Receiver<bool>,
    mut commands: mpsc::Receiver<VkbdCommand>,
    mut config_rx: watch::Receiver<Config>,
) {
    tokio::spawn(async move {
        cleanup_stale_wvkbd();

        let initial_cfg = config_rx.borrow().clone();
        let mut auto_popup = initial_cfg.vkbd.auto_popup_in_tablet;
        let mut form = *form_rx.borrow();
        let mut focused = *focus_rx.borrow();
        let mut shown = false;
        let mut degraded = false;
        let mut override_visible: Option<bool> = None;
        let mut manual_hide_until: Option<tokio::time::Instant> = None;
        let mut pending_unfocus: Option<tokio::time::Instant> = None;
        let mut auth_visible = false;

        let mut uinput = match create_uinput_keyboard() {
            Ok(dev) => {
                info!("已创建 uinput 虚拟键盘：PaPaPad Virtual Keyboard");
                Some(dev)
            }
            Err(error) => {
                warn!(%error, "创建 uinput 虚拟键盘失败，软键盘将降级");
                degraded = true;
                let _ = events.try_send(AppEvent::SubsystemDegraded {
                    module: "vkbd",
                    reason: error,
                });
                None
            }
        };

        info!(?form, focused, auto_popup, "VkbdBridge（原生 uinput）已启动");

        loop {
            let want_visible = match form {
                FormFactor::Tablet => {
                    if auth_visible && auto_popup {
                        true
                    } else {
                        override_visible.unwrap_or(auto_popup && focused)
                    }
                }
                // 桌面模式绝不自动弹出；仅响应控制中心手动开关。
                FormFactor::Desktop => override_visible == Some(true),
            };

            if want_visible != shown {
                shown = want_visible;
                info!(visible = shown, ?form, "原生软键盘显隐切换");
                let _ = events.try_send(AppEvent::VkbdVisibilityChanged { visible: shown });
                if shown {
                    send_fcitx_cmd("query");
                }
            }

            let deadline_fut = async move {
                match pending_unfocus {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending::<()>().await,
                }
            };

            tokio::select! {
                _ = deadline_fut => {
                    if let Some(d) = pending_unfocus {
                        if tokio::time::Instant::now() >= d {
                            pending_unfocus = None;
                            focused = false;
                            override_visible = None;
                            manual_hide_until = None;
                            info!(focused = false, "VkbdBridge 失焦去抖到期，允许收起键盘");
                        }
                    }
                }
                changed = form_rx.changed() => {
                    if changed.is_err() { break; }
                    form = *form_rx.borrow();
                    override_visible = None;
                    manual_hide_until = None;
                    pending_unfocus = None;
                    auth_visible = false;
                    info!(?form, "VkbdBridge 收到 FormFactor 变化");
                }
                changed = config_rx.changed() => {
                    if changed.is_err() { break; }
                    auto_popup = config_rx.borrow().vkbd.auto_popup_in_tablet;
                    info!(auto_popup, "VkbdBridge 配置已热更新");
                }
                changed = focus_rx.changed() => {
                    if changed.is_err() { break; }
                    let next_focused = *focus_rx.borrow();
                    let in_grace = manual_hide_until
                        .map(|until| tokio::time::Instant::now() < until)
                        .unwrap_or(false);
                    if in_grace && override_visible == Some(false) {
                        info!(focused = next_focused, "VkbdBridge 处于手动隐藏宽限期，保持隐藏");
                    } else if next_focused {
                        pending_unfocus = None;
                        focused = true;
                        override_visible = None;
                        manual_hide_until = None;
                        info!(focused = true, "VkbdBridge 收到输入框焦点变化");
                    } else {
                        pending_unfocus = Some(tokio::time::Instant::now() + UNFOCUS_DEBOUNCE);
                        info!(focused = false, "VkbdBridge 收到失焦信号，进入去抖窗口");
                    }
                }
                command = commands.recv() => match command {
                    Some(VkbdCommand::Toggle) => {
                        let show = !shown;
                        override_visible = Some(show);
                        if show {
                            manual_hide_until = None;
                        } else {
                            auth_visible = false;
                            manual_hide_until = Some(tokio::time::Instant::now() + MANUAL_HIDE_GRACE);
                        }
                        info!(show, ?form, "VKBD 手动切换");
                    }
                    Some(VkbdCommand::HideByUser) => {
                        override_visible = Some(false);
                        auth_visible = false;
                        manual_hide_until = Some(tokio::time::Instant::now() + MANUAL_HIDE_GRACE);
                        info!("用户主动收起软键盘");
                    }
                    Some(VkbdCommand::SetAuthVisible(visible)) => {
                        if form == FormFactor::Tablet && auto_popup {
                            auth_visible = visible;
                            if visible {
                                manual_hide_until = None;
                                override_visible = None;
                            }
                            info!(visible, "VKBD 认证输入请求切换");
                        } else {
                            auth_visible = false;
                            info!(visible, ?form, auto_popup, "忽略 VKBD 认证输入请求");
                        }
                    }
                    Some(VkbdCommand::SendKey { code, shift, ctrl }) => {
                        if uinput.is_none() {
                            match create_uinput_keyboard() {
                                Ok(dev) => {
                                    uinput = Some(dev);
                                    if degraded {
                                        degraded = false;
                                        let _ = events.try_send(AppEvent::SubsystemRecovered {
                                            module: "vkbd",
                                        });
                                    }
                                }
                                Err(error) => {
                                    warn!(%error, "重连 uinput 虚拟键盘失败");
                                    continue;
                                }
                            }
                        }
                        if let Some(dev) = uinput.as_mut() {
                            emit_key_combo(dev, KeyCode::new(code), shift, ctrl).await;
                        }
                    }
                    Some(VkbdCommand::ToggleIm) => send_fcitx_cmd("toggle"),
                    Some(VkbdCommand::SelectCandidate(idx)) => {
                        send_fcitx_cmd(&format!("select {idx}"));
                    }
                    Some(VkbdCommand::PageCandidates { next }) => {
                        send_fcitx_cmd(if next { "page_next" } else { "page_prev" });
                    }
                    None => break,
                },
            }
        }
    });
}

fn create_uinput_keyboard() -> Result<VirtualDevice, String> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for code in supported_key_codes() {
        keys.insert(*code);
    }
    VirtualDevice::builder()
        .map_err(|error| format!("打开 /dev/uinput 失败：{error}"))?
        .name("PaPaPad Virtual Keyboard")
        .with_keys(&keys)
        .map_err(|error| format!("注册 uinput 按键集失败：{error}"))?
        .build()
        .map_err(|error| format!("创建 uinput 虚拟键盘失败：{error}"))
}

async fn emit_key_combo(
    device: &mut VirtualDevice,
    code: KeyCode,
    shift: bool,
    ctrl: bool,
) {
    let mut down = Vec::with_capacity(3);
    if ctrl {
        down.push(InputEvent::new(EventType::KEY.0, KeyCode::KEY_LEFTCTRL.0, 1));
    }
    if shift {
        down.push(InputEvent::new(EventType::KEY.0, KeyCode::KEY_LEFTSHIFT.0, 1));
    }
    down.push(InputEvent::new(EventType::KEY.0, code.0, 1));
    if let Err(error) = device.emit(&down) {
        warn!(%error, key = code.0, "uinput 发送按下事件失败");
        return;
    }

    tokio::time::sleep(Duration::from_millis(KEY_HOLD_MS)).await;

    let mut up = Vec::with_capacity(3);
    up.push(InputEvent::new(EventType::KEY.0, code.0, 0));
    if shift {
        up.push(InputEvent::new(EventType::KEY.0, KeyCode::KEY_LEFTSHIFT.0, 0));
    }
    if ctrl {
        up.push(InputEvent::new(EventType::KEY.0, KeyCode::KEY_LEFTCTRL.0, 0));
    }
    if let Err(error) = device.emit(&up) {
        warn!(%error, key = code.0, "uinput 发送抬起事件失败");
    }
}

fn supported_key_codes() -> &'static [KeyCode] {
    &[
        KeyCode::KEY_ESC,
        KeyCode::KEY_1,
        KeyCode::KEY_2,
        KeyCode::KEY_3,
        KeyCode::KEY_4,
        KeyCode::KEY_5,
        KeyCode::KEY_6,
        KeyCode::KEY_7,
        KeyCode::KEY_8,
        KeyCode::KEY_9,
        KeyCode::KEY_0,
        KeyCode::KEY_MINUS,
        KeyCode::KEY_EQUAL,
        KeyCode::KEY_BACKSPACE,
        KeyCode::KEY_TAB,
        KeyCode::KEY_Q,
        KeyCode::KEY_W,
        KeyCode::KEY_E,
        KeyCode::KEY_R,
        KeyCode::KEY_T,
        KeyCode::KEY_Y,
        KeyCode::KEY_U,
        KeyCode::KEY_I,
        KeyCode::KEY_O,
        KeyCode::KEY_P,
        KeyCode::KEY_LEFTBRACE,
        KeyCode::KEY_RIGHTBRACE,
        KeyCode::KEY_ENTER,
        KeyCode::KEY_LEFTCTRL,
        KeyCode::KEY_A,
        KeyCode::KEY_S,
        KeyCode::KEY_D,
        KeyCode::KEY_F,
        KeyCode::KEY_G,
        KeyCode::KEY_H,
        KeyCode::KEY_J,
        KeyCode::KEY_K,
        KeyCode::KEY_L,
        KeyCode::KEY_SEMICOLON,
        KeyCode::KEY_APOSTROPHE,
        KeyCode::KEY_GRAVE,
        KeyCode::KEY_LEFTSHIFT,
        KeyCode::KEY_BACKSLASH,
        KeyCode::KEY_Z,
        KeyCode::KEY_X,
        KeyCode::KEY_C,
        KeyCode::KEY_V,
        KeyCode::KEY_B,
        KeyCode::KEY_N,
        KeyCode::KEY_M,
        KeyCode::KEY_COMMA,
        KeyCode::KEY_DOT,
        KeyCode::KEY_SLASH,
        KeyCode::KEY_RIGHTSHIFT,
        KeyCode::KEY_LEFTALT,
        KeyCode::KEY_SPACE,
        KeyCode::KEY_CAPSLOCK,
        KeyCode::KEY_F1,
        KeyCode::KEY_F2,
        KeyCode::KEY_F3,
        KeyCode::KEY_F4,
        KeyCode::KEY_F5,
        KeyCode::KEY_F6,
        KeyCode::KEY_F7,
        KeyCode::KEY_F8,
        KeyCode::KEY_F9,
        KeyCode::KEY_F10,
        KeyCode::KEY_F11,
        KeyCode::KEY_F12,
        KeyCode::KEY_HOME,
        KeyCode::KEY_UP,
        KeyCode::KEY_PAGEUP,
        KeyCode::KEY_LEFT,
        KeyCode::KEY_RIGHT,
        KeyCode::KEY_END,
        KeyCode::KEY_DOWN,
        KeyCode::KEY_PAGEDOWN,
        KeyCode::KEY_DELETE,
    ]
}

fn fcitx_cmd_socket_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("papapad-fcitx-cmd.sock")
}

fn send_fcitx_cmd(cmd: &str) {
    let path = fcitx_cmd_socket_path();
    let Ok(sock) = UnixDatagram::unbound() else {
        return;
    };
    let _ = sock.set_nonblocking(true);
    if let Err(error) = sock.send_to(cmd.as_bytes(), &path) {
        debug!(%error, cmd, path = %path.display(), "发送 fcitx5 命令失败（可能尚未加载新版插件）");
    }
}

fn pidfile_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("papapad-wvkbd.pid")
}

fn cleanup_stale_wvkbd() {
    let path = pidfile_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    if let Ok(pid) = text.trim().parse::<i32>() {
        let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        if comm.trim().contains("wvkbd") {
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
            info!(pid, "已清理历史遗留的 wvkbd-mobintl 进程");
        }
    }
    let _ = std::fs::remove_file(path);
}

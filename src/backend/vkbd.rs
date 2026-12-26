//! VkbdBridge：按「Tablet + 自动弹出 + fcitx5 输入框焦点」控制 wvkbd-mobintl 显隐。
//!
//! V1 实测：`--hidden` 启动时不出现 layer；SIGUSR2 显示、SIGUSR1 隐藏。
//! Desktop 模式绝不自动显示；离开 Tablet 时结束 wvkbd 子进程，再次进入时重新 --hidden 预热。

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use async_channel::Sender;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};
use tracing::{info, warn};

use crate::core::config::Config;
use crate::core::state::FormFactor;
use crate::protocol::AppEvent;

pub enum VkbdCommand {
    Toggle,
    SetAuthVisible(bool),
}

pub fn spawn(
    events: Sender<AppEvent>,
    mut form_rx: watch::Receiver<FormFactor>,
    mut focus_rx: watch::Receiver<bool>,
    mut commands: mpsc::Receiver<VkbdCommand>,
    mut config_rx: watch::Receiver<Config>,
) {
    tokio::spawn(async move {
        let initial_cfg = config_rx.borrow().clone();
        let mut auto_popup = initial_cfg.vkbd.auto_popup_in_tablet;
        let mut landscape_height = initial_cfg.vkbd.landscape_height;
        let mut portrait_height = initial_cfg.vkbd.portrait_height;
        let mut form = *form_rx.borrow();
        let mut focused = *focus_rx.borrow();
        let mut child: Option<Child> = None;
        let mut shown = false;
        let mut degraded = false;
        let mut override_visible: Option<bool> = None;
        let mut manual_hide_until: Option<tokio::time::Instant> = None;
        let mut auth_visible = false;
        cleanup_stale_wvkbd();

        let mut ticker = tokio::time::interval(Duration::from_millis(500));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;

        info!(?form, focused, auto_popup, "VkbdBridge 已启动");
        loop {
            // 先检查子进程是否意外退出。
            if let Some(running) = child.as_mut() {
                match running.try_wait() {
                    Ok(Some(status)) => {
                        warn!(%status, "wvkbd-mobintl 已退出，等待重启");
                        child = None;
                        shown = false;
                        remove_pidfile();
                    }
                    Ok(None) => {}
                    Err(error) => warn!(%error, "检查 wvkbd 状态失败"),
                }
            }

            if form != FormFactor::Tablet {
                if child.is_some() {
                    if let Some(mut running) = child.take() {
                        let _ = running.kill().await;
                    }
                    info!("离开 Tablet：已结束 wvkbd-mobintl");
                    remove_pidfile();
                }
                shown = false;
                override_visible = None;
                manual_hide_until = None;
                auth_visible = false;
            } else {
                if child.is_none() {
                    match spawn_wvkbd(landscape_height, portrait_height) {
                        Ok(new_child) => {
                            info!(
                                pid = new_child.id(),
                                landscape_height, portrait_height, "已启动 wvkbd-mobintl --hidden"
                            );
                            child = Some(new_child);
                            shown = false;
                            if let Some(pid) = child.as_ref().and_then(|c| c.id()) {
                                write_pidfile(pid);
                            }
                            if degraded {
                                degraded = false;
                                let _ = events
                                    .try_send(AppEvent::SubsystemRecovered { module: "vkbd" });
                            }
                        }
                        Err(error) => {
                            warn!(%error, "启动 wvkbd-mobintl 失败");
                            if !degraded {
                                degraded = true;
                                let _ = events.try_send(AppEvent::SubsystemDegraded {
                                    module: "vkbd",
                                    reason: error,
                                });
                            }
                        }
                    }
                }

                if let Some(running) = child.as_ref() {
                    let want_visible = if auth_visible && auto_popup {
                        true
                    } else {
                        override_visible.unwrap_or(auto_popup && focused)
                    };
                    if want_visible != shown {
                        match signal_wvkbd(running, want_visible) {
                            Ok(()) => {
                                shown = want_visible;
                                info!(visible = want_visible, "wvkbd-mobintl 信号已发送");
                            }
                            Err(error) => warn!(%error, "wvkbd-mobintl 信号发送失败"),
                        }
                    }
                }
            }

            tokio::select! {
                changed = form_rx.changed() => {
                    if changed.is_err() { break; }
                    form = *form_rx.borrow();
                    override_visible = None;
                    manual_hide_until = None;
                    info!(?form, "VkbdBridge 收到 FormFactor 变化");
                }
                changed = config_rx.changed() => {
                    if changed.is_err() { break; }
                    let cfg = config_rx.borrow().vkbd.clone();
                    let size_changed = cfg.landscape_height != landscape_height
                        || cfg.portrait_height != portrait_height;
                    auto_popup = cfg.auto_popup_in_tablet;
                    landscape_height = cfg.landscape_height;
                    portrait_height = cfg.portrait_height;
                    info!(auto_popup, landscape_height, portrait_height, "VkbdBridge 配置已热更新");
                    if size_changed {
                        if let Some(mut running) = child.take() {
                            let _ = running.kill().await;
                            remove_pidfile();
                            shown = false;
                        }
                    }
                }
                changed = focus_rx.changed() => {
                    if changed.is_err() { break; }
                    focused = *focus_rx.borrow();
                    let in_grace = manual_hide_until
                        .map(|until| tokio::time::Instant::now() < until)
                        .unwrap_or(false);
                    if in_grace && override_visible == Some(false) {
                        // 手动隐藏后短暂的焦点抖动/回弹不立即重新弹出键盘。
                        info!(focused, "VkbdBridge 处于手动隐藏宽限期，保持隐藏");
                    } else {
                        override_visible = None;
                        manual_hide_until = None;
                        info!(focused, "VkbdBridge 收到输入框焦点变化");
                    }
                }
                command = commands.recv() => match command {
                    Some(VkbdCommand::Toggle) => {
                        if form == FormFactor::Tablet {
                            let show = !shown;
                            override_visible = Some(show);
                            if show {
                                manual_hide_until = None;
                            } else {
                                auth_visible = false;
                                manual_hide_until =
                                    Some(tokio::time::Instant::now() + Duration::from_millis(1500));
                            }
                            info!(show, "VKBD 手动切换");
                        } else {
                            info!("Desktop 忽略 VKBD 手动切换（桌面不会自动弹键盘）");
                        }
                    }
                    Some(VkbdCommand::SetAuthVisible(visible)) => {
                        if form == FormFactor::Tablet && auto_popup {
                            auth_visible = visible;
                            info!(visible, "VKBD 认证输入请求切换");
                        } else {
                            auth_visible = false;
                            info!(
                                visible,
                                ?form,
                                auto_popup,
                                "忽略 VKBD 认证输入请求（非平板或未开启自动弹出）"
                            );
                        }
                    }
                    None => break,
                },
                _ = ticker.tick() => {}
            }
        }

        if let Some(mut running) = child.take() {
            let _ = running.kill().await;
            remove_pidfile();
        }
    });
}

fn spawn_wvkbd(landscape_height: u32, portrait_height: u32) -> Result<Child, String> {
    Command::new("wvkbd-mobintl")
        .arg("--hidden")
        .arg("-L")
        .arg(landscape_height.to_string())
        .arg("-H")
        .arg(portrait_height.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("启动 wvkbd-mobintl 失败：{error}"))
}

fn signal_wvkbd(child: &Child, visible: bool) -> Result<(), String> {
    let pid = child
        .id()
        .ok_or_else(|| "wvkbd 子进程没有 pid".to_string())?;
    let signal = if visible {
        libc::SIGUSR2
    } else {
        libc::SIGUSR1
    };
    let result = unsafe { libc::kill(pid as libc::pid_t, signal) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().to_string())
    }
}

fn pidfile_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("papapad-wvkbd.pid")
}

fn write_pidfile(pid: u32) {
    let _ = std::fs::write(pidfile_path(), format!("{pid}\n"));
}

fn remove_pidfile() {
    let _ = std::fs::remove_file(pidfile_path());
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
            info!(pid, "已清理上次遗留的 wvkbd-mobintl 进程");
        }
    }
    let _ = std::fs::remove_file(path);
}

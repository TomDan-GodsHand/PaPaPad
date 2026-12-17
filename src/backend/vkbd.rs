//! VkbdBridge：按「Tablet + 自动弹出 + fcitx5 输入框焦点」控制 wvkbd-mobintl 显隐。
//!
//! V1 实测：`--hidden` 启动时不出现 layer；SIGUSR2 显示、SIGUSR1 隐藏。
//! Desktop 模式绝不自动显示；离开 Tablet 时结束 wvkbd 子进程，再次进入时重新 --hidden 预热。

use std::process::Stdio;
use std::time::Duration;

use async_channel::Sender;
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tracing::{info, warn};

use crate::core::config::Config;
use crate::core::state::FormFactor;
use crate::protocol::AppEvent;

pub fn spawn(
    events: Sender<AppEvent>,
    mut form_rx: watch::Receiver<FormFactor>,
    mut focus_rx: watch::Receiver<bool>,
    config: Config,
) {
    tokio::spawn(async move {
        let auto_popup = config.vkbd.auto_popup_in_tablet;
        let landscape_height = config.vkbd.landscape_height;
        let portrait_height = config.vkbd.portrait_height;
        let mut form = *form_rx.borrow();
        let mut focused = *focus_rx.borrow();
        let mut child: Option<Child> = None;
        let mut shown = false;
        let mut degraded = false;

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
                }
                shown = false;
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
                    let want_visible = auto_popup && focused;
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
                    info!(?form, "VkbdBridge 收到 FormFactor 变化");
                }
                changed = focus_rx.changed() => {
                    if changed.is_err() { break; }
                    focused = *focus_rx.borrow();
                    info!(focused, "VkbdBridge 收到输入框焦点变化");
                }
                _ = ticker.tick() => {}
            }
        }

        if let Some(mut running) = child.take() {
            let _ = running.kill().await;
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

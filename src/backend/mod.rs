//! 后台 tokio 运行时：Phase 0 先打通事件总线、心跳与命令往返。
//! 后续 Phase 会在这里接入 niri-ipc / zbus / evdev 等真实后端。

use std::process;
use std::thread;
use std::time::{Duration, Instant};

use async_channel::Sender;
use tokio::sync::mpsc::Receiver;
use tracing::{error, info};

use crate::protocol::{AppCommand, AppEvent};

/// 在独立线程上启动 tokio 运行时，绝不占用 GTK 主线程。
pub fn spawn(events: Sender<AppEvent>, commands: Receiver<AppCommand>) {
    let builder = thread::Builder::new().name("papapad-backend".into());
    let result = builder.spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("papapad-tokio")
            .build();
        match runtime {
            Ok(runtime) => runtime.block_on(run(events, commands)),
            Err(error) => error!(%error, "创建 tokio 运行时失败"),
        }
    });
    if let Err(error) = result {
        error!(%error, "启动后台线程失败");
    }
}

async fn run(events: Sender<AppEvent>, mut commands: Receiver<AppCommand>) {
    let pid = process::id();
    let started = Instant::now();
    info!(pid, "后台事件总线已启动");

    if events.send(AppEvent::BackendReady { pid }).await.is_err() {
        return;
    }

    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await; // 第一次 tick 立即完成，先消费掉

    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(AppCommand::RequestStatus) => {
                    let uptime_secs = started.elapsed().as_secs();
                    info!(uptime_secs, "收到 RequestStatus，回报运行状态");
                    if events.send(AppEvent::StatusReport { uptime_secs }).await.is_err() {
                        break;
                    }
                }
                Some(AppCommand::ReloadStyle) => {
                    info!("收到 ReloadStyle，请求主线程重新加载样式");
                    if events.send(AppEvent::StyleFileChanged).await.is_err() {
                        break;
                    }
                }
                None => {
                    info!("命令通道关闭，后台事件总线停止");
                    break;
                }
            },
            _ = ticker.tick() => {
                let seconds = started.elapsed().as_secs();
                if events.send(AppEvent::Uptime { seconds }).await.is_err() {
                    break;
                }
            }
        }
    }
}

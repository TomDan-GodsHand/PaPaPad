//! Fcitx 焦点桥接收端（Spike V2）：绑定本地 Unix datagram socket，
//! 接收 `papapad_fcitx_bridge` 插件发来的 '1'（FocusIn）/ '0'（FocusOut）。
//! 目前只广播为 AppEvent 并记录日志，Phase 3 的 VKBD 自动显隐再消费它。

use std::path::PathBuf;
use std::time::Duration;

use async_channel::Sender;
use tokio::net::UnixDatagram;
use tokio::sync::watch;
use tracing::{info, warn};

use crate::protocol::AppEvent;

pub fn spawn(events: Sender<AppEvent>, focus_tx: watch::Sender<bool>) {
    tokio::spawn(async move {
        loop {
            if let Err(error) = run_listener(&events, &focus_tx).await {
                warn!(%error, "Fcitx 焦点桥监听失败，1 秒后重试");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

async fn run_listener(
    events: &Sender<AppEvent>,
    focus_tx: &watch::Sender<bool>,
) -> Result<(), String> {
    let runtime = std::env::var("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp"));
    let path = runtime.join("papapad-fcitx-focus.sock");
    let _ = std::fs::remove_file(&path);
    let socket = UnixDatagram::bind(&path)
        .map_err(|error| format!("绑定 {} 失败：{error}", path.display()))?;
    info!(path = %path.display(), "Fcitx 焦点桥监听已启动");
    let mut buffer = [0u8; 32];
    loop {
        let length = socket
            .recv(&mut buffer)
            .await
            .map_err(|error| format!("接收焦点消息失败：{error}"))?;
        if length == 0 {
            continue;
        }
        for byte in &buffer[..length] {
            let focused = match byte {
                b'1' => true,
                b'0' => false,
                _ => continue,
            };
            info!(focused, "fcitx 输入框焦点变化");
            let _ = focus_tx.send(focused);
            events
                .send(AppEvent::TextInputFocusChanged { focused })
                .await
                .map_err(|_| "事件通道关闭".to_string())?;
        }
    }
}

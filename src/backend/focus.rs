//! Fcitx 双向桥接收端：绑定本地 Unix datagram socket (`papapad-fcitx-focus.sock`)，
//! 接收新版 JSON 状态包（焦点 + 输入法标签 + preedit + 候选词列表），
//! 同时兼容旧版单字节 `'1'` / `'0'`。

use std::path::PathBuf;
use std::time::Duration;

use async_channel::Sender;
use tokio::net::UnixDatagram;
use tokio::sync::watch;
use tracing::{debug, info, warn};

use crate::protocol::{AppEvent, FcitxPanelState};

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

fn parse_fcitx_payload(bytes: &[u8]) -> Option<FcitxPanelState> {
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == b'{' {
        return serde_json::from_slice::<FcitxPanelState>(bytes).ok();
    }
    // 兼容旧版插件单字节 '1'/'0' 协议。
    let mut last = None;
    for &byte in bytes {
        match byte {
            b'1' => last = Some(true),
            b'0' => last = Some(false),
            _ => {}
        }
    }
    last.map(|focused| FcitxPanelState {
        focused,
        ..Default::default()
    })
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
    info!(path = %path.display(), "Fcitx 双向桥监听已启动");
    let mut buffer = [0u8; 4096];
    let mut last_focused: Option<bool> = None;
    loop {
        let length = socket
            .recv(&mut buffer)
            .await
            .map_err(|error| format!("接收 fcitx 状态消息失败：{error}"))?;
        let Some(state) = parse_fcitx_payload(&buffer[..length]) else {
            debug!(length, "忽略无法解析的 fcitx 状态包");
            continue;
        };
        let focused = state.focused;
        if last_focused != Some(focused) {
            last_focused = Some(focused);
            info!(focused, im = %state.im_name, "fcitx 输入框焦点变化");
            let _ = focus_tx.send(focused);
            events
                .send(AppEvent::TextInputFocusChanged { focused })
                .await
                .map_err(|_| "事件通道关闭".to_string())?;
        }
        events
            .send(AppEvent::FcitxStateChanged(state))
            .await
            .map_err(|_| "事件通道关闭".to_string())?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_fcitx_state_payload() {
        let raw = r#"{"focused":true,"im_name":"pinyin","im_label":"拼","preedit":"ni'hao","candidates":["你好","拟好"],"cursor":0,"has_prev":false,"has_next":true}"#.as_bytes();
        let state = parse_fcitx_payload(raw).expect("should parse json");
        assert!(state.focused);
        assert_eq!(state.im_name, "pinyin");
        assert_eq!(state.im_label, "拼");
        assert_eq!(state.preedit, "ni'hao");
        assert_eq!(state.candidates, vec!["你好", "拟好"]);
        assert_eq!(state.cursor, 0);
        assert!(!state.has_prev);
        assert!(state.has_next);
    }

    #[test]
    fn parses_legacy_single_byte_payload() {
        let on = parse_fcitx_payload(b"1").expect("should parse 1");
        assert!(on.focused);
        assert!(on.candidates.is_empty());
        let off = parse_fcitx_payload(b"0").expect("should parse 0");
        assert!(!off.focused);
        assert!(parse_fcitx_payload(b"").is_none());
    }
}

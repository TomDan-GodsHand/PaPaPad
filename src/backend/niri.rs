//! niri-ipc 的最小封装。
//!
//! `niri-ipc` 的 `Socket` 是阻塞 API；这里统一用 `spawn_blocking` 放到 tokio 的阻塞池，
//! 不占用 GTK 主线程。Phase 2 的完整事件镜像会在此基础上扩展。

use std::path::PathBuf;
use std::time::Duration;

use niri_ipc::socket::Socket;
use niri_ipc::{Action, Event, OutputAction, Request, Transform};
use tracing::warn;

/// 从 `NIRI_SOCKET` 取 socket；未设置时在 `$XDG_RUNTIME_DIR` 里找唯一的 `niri.*.sock`。
pub fn socket_path() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("NIRI_SOCKET") {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("run")))?;
    let entries = std::fs::read_dir(&runtime_dir).ok()?;
    let mut candidates = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.starts_with("niri.") && name.ends_with(".sock"))
                .unwrap_or(false)
        })
        .collect::<Vec<_>>();
    candidates.sort();
    candidates.into_iter().next()
}

async fn send_request(request: Request) -> Result<niri_ipc::Response, String> {
    let path = socket_path().ok_or_else(|| "未找到 NIRI_SOCKET".to_string())?;
    tokio::task::spawn_blocking(move || {
        let mut socket =
            Socket::connect_to(&path).map_err(|error| format!("连接 niri socket 失败：{error}"))?;
        let reply = socket
            .send(request)
            .map_err(|error| format!("niri IPC 通信失败：{error}"))?;
        reply.map_err(|message| format!("niri 拒绝请求：{message}"))
    })
    .await
    .map_err(|error| format!("niri 请求任务失败：{error}"))?
}

/// 发送一个 niri Action；失败返回可展示给用户的错误字符串。
pub async fn perform_action(action: Action) -> Result<(), String> {
    send_request(Request::Action(action)).await.map(|_| ())
}

/// 读取 niri 的 `ConfigLoaded` 结果。
///
/// 先连上事件流并丢弃建立时的初始快照（它可能是上一次加载的旧结果），
/// 再发送 `LoadConfigFile`，然后等待这一次加载产生的 `ConfigLoaded` 事件。
/// 这样不会把上一次加载的失败结果误判成新加载失败。
pub async fn load_config_file_and_wait(timeout: Duration) -> Result<(), String> {
    let path = socket_path().ok_or_else(|| "未找到 NIRI_SOCKET".to_string())?;

    let check = tokio::task::spawn_blocking(move || -> Result<bool, String> {
        let mut event_socket =
            Socket::connect_to(&path).map_err(|error| format!("连接 niri socket 失败：{error}"))?;
        match event_socket
            .send(Request::EventStream)
            .map_err(|error| format!("请求 niri 事件流失败：{error}"))?
        {
            Ok(_) => {}
            Err(message) => return Err(format!("niri 拒绝事件流：{message}")),
        }
        let mut read_event = event_socket.read_events();
        // 丢弃初始全量快照中携带的旧 ConfigLoaded。
        loop {
            match read_event() {
                Ok(Event::ConfigLoaded { .. }) => break,
                Ok(_) => continue,
                Err(error) => return Err(format!("读取 niri 事件流失败：{error}")),
            }
        }

        let mut command_socket =
            Socket::connect_to(&path).map_err(|error| format!("连接 niri socket 失败：{error}"))?;
        match command_socket
            .send(Request::Action(Action::LoadConfigFile { path: None }))
            .map_err(|error| format!("发送 LoadConfigFile 失败：{error}"))?
        {
            Ok(_) => {}
            Err(message) => return Err(format!("niri 拒绝 LoadConfigFile：{message}")),
        }

        loop {
            match read_event() {
                Ok(Event::ConfigLoaded { failed }) => return Ok(!failed),
                Ok(_) => continue,
                Err(error) => return Err(format!("读取 niri 事件流失败：{error}")),
            }
        }
    });

    let success = tokio::time::timeout(timeout, check)
        .await
        .map_err(|_| format!("等待 niri ConfigLoaded 超时（{} ms）", timeout.as_millis()))?
        .map_err(|error| format!("niri ConfigLoaded 任务失败：{error}"))??;
    if success {
        Ok(())
    } else {
        Err("niri 报告配置加载失败（ConfigLoaded.failed = true）".to_string())
    }
}

/// 通过 `Request::Output` 临时设置输出旋转（不写入 niri 配置文件）。
pub async fn set_output_transform(output: &str, transform: Transform) -> Result<(), String> {
    let request = Request::Output {
        output: output.to_string(),
        action: OutputAction::Transform { transform },
    };
    match send_request(request).await {
        Ok(_) => Ok(()),
        Err(error) => {
            warn!(%error, output, ?transform, "设置 niri 输出方向失败");
            Err(error)
        }
    }
}

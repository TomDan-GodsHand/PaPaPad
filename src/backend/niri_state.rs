//! NiriAdapter：把 niri 的 workspace / window / layout 事件镜像成 NiriState，
//! 并提供 Dock 所需的窗口聚焦与 Overview。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_channel::Sender;
use niri_ipc::socket::Socket;
use niri_ipc::{Action, Event, Request, WorkspaceReferenceArg};
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::backend::niri;
use crate::core::state::{NiriState, NiriWindow, NiriWorkspace};
use crate::protocol::{AppCommand, AppEvent};

pub enum NiriCommand {
    FocusWindow { id: u64 },
    CloseWindow { id: Option<u64> },
    MaximizeWindow { id: u64 },
    FullscreenWindow { id: u64 },
    FocusWorkspace { index: u8 },
    MoveWindowToWorkspaceUp { id: u64 },
    MoveWindowToWorkspaceDown { id: u64 },
    ToggleOverview,
}

pub fn spawn(events: Sender<AppEvent>, mut commands: mpsc::Receiver<NiriCommand>) {
    let latest = Arc::new(Mutex::new(NiriState::default()));
    // 0 = 普通, 1 = 最大列宽 (MaximizeColumn), 2 = 最大化贴边 (MaximizeWindowToEdges)
    let max_stages: Arc<Mutex<HashMap<u64, u8>>> = Arc::new(Mutex::new(HashMap::new()));

    let latest_for_stream = Arc::clone(&latest);
    let stages_for_stream = Arc::clone(&max_stages);
    let events_for_stream = events.clone();
    tokio::task::spawn_blocking(move || {
        loop {
            if let Err(error) =
                run_event_stream(&latest_for_stream, &stages_for_stream, &events_for_stream)
            {
                warn!(%error, "niri 事件流断开，2 秒后重连");
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });

    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            handle_command(command, &events, &latest, &max_stages).await;
        }
    });
}

#[derive(Default)]
struct Mirror {
    workspaces: HashMap<u64, niri_ipc::Workspace>,
    windows: HashMap<u64, niri_ipc::Window>,
    layouts: HashMap<u64, niri_ipc::WindowLayout>,
    max_stages: Arc<Mutex<HashMap<u64, u8>>>,
}

impl Mirror {
    fn apply(&mut self, event: &Event) {
        match event {
            Event::WorkspacesChanged { workspaces } => {
                self.workspaces = workspaces.iter().map(|w| (w.id, w.clone())).collect();
            }
            Event::WorkspaceActivated { id, focused } => {
                let output = self.workspaces.get(id).and_then(|w| w.output.clone());
                for workspace in self.workspaces.values_mut() {
                    if workspace.output == output {
                        workspace.is_active = workspace.id == *id;
                    }
                    if *focused {
                        workspace.is_focused = workspace.id == *id;
                    }
                }
            }
            Event::WorkspaceActiveWindowChanged {
                workspace_id,
                active_window_id,
            } => {
                if let Some(workspace) = self.workspaces.get_mut(workspace_id) {
                    workspace.active_window_id = *active_window_id;
                }
            }
            Event::WorkspaceUrgencyChanged { id, urgent } => {
                if let Some(workspace) = self.workspaces.get_mut(id) {
                    workspace.is_urgent = *urgent;
                }
            }
            Event::WindowsChanged { windows } => {
                self.windows = windows.iter().map(|w| (w.id, w.clone())).collect();
                self.layouts.clear();
                for window in windows {
                    self.layouts.insert(window.id, window.layout.clone());
                }
            }
            Event::WindowOpenedOrChanged { window } => {
                if window.is_focused {
                    for existing in self.windows.values_mut() {
                        existing.is_focused = false;
                    }
                }
                self.layouts.insert(window.id, window.layout.clone());
                self.windows.insert(window.id, window.clone());
            }
            Event::WindowClosed { id } => {
                self.windows.remove(id);
                self.layouts.remove(id);
                if let Ok(mut stages) = self.max_stages.lock() {
                    stages.remove(id);
                }
            }
            Event::WindowFocusChanged { id } => {
                for window in self.windows.values_mut() {
                    window.is_focused = Some(window.id) == *id;
                }
            }
            Event::WindowLayoutsChanged { changes } => {
                for (id, layout) in changes {
                    self.layouts.insert(*id, layout.clone());
                }
            }
            Event::WindowUrgencyChanged { id, urgent } => {
                if let Some(window) = self.windows.get_mut(id) {
                    window.is_urgent = *urgent;
                }
            }
            _ => {}
        }
    }

    fn snapshot(&self) -> NiriState {
        let mut workspaces = self
            .workspaces
            .values()
            .map(|workspace| NiriWorkspace {
                id: workspace.id,
                idx: workspace.idx,
                name: workspace.name.clone(),
                is_focused: workspace.is_focused,
            })
            .collect::<Vec<_>>();
        workspaces.sort_by_key(|workspace| (workspace.idx, workspace.id));

        let mut windows = self
            .windows
            .values()
            .map(|window| {
                let fallback = window
                    .app_id
                    .clone()
                    .unwrap_or_else(|| format!("窗口 {}", window.id));
                let title = window
                    .title
                    .clone()
                    .filter(|title| !title.trim().is_empty())
                    .unwrap_or(fallback);
                let layout = self.layouts.get(&window.id).unwrap_or(&window.layout);
                let stage = self
                    .max_stages
                    .lock()
                    .ok()
                    .and_then(|s| s.get(&window.id).copied())
                    .unwrap_or(0);
                // 仅在「最大化贴边」时才实体化 Dock / 顶栏；「最大列宽」保持透明。
                let is_maximized = stage == 2 || layout.window_size.1 >= 1020;
                NiriWindow {
                    id: window.id,
                    title,
                    app_id: window.app_id.clone().unwrap_or_default(),
                    workspace_id: window.workspace_id,
                    is_focused: window.is_focused,
                    is_maximized,
                    pos_in_layout: layout.pos_in_scrolling_layout,
                }
            })
            .collect::<Vec<_>>();
        windows.sort_by_key(|window| {
            (
                window.pos_in_layout.unwrap_or((usize::MAX, usize::MAX)),
                window.id,
            )
        });

        NiriState {
            workspaces,
            windows,
        }
    }
}

fn run_event_stream(
    latest: &Arc<Mutex<NiriState>>,
    max_stages: &Arc<Mutex<HashMap<u64, u8>>>,
    events: &Sender<AppEvent>,
) -> Result<(), String> {
    let Some(path) = niri::socket_path() else {
        return Err("未找到 NIRI_SOCKET".into());
    };
    let mut socket =
        Socket::connect_to(&path).map_err(|error| format!("连接 niri socket 失败：{error}"))?;
    match socket
        .send(Request::EventStream)
        .map_err(|error| format!("请求 niri 事件流失败：{error}"))?
    {
        Ok(_) => {}
        Err(message) => return Err(format!("niri 拒绝事件流：{message}")),
    }

    info!("NiriAdapter 已连接 niri 事件流");
    let mut mirror = Mirror {
        max_stages: Arc::clone(max_stages),
        ..Default::default()
    };
    let mut read_event = socket.read_events();
    loop {
        let event = read_event().map_err(|error| format!("读取 niri 事件失败：{error}"))?;
        mirror.apply(&event);
        let snapshot = mirror.snapshot();
        if let Ok(mut state) = latest.lock() {
            *state = snapshot.clone();
        }
        // 用 try_send 避免阻塞 niri 事件流；通道是 unbounded 时应总是成功。
        if let Err(error) = events.try_send(AppEvent::NiriStateChanged(snapshot)) {
            warn!(%error, "发送 NiriStateChanged 失败");
        }
    }
}

async fn handle_command(
    command: NiriCommand,
    events: &Sender<AppEvent>,
    latest: &Arc<Mutex<NiriState>>,
    max_stages: &Arc<Mutex<HashMap<u64, u8>>>,
) {
    match command {
        NiriCommand::FocusWindow { id } => {
            if let Err(error) = niri::perform_action(Action::FocusWindow { id }).await {
                failed(events, "FocusWindow", error).await;
            }
        }
        NiriCommand::CloseWindow { id } => {
            if let Err(error) = niri::perform_action(Action::CloseWindow { id }).await {
                failed(events, "CloseWindow", error).await;
            }
        }
        NiriCommand::MaximizeWindow { id } => {
            if let Err(error) = niri::perform_action(Action::FocusWindow { id }).await {
                failed(events, "MaximizeWindow", error).await;
                return;
            }
            let current_stage = max_stages
                .lock()
                .ok()
                .and_then(|s| s.get(&id).copied())
                .unwrap_or(0);
            let next_stage = match current_stage {
                0 => {
                    if let Err(error) = niri::perform_action(Action::MaximizeColumn {}).await {
                        failed(events, "MaximizeWindow", error).await;
                        return;
                    }
                    1
                }
                1 => {
                    if let Err(error) =
                        niri::perform_action(Action::MaximizeWindowToEdges { id: Some(id) }).await
                    {
                        failed(events, "MaximizeWindow", error).await;
                        return;
                    }
                    2
                }
                _ => {
                    if let Err(error) =
                        niri::perform_action(Action::MaximizeWindowToEdges { id: Some(id) }).await
                    {
                        failed(events, "MaximizeWindow", error).await;
                        return;
                    }
                    if let Err(error) = niri::perform_action(Action::MaximizeColumn {}).await {
                        failed(events, "MaximizeWindow", error).await;
                        return;
                    }
                    0
                }
            };
            if let Ok(mut stages) = max_stages.lock() {
                stages.insert(id, next_stage);
            }
            if let Ok(mut snapshot) = latest.lock() {
                if let Some(w) = snapshot.windows.iter_mut().find(|w| w.id == id) {
                    w.is_maximized = next_stage == 2;
                }
                let _ = events.try_send(AppEvent::NiriStateChanged(snapshot.clone()));
            }
        }
        NiriCommand::FullscreenWindow { id } => {
            if let Err(error) = niri::perform_action(Action::FocusWindow { id }).await {
                failed(events, "FullscreenWindow", error).await;
                return;
            }
            if let Err(error) = niri::perform_action(Action::FullscreenWindow { id: Some(id) }).await
            {
                failed(events, "FullscreenWindow", error).await;
            }
        }
        NiriCommand::FocusWorkspace { index } => {
            if let Err(error) = niri::perform_action(Action::FocusWorkspace {
                reference: WorkspaceReferenceArg::Index(index),
            })
            .await
            {
                failed(events, "FocusWorkspace", error).await;
            }
        }
        NiriCommand::MoveWindowToWorkspaceUp { id } => {
            if let Err(error) = niri::perform_action(Action::FocusWindow { id }).await {
                failed(events, "MoveWindowToWorkspaceUp", error).await;
                return;
            }
            if let Err(error) =
                niri::perform_action(Action::MoveWindowToWorkspaceUp { focus: true }).await
            {
                failed(events, "MoveWindowToWorkspaceUp", error).await;
            }
        }
        NiriCommand::MoveWindowToWorkspaceDown { id } => {
            if let Err(error) = niri::perform_action(Action::FocusWindow { id }).await {
                failed(events, "MoveWindowToWorkspaceDown", error).await;
                return;
            }
            if let Err(error) =
                niri::perform_action(Action::MoveWindowToWorkspaceDown { focus: true }).await
            {
                failed(events, "MoveWindowToWorkspaceDown", error).await;
            }
        }
        NiriCommand::ToggleOverview => {
            if let Err(error) = niri::perform_action(Action::ToggleOverview {}).await {
                failed(events, "ToggleOverview", error).await;
            }
        }
    }
}

async fn failed(events: &Sender<AppEvent>, command: &'static str, message: String) {
    warn!(command, %message, "niri 命令失败");
    let _ = events.try_send(AppEvent::CommandFailed { command, message });
}

/// 供 backend/mod.rs 映射 AppCommand。
pub fn to_niri_command(command: &AppCommand) -> Option<NiriCommand> {
    match command {
        AppCommand::FocusWindow { id } => Some(NiriCommand::FocusWindow { id: *id }),
        AppCommand::CloseWindow { id } => Some(NiriCommand::CloseWindow { id: *id }),
        AppCommand::MaximizeWindow { id } => Some(NiriCommand::MaximizeWindow { id: *id }),
        AppCommand::FullscreenWindow { id } => Some(NiriCommand::FullscreenWindow { id: *id }),
        AppCommand::FocusWorkspace { index } => Some(NiriCommand::FocusWorkspace { index: *index }),
        AppCommand::MoveWindowToWorkspaceUp { id } => {
            Some(NiriCommand::MoveWindowToWorkspaceUp { id: *id })
        }
        AppCommand::MoveWindowToWorkspaceDown { id } => {
            Some(NiriCommand::MoveWindowToWorkspaceDown { id: *id })
        }
        AppCommand::ToggleOverview => Some(NiriCommand::ToggleOverview),
        _ => None,
    }
}

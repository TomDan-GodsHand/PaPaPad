//! NiriAdapter：把 niri 的 workspace / window / layout 事件镜像成 NiriState，
//! 并提供 Dock 所需的窗口聚焦、Overview 与“暂存工作区”最小化/恢复。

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

const MINIMIZED_WORKSPACE: &str = "papapad-minimized";

pub enum NiriCommand {
    FocusWindow { id: u64 },
    ToggleOverview,
    MinimizeWindow { id: u64 },
    RestoreWindow { id: u64 },
}

pub fn spawn(events: Sender<AppEvent>, mut commands: mpsc::Receiver<NiriCommand>) {
    let latest = Arc::new(Mutex::new(NiriState::default()));
    let orig_workspaces = Arc::new(Mutex::new(HashMap::<u64, u64>::new()));

    let latest_for_stream = Arc::clone(&latest);
    let events_for_stream = events.clone();
    tokio::task::spawn_blocking(move || {
        loop {
            if let Err(error) = run_event_stream(&latest_for_stream, &events_for_stream) {
                warn!(%error, "niri 事件流断开，2 秒后重连");
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });

    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            handle_command(command, &latest, &orig_workspaces, &events).await;
        }
    });
}

#[derive(Default)]
struct Mirror {
    workspaces: HashMap<u64, niri_ipc::Workspace>,
    windows: HashMap<u64, niri_ipc::Window>,
    layouts: HashMap<u64, niri_ipc::WindowLayout>,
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
                let is_minimized = window
                    .workspace_id
                    .and_then(|id| self.workspaces.get(&id))
                    .and_then(|workspace| workspace.name.as_deref())
                    == Some(MINIMIZED_WORKSPACE);
                let layout = self.layouts.get(&window.id).unwrap_or(&window.layout);
                NiriWindow {
                    id: window.id,
                    title,
                    app_id: window.app_id.clone().unwrap_or_default(),
                    workspace_id: window.workspace_id,
                    is_focused: window.is_focused,
                    is_minimized,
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
    let mut mirror = Mirror::default();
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
    latest: &Arc<Mutex<NiriState>>,
    orig_workspaces: &Arc<Mutex<HashMap<u64, u64>>>,
    events: &Sender<AppEvent>,
) {
    match command {
        NiriCommand::FocusWindow { id } => {
            if let Err(error) = niri::perform_action(Action::FocusWindow { id }).await {
                failed(events, "FocusWindow", error).await;
            }
        }
        NiriCommand::ToggleOverview => {
            if let Err(error) = niri::perform_action(Action::ToggleOverview {}).await {
                failed(events, "ToggleOverview", error).await;
            }
        }
        NiriCommand::MinimizeWindow { id } => {
            let window = latest
                .lock()
                .ok()
                .and_then(|state| state.windows.iter().find(|w| w.id == id).cloned());
            let Some(window) = window else {
                failed(events, "MinimizeWindow", "找不到要最小化的窗口".into()).await;
                return;
            };
            if window.is_minimized {
                return;
            }
            let Some(workspace_id) = window.workspace_id else {
                failed(events, "MinimizeWindow", "窗口没有所在工作区".into()).await;
                return;
            };
            if let Ok(mut original) = orig_workspaces.lock() {
                original.insert(id, workspace_id);
            }
            let action = Action::MoveWindowToWorkspace {
                window_id: Some(id),
                reference: WorkspaceReferenceArg::Name(MINIMIZED_WORKSPACE.into()),
                focus: false,
            };
            if let Err(error) = niri::perform_action(action).await {
                failed(events, "MinimizeWindow", error).await;
            }
        }
        NiriCommand::RestoreWindow { id } => {
            let original = orig_workspaces
                .lock()
                .ok()
                .and_then(|mut map| map.remove(&id));
            let Some(original_workspace) = original else {
                failed(
                    events,
                    "RestoreWindow",
                    "没有找到该窗口的最小化前工作区（可能重启过 niri）".into(),
                )
                .await;
                return;
            };
            let action = Action::MoveWindowToWorkspace {
                window_id: Some(id),
                reference: WorkspaceReferenceArg::Id(original_workspace),
                focus: true,
            };
            if let Err(error) = niri::perform_action(action).await {
                failed(events, "RestoreWindow", error).await;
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
        AppCommand::ToggleOverview => Some(NiriCommand::ToggleOverview),
        AppCommand::MinimizeWindow { id } => Some(NiriCommand::MinimizeWindow { id: *id }),
        AppCommand::RestoreWindow { id } => Some(NiriCommand::RestoreWindow { id: *id }),
        _ => None,
    }
}

//! AppRegistry：后台扫描 XDG `.desktop` 文件并转发给开始菜单；启动应用也在这里做。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_channel::Sender;
use tokio::process::Command;
use tracing::{info, warn};

use crate::core::state::AppEntry;
use crate::protocol::AppEvent;

pub fn spawn(events: Sender<AppEvent>) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(30));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last: Option<Vec<AppEntry>> = None;
        loop {
            ticker.tick().await;
            let apps = match tokio::task::spawn_blocking(scan_apps).await {
                Ok(apps) => apps,
                Err(error) => {
                    warn!(%error, "扫描 .desktop 任务失败");
                    continue;
                }
            };
            if last.as_ref() != Some(&apps) {
                info!(count = apps.len(), "扫描到桌面应用");
                last = Some(apps.clone());
                if events.send(AppEvent::AppsUpdated(apps)).await.is_err() {
                    break;
                }
            }
        }
    });
}

pub async fn launch(desktop_id: &str) -> Result<(), String> {
    let desktop_id = desktop_id.to_string();
    let id_for_scan = desktop_id.clone();
    let apps = tokio::task::spawn_blocking(move || scan_apps())
        .await
        .map_err(|error| format!("扫描应用任务失败：{error}"))?;
    let app = apps
        .into_iter()
        .find(|app| app.desktop_id == id_for_scan)
        .ok_or_else(|| format!("找不到应用 {desktop_id}"))?;
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg(format!("exec {}", app.exec))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match command.spawn() {
        Ok(child) => {
            info!(desktop_id = %desktop_id, pid = child.id(), "已启动桌面应用");
            Ok(())
        }
        Err(error) => Err(format!("启动 {desktop_id} 失败：{error}")),
    }
}

pub fn scan_apps() -> Vec<AppEntry> {
    let mut dirs = Vec::new();
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
        dirs.push(PathBuf::from(data_home).join("applications"));
    } else if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share/applications"));
    }
    let data_dirs =
        std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    for dir in data_dirs.split(':') {
        if !dir.is_empty() {
            dirs.push(PathBuf::from(dir).join("applications"));
        }
    }

    let mut found: HashMap<String, AppEntry> = HashMap::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("desktop") {
                continue;
            }
            let Some(desktop_id) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if found.contains_key(desktop_id) {
                continue;
            }
            if let Some(app) = parse_desktop(&path, desktop_id) {
                found.insert(desktop_id.to_string(), app);
            }
        }
    }
    let mut apps = found.into_values().collect::<Vec<_>>();
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    apps
}

fn parse_desktop(path: &Path, desktop_id: &str) -> Option<AppEntry> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut in_main = false;
    let mut name: Option<String> = None;
    let mut exec: Option<String> = None;
    let mut app_type: Option<String> = None;
    let mut no_display = false;
    let mut hidden = false;
    let mut terminal = false;
    let mut icon: Option<String> = None;
    let mut startup_wm_class: Option<String> = None;

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "Name" if name.is_none() => name = Some(value.trim().to_string()),
            "Exec" if exec.is_none() => exec = Some(value.trim().to_string()),
            "Type" => app_type = Some(value.trim().to_string()),
            "NoDisplay" => no_display = value.trim() == "true",
            "Hidden" => hidden = value.trim() == "true",
            "Terminal" => terminal = value.trim() == "true",
            "Icon" if icon.is_none() => {
                icon = Some(value.trim().to_string()).filter(|icon| !icon.is_empty());
            }
            "StartupWMClass" if startup_wm_class.is_none() => {
                startup_wm_class = Some(value.trim().to_string()).filter(|class| !class.is_empty());
            }
            _ => {}
        }
    }

    if app_type.as_deref() != Some("Application") || no_display || hidden || terminal {
        return None;
    }
    let name = name.filter(|name| !name.is_empty())?;
    let exec = sanitize_exec(&exec?);
    if exec.is_empty() {
        return None;
    }
    Some(AppEntry {
        desktop_id: desktop_id.to_string(),
        name,
        exec,
        icon,
        startup_wm_class,
    })
}

fn sanitize_exec(exec: &str) -> String {
    let mut result = exec.to_string();
    for code in [
        "%U", "%u", "%F", "%f", "%i", "%c", "%k", "%d", "%D", "%n", "%N", "%v", "%m",
    ] {
        result = result.replace(code, " ");
    }
    result.split_whitespace().collect::<Vec<_>>().join(" ")
}

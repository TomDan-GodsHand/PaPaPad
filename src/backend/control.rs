//! PaPaPad 本地控制通道（Unix socket）：让独立的设置应用通知运行中的 PaPaPad。
//!
//! 只接受本用户 runtime 目录下的短文本行命令：
//! - `reload-config`：重读 config.toml，并实时应用「主题」「模式策略」两项；
//!   其他结构项（Dock 位置 / 顶栏高度 / VKBD / 空闲时间等）在下一次重启 PaPaPad 时生效。
//! - `lock`：立即启动自研锁屏。

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;

use tokio::sync::mpsc::Sender;
use tracing::{info, warn};

use crate::core::config::{Config, config_path};
use crate::protocol::AppCommand;

pub fn socket_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("papapad-control.sock")
}

pub fn spawn(command_tx: Sender<AppCommand>) {
    let _ = std::thread::Builder::new()
        .name("papapad-control".into())
        .spawn(move || {
            let path = socket_path();
            let _ = std::fs::remove_file(&path);
            let listener = match UnixListener::bind(&path) {
                Ok(listener) => listener,
                Err(error) => {
                    warn!(%error, path = %path.display(), "控制 socket 监听失败");
                    return;
                }
            };
            info!(path = %path.display(), "PaPaPad 控制 socket 已监听");
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    continue;
                };
                let mut line = String::new();
                let mut reader = match stream.try_clone() {
                    Ok(clone) => BufReader::new(clone),
                    Err(_) => continue,
                };
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let command = line.trim();
                let reply = match command {
                    "reload-config" => match Config::load_from(&config_path()) {
                        Ok(config) => {
                            let _ = command_tx.try_send(AppCommand::SetThemeScheme(
                                config.theme.scheme,
                            ));
                            let _ = command_tx.try_send(AppCommand::SetModePolicy(
                                config.mode.policy,
                            ));
                            let _ = command_tx.try_send(AppCommand::SetStartMenuLayout(
                                config.dock.start_menu_layout,
                            ));
                            let _ = command_tx.try_send(AppCommand::SetSurfaceMaterial(
                                config.theme.material,
                            ));
                            let _ = command_tx.try_send(AppCommand::SetAccentColor(
                                config.theme.accent.clone(),
                            ));
                            let _ = command_tx.try_send(AppCommand::SetShowBatteryPercentage(
                                config.topbar.show_battery_percentage,
                            ));
                            let _ = command_tx.try_send(AppCommand::SetTrayHiddenIds(
                                config.topbar.tray_hidden_ids.clone(),
                            ));
                            let _ = command_tx.try_send(AppCommand::SetClockFormat(
                                config.topbar.clock_format.clone(),
                            ));
                            info!(
                                "控制通道 reload-config：主题/模式即时应用，其余设置待 PaPaPad 重启生效"
                            );
                            "ok: theme+mode applied live; other settings apply after PaPaPad restart\n"
                        }
                        Err(error) => {
                            warn!(%error, "控制通道重载配置失败");
                            "error: invalid config\n"
                        }
                    },
                    "lock" => {
                        let _ = command_tx.try_send(AppCommand::LockSession);
                        "ok: lock requested\n"
                    }
                    _ => "error: unknown command\n",
                };
                let _ = stream.write_all(reply.as_bytes());
                let _ = stream.flush();
            }
        });
}

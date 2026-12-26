//! PaPaPad 本地控制通道（Unix socket）：让独立的设置应用通知运行中的 PaPaPad。
//!
//! 只接受本用户 runtime 目录下的短文本行命令：
//! - `reload-config`：重读 config.toml，并实时应用「主题」「模式策略」两项；
//!   其他结构项（Dock 位置 / 顶栏高度 / VKBD / 空闲时间等）在下一次重启 PaPaPad 时生效。
//! - `lock`：立即启动自研锁屏。
//! - `vkbd-auth-show` / `vkbd-auth-hide`：Polkit 验证弹窗在平板模式需要/结束文本输入时，
//!   显式请求显示/隐藏 wvkbd（认证代理进程使用；不依赖 fcitx 焦点桥）。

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
                            let _ = command_tx
                                .try_send(AppCommand::ApplyConfig(Box::new(config)));
                            info!("控制通道 reload-config：已下发全量配置热生效");
                            "ok: config applied live\n"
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
                    "vkbd-auth-show" => {
                        let _ = command_tx.try_send(AppCommand::SetAuthKeyboardVisible(true));
                        "ok: auth keyboard show requested\n"
                    }
                    "vkbd-auth-hide" => {
                        let _ = command_tx.try_send(AppCommand::SetAuthKeyboardVisible(false));
                        "ok: auth keyboard hide requested\n"
                    }
                    _ => "error: unknown command\n",
                };
                let _ = stream.write_all(reply.as_bytes());
                let _ = stream.flush();
            }
        });
}

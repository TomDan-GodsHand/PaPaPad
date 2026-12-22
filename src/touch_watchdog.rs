//! 原生 Rust 触屏看门狗（`papapad --touch-watchdog`）。
//!
//! 专为 Surface Pro 7+ 的 `ithc` + `iptsd` 设计：
//! 1. 低开销监听 `IPTSD Virtual Touchscreen` 的 evdev 状态；
//! 2. 若 `BTN_TOUCH` 持续卡在按下状态（`1`）且超过 1.2 秒无任何触屏事件，
//!    自动重启当前活跃的 `iptsd@*.service` 以释放幽灵触点；
//! 3. 若触屏虚拟设备丢失超过 4 秒，自动触发 `udevadm trigger --action=add --subsystem-match=hidraw`。

use std::os::fd::AsRawFd;
use std::process::Command;
use std::time::{Duration, Instant};

use evdev::{AbsoluteAxisCode, Device, EventSummary, KeyCode};
use tracing::{info, warn};

const STUCK_DURATION: Duration = Duration::from_millis(1200);
const MISSING_DURATION: Duration = Duration::from_secs(4);
const RESTART_COOLDOWN: Duration = Duration::from_secs(8);
const UDEV_COOLDOWN: Duration = Duration::from_secs(10);

pub fn run() -> i32 {
    info!("papapad-touch-watchdog (Rust) 已启动");
    let mut last_restart: Option<Instant> = None;
    let mut last_udev: Option<Instant> = None;
    let mut missing_since: Option<Instant> = None;

    loop {
        let Some((path, mut device)) = find_touchscreen() else {
            let now = Instant::now();
            match missing_since {
                None => missing_since = Some(now),
                Some(since) if now.duration_since(since) >= MISSING_DURATION => {
                    let cooled = last_udev
                        .map(|t| now.duration_since(t) >= UDEV_COOLDOWN)
                        .unwrap_or(true);
                    if cooled {
                        warn!("未找到 IPTSD Virtual Touchscreen，触发 hidraw udev add");
                        trigger_udev_hidraw();
                        last_udev = Some(now);
                    }
                }
                _ => {}
            }
            std::thread::sleep(Duration::from_secs(1));
            continue;
        };

        missing_since = None;
        info!(path = %path.display(), "正在监听 IPTSD Virtual Touchscreen");
        let mut last_event = Instant::now();
        let mut last_btn_touch: Option<i32> = None;
        let mut last_tracking_id: Option<i32> = None;
        let mut events_in_touch: u64 = 0;

        loop {
            let mut poll_fd = libc::pollfd {
                fd: device.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut poll_fd, 1, 500) };
            if ready < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                info!(%error, "poll 触屏失败，准备重新扫描");
                break;
            }
            if ready > 0 {
                match device.fetch_events() {
                    Ok(events) => {
                        let mut saw = false;
                        for ev in events {
                            saw = true;
                            match ev.destructure() {
                                EventSummary::Key(_, KeyCode::BTN_TOUCH, val) => {
                                    last_btn_touch = Some(val);
                                    if val == 1 {
                                        events_in_touch = 0;
                                    }
                                }
                                EventSummary::AbsoluteAxis(
                                    _,
                                    AbsoluteAxisCode::ABS_MT_TRACKING_ID,
                                    val,
                                ) => {
                                    last_tracking_id = Some(val);
                                }
                                _ => {}
                            }
                            events_in_touch = events_in_touch.saturating_add(1);
                        }
                        if saw {
                            last_event = Instant::now();
                        }
                    }
                    Err(error) => {
                        info!(%error, "触屏设备已断开，准备重新扫描");
                        break;
                    }
                }
                continue;
            }

            let pressed = match device.get_key_state() {
                Ok(keys) => keys.contains(KeyCode::BTN_TOUCH),
                Err(error) => {
                    info!(%error, "读取 BTN_TOUCH 状态失败，准备重新扫描");
                    break;
                }
            };

            if pressed && last_event.elapsed() >= STUCK_DURATION {
                let cooled = last_restart
                    .map(|t| t.elapsed() >= RESTART_COOLDOWN)
                    .unwrap_or(true);
                if cooled {
                    last_restart = Some(Instant::now());
                    warn!(
                        last_btn_touch = ?last_btn_touch,
                        last_tracking_id = ?last_tracking_id,
                        events_in_touch,
                        elapsed_ms = last_event.elapsed().as_millis() as u64,
                        "BTN_TOUCH 持续为 1 且无新事件，准备重启 iptsd"
                    );
                    restart_iptsd();
                    break;
                }
                last_event = Instant::now();
            }
        }

        drop(device);
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn find_touchscreen() -> Option<(std::path::PathBuf, Device)> {
    for (path, device) in evdev::enumerate() {
        let Some(name) = device.name() else {
            continue;
        };
        if name.contains("IPTSD Virtual Touchscreen") {
            return Some((path, device));
        }
    }
    None
}

fn find_iptsd_unit() -> Option<String> {
    if let Ok(output) = Command::new("/usr/bin/systemctl")
        .args([
            "list-units",
            "--type=service",
            "--state=active",
            "--plain",
            "--no-legend",
            "iptsd@*.service",
        ])
        .output()
    {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if let Some(unit) = parse_active_iptsd_unit(&stdout) {
                return Some(unit);
            }
        }
    }

    let find = Command::new("/usr/bin/iptsd-find-hidraw").output().ok()?;
    let dev = String::from_utf8_lossy(&find.stdout).trim().to_string();
    if dev.is_empty() {
        return None;
    }
    let esc = Command::new("/usr/bin/systemd-escape")
        .args(["-p", &dev])
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&esc.stdout).trim().to_string();
    (!name.is_empty()).then(|| format!("iptsd@{name}.service"))
}

fn parse_active_iptsd_unit(stdout: &str) -> Option<String> {
    stdout.lines().find_map(|line| {
        let unit = line.split_whitespace().next()?;
        if unit.starts_with("iptsd@") && unit.ends_with(".service") {
            Some(unit.to_string())
        } else {
            None
        }
    })
}

fn restart_iptsd() {
    let Some(unit) = find_iptsd_unit() else {
        warn!("未找到活跃的 iptsd@*.service，回退触发 hidraw udev add");
        trigger_udev_hidraw();
        return;
    };
    warn!(unit = %unit, "检测到 BTN_TOUCH 卡死，正在重启 iptsd");
    match Command::new("/usr/bin/systemctl")
        .args(["restart", &unit])
        .output()
    {
        Ok(output) if output.status.success() => {
            info!(unit = %unit, "iptsd 重启完成");
        }
        Ok(output) => {
            warn!(
                unit = %unit,
                status = %output.status,
                stderr = %String::from_utf8_lossy(&output.stderr).trim(),
                "重启 iptsd 返回异常"
            );
        }
        Err(error) => {
            warn!(unit = %unit, %error, "执行 systemctl restart 失败");
        }
    }
}

fn trigger_udev_hidraw() {
    if let Err(error) = Command::new("/usr/bin/udevadm")
        .args(["trigger", "--action=add", "--subsystem-match=hidraw"])
        .output()
    {
        warn!(%error, "执行 udevadm trigger 失败");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_active_iptsd_unit_extracts_service_name() {
        let sample = "iptsd@dev-hidraw1.service loaded active running Intel Precise Touch & Stylus Daemon\n";
        assert_eq!(
            parse_active_iptsd_unit(sample),
            Some("iptsd@dev-hidraw1.service".to_string())
        );
        assert_eq!(parse_active_iptsd_unit(""), None);
        assert_eq!(
            parse_active_iptsd_unit("other.service loaded active running Other\n"),
            None
        );
    }
}

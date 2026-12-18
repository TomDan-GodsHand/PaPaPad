//! 触屏手势引擎（最简原型）：直接读取 IPTSD Virtual Touchscreen 的 evdev 多指事件。
//!
//! - 五指向内捏合：活动触点 >= 5 且 1.5 秒内平均离散度缩小到初始的 72% 以下 → FiveFingerPinch
//! - 单指从屏幕底边向内（上）滑动 ≥ 10% 高度 → DockEdgeSwipe（由 UI 仅 Tablet 时呼出 Dock）
//!
//! 坐标使用设备原始坐标；EdgeSwipe 的 y 方向按当前触屏（landscape/normal）假设“屏幕底部 = y 最大值”。

use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use async_channel::Sender;
use evdev::{AbsoluteAxisCode as Abs, Device, EventSummary, SynchronizationCode};
use tracing::{info, warn};

use crate::protocol::AppEvent;

pub fn spawn(events: Sender<AppEvent>) {
    let _ = std::thread::Builder::new()
        .name("papapad-gesture".into())
        .spawn(move || {
            loop {
                if let Err(error) = run(&events) {
                    warn!(%error, "触屏手势设备读取结束，2 秒后重试");
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
        });
}

#[derive(Default)]
struct Pinch {
    active: bool,
    start: Option<Instant>,
    initial_spread: f64,
    triggered: bool,
}

struct EdgeSwipe {
    origin: Option<(i32, i32, Instant)>,
    top_origin: Option<(i32, i32, Instant)>,
}

fn find_touchscreen() -> Result<Device, String> {
    for (path, device) in evdev::enumerate() {
        let Some(name) = device.name() else {
            continue;
        };
        if !name.contains("Touchscreen") && !name.contains("IPTSD") {
            continue;
        }
        let has_mt = device
            .supported_absolute_axes()
            .map(|axes| {
                axes.contains(Abs::ABS_MT_POSITION_X) && axes.contains(Abs::ABS_MT_POSITION_Y)
            })
            .unwrap_or(false);
        if has_mt {
            info!(%name, path = %path.display(), "手势引擎找到触屏设备");
            return Ok(device);
        }
    }
    Err("未找到支持 MT 的 Virtual Touchscreen 设备".into())
}

fn run(events: &Sender<AppEvent>) -> Result<(), String> {
    let mut device = find_touchscreen()?;
    let mut y_min = 0i32;
    let mut y_max = 1000i32;
    let mut x_min = 0i32;
    let mut x_max = 1000i32;
    if let Ok(iter) = device.get_absinfo() {
        for (axis, abs) in iter {
            if axis == Abs::ABS_MT_POSITION_Y {
                y_min = abs.minimum();
                y_max = abs.maximum();
            } else if axis == Abs::ABS_MT_POSITION_X {
                x_min = abs.minimum();
                x_max = abs.maximum();
            }
        }
    }
    let y_range = (y_max - y_min).max(1) as f64;
    let x_mid = (i64::from(x_min) + i64::from(x_max)) as f64 / 2.0;
    info!(y_min, y_max, x_min, x_max, "触屏手势引擎已启动");

    let mut slots: HashMap<i32, (i32, i32)> = HashMap::new();
    let mut current_slot = 0i32;
    let mut pinch = Pinch::default();
    let mut edge = EdgeSwipe {
        origin: None,
        top_origin: None,
    };

    loop {
        let mut poll_fd = libc::pollfd {
            fd: device.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut poll_fd, 1, 200) };
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("poll 触屏失败：{error}"));
        }
        if ready == 0 {
            continue;
        }

        let fetched = device
            .fetch_events()
            .map_err(|error| format!("读取触屏事件失败：{error}"))?;
        for input_event in fetched {
            match input_event.destructure() {
                EventSummary::AbsoluteAxis(_, axis, value) => match axis {
                    Abs::ABS_MT_SLOT => current_slot = value,
                    Abs::ABS_MT_TRACKING_ID => {
                        if value < 0 {
                            slots.remove(&current_slot);
                        } else {
                            slots.entry(current_slot).or_insert((0, 0));
                        }
                    }
                    Abs::ABS_MT_POSITION_X => {
                        slots.entry(current_slot).or_insert((0, 0)).0 = value;
                    }
                    Abs::ABS_MT_POSITION_Y => {
                        slots.entry(current_slot).or_insert((0, 0)).1 = value;
                    }
                    _ => {}
                },
                EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) => {
                    evaluate(
                        &slots, y_min, y_max, y_range, x_mid, events, &mut pinch, &mut edge,
                    );
                }
                _ => {}
            }
        }
    }
}

fn evaluate(
    slots: &HashMap<i32, (i32, i32)>,
    y_min: i32,
    y_max: i32,
    y_range: f64,
    x_mid: f64,
    events: &Sender<AppEvent>,
    pinch: &mut Pinch,
    edge: &mut EdgeSwipe,
) {
    let points = slots
        .values()
        .map(|&(x, y)| (f64::from(x), f64::from(y)))
        .collect::<Vec<_>>();
    let count = points.len();
    let now = Instant::now();

    // ── 四指或五指向内捏合 ────────────────────────────────────────
    // Surface 触屏上 5 指常被固件/手掌抑制吃掉一两个触点；4 指也能可靠触发 Overview。
    if count >= 4 {
        let cx = points.iter().map(|p| p.0).sum::<f64>() / count as f64;
        let cy = points.iter().map(|p| p.1).sum::<f64>() / count as f64;
        let spread = points
            .iter()
            .map(|p| ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt())
            .sum::<f64>()
            / count as f64;
        if !pinch.active {
            pinch.active = true;
            pinch.start = Some(now);
            pinch.initial_spread = spread;
            pinch.triggered = false;
            info!(count, spread, "检测到多指捏合候选开始");
        } else if !pinch.triggered {
            if let Some(start) = pinch.start {
                if now.duration_since(start) < Duration::from_millis(2500)
                    && pinch.initial_spread > 30.0
                    && spread < pinch.initial_spread * 0.80
                {
                    pinch.triggered = true;
                    info!(
                        count,
                        initial_spread = pinch.initial_spread,
                        spread,
                        "检测到多指向内捏合 → ToggleOverview"
                    );
                    let _ = events.try_send(AppEvent::FiveFingerPinch);
                }
            }
        }
    } else {
        pinch.active = false;
        pinch.triggered = false;
        pinch.start = None;
    }

    // ── 单指边缘手势：顶边下滑 → 下拉面板；底边内滑 → 呼出 Tablet Dock ─────
    if count == 1 {
        let (x, y) = points[0];
        let top_threshold = y_min as f64 + y_range * 0.06;
        let bottom_threshold = y_max as f64 - y_range * 0.06;
        if let Some((_, start_y, start_time)) = edge.top_origin {
            edge.origin = None;
            if now.duration_since(start_time) < Duration::from_millis(800) {
                if f64::from(y) >= f64::from(start_y) + y_range * 0.10 {
                    let left = f64::from(x) < x_mid;
                    info!(left, "检测到顶边向下滑动 → TopEdgeSwipe");
                    let _ = events.try_send(AppEvent::TopEdgeSwipe { left });
                    edge.top_origin = None;
                }
            } else {
                edge.top_origin = None;
            }
        } else if let Some((_, start_y, start_time)) = edge.origin {
            edge.top_origin = None;
            if now.duration_since(start_time) < Duration::from_millis(800) {
                if f64::from(y) <= f64::from(start_y) - y_range * 0.10 {
                    info!("检测到底边向内滑动 → DockEdgeSwipe");
                    let _ = events.try_send(AppEvent::DockEdgeSwipe);
                    edge.origin = None;
                }
            } else {
                edge.origin = None;
            }
        } else if f64::from(y) <= top_threshold {
            edge.top_origin = Some((x.round() as i32, y.round() as i32, now));
        } else if f64::from(y) >= bottom_threshold {
            edge.origin = Some((x.round() as i32, y.round() as i32, now));
        }
    } else {
        edge.origin = None;
        edge.top_origin = None;
    }

    let _ = (y_max, y_min, x_mid);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_finger_inward_pinch_triggers() {
        let (tx, rx) = async_channel::unbounded();
        let mut pinch = Pinch::default();
        let mut edge = EdgeSwipe {
            origin: None,
            top_origin: None,
        };
        let mut slots = HashMap::new();
        let initial = [(-200, 0), (200, 0), (0, -200), (0, 200), (0, 0)];
        for (slot, point) in initial.iter().enumerate() {
            slots.insert(slot as i32, *point);
        }
        evaluate(&slots, 0, 7200, 7200.0, 0.0, &tx, &mut pinch, &mut edge);
        assert!(rx.try_recv().is_err());

        for (slot, (x, y)) in initial.iter().enumerate() {
            slots.insert(slot as i32, (x / 2, y / 2));
        }
        evaluate(&slots, 0, 7200, 7200.0, 0.0, &tx, &mut pinch, &mut edge);
        assert!(matches!(rx.try_recv(), Ok(AppEvent::FiveFingerPinch)));
        assert!(pinch.triggered);
    }

    #[test]
    fn bottom_edge_up_swipe_triggers() {
        let (tx, rx) = async_channel::unbounded();
        let mut pinch = Pinch::default();
        let mut edge = EdgeSwipe {
            origin: None,
            top_origin: None,
        };
        let mut slots = HashMap::new();
        slots.insert(0, (1000, 7000));
        evaluate(&slots, 0, 7200, 7200.0, 0.0, &tx, &mut pinch, &mut edge);
        slots.insert(0, (1000, 6000));
        evaluate(&slots, 0, 7200, 7200.0, 0.0, &tx, &mut pinch, &mut edge);
        assert!(matches!(rx.try_recv(), Ok(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn four_finger_inward_pinch_triggers() {
        let (tx, rx) = async_channel::unbounded();
        let mut pinch = Pinch::default();
        let mut edge = EdgeSwipe {
            origin: None,
            top_origin: None,
        };
        let mut slots = HashMap::new();
        let initial = [(-200, 0), (200, 0), (0, -200), (0, 200)];
        for (slot, point) in initial.iter().enumerate() {
            slots.insert(slot as i32, *point);
        }
        evaluate(&slots, 0, 7200, 7200.0, 0.0, &tx, &mut pinch, &mut edge);
        for (slot, (x, y)) in initial.iter().enumerate() {
            slots.insert(slot as i32, (x * 7 / 10, y * 7 / 10));
        }
        evaluate(&slots, 0, 7200, 7200.0, 0.0, &tx, &mut pinch, &mut edge);
        assert!(matches!(rx.try_recv(), Ok(AppEvent::FiveFingerPinch)));
    }

    #[test]
    fn top_edge_down_swipe_reports_left_side() {
        let (tx, rx) = async_channel::unbounded();
        let mut pinch = Pinch::default();
        let mut edge = EdgeSwipe {
            origin: None,
            top_origin: None,
        };
        let mut slots = HashMap::new();
        slots.insert(0, (1000, 200));
        evaluate(&slots, 0, 7200, 7200.0, 2000.0, &tx, &mut pinch, &mut edge);
        slots.insert(0, (1000, 1100));
        evaluate(&slots, 0, 7200, 7200.0, 2000.0, &tx, &mut pinch, &mut edge);
        match rx.try_recv() {
            Ok(AppEvent::TopEdgeSwipe { left }) => assert!(left),
            other => panic!("expected TopEdgeSwipe, got {other:?}"),
        }
    }
}

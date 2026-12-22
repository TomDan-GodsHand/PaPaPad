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
use evdev::{AbsoluteAxisCode as Abs, Device, EventSummary, KeyCode, SynchronizationCode};
use tracing::{info, warn};

use crate::core::config::DockPosition;
use crate::protocol::AppEvent;

/// 顶边下拉移动超过 0.5% 屏高就开始跟手露出（约 5px / 1042px）。
const TOP_DRAG_START_THRESHOLD: f64 = 0.005;
/// 松手时只要还在下拉位置（≥1% 屏高，约 10px）且中途没有回拖超过 2% 屏高 → 快速展开。
const TOP_DRAG_OPEN_THRESHOLD: f64 = 0.01;
/// 下拉过程中从最高点往回（上）拖超过 2% 屏高 → 视为拖回取消，松手不打开；再创新高才重新武装。
const TOP_DRAG_REVERSED_DROP: f64 = 0.02;

pub fn spawn(
    events: Sender<AppEvent>,
    config_rx: tokio::sync::watch::Receiver<crate::core::config::Config>,
) {
    let _ = std::thread::Builder::new()
        .name("papapad-gesture".into())
        .spawn(move || {
            loop {
                if let Err(error) = run(&events, &config_rx) {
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
    top_drag: Option<TopDrag>,
}

struct TopDrag {
    left: bool,
    start_y: i32,
    last_progress: f64,
    max_progress: f64,
    reversed: bool,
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

fn run(
    events: &Sender<AppEvent>,
    config_rx: &tokio::sync::watch::Receiver<crate::core::config::Config>,
) -> Result<(), String> {
    let dock_position = config_rx.borrow().dock.position;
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
    let x_range = (x_max - x_min).max(1) as f64;
    let x_mid = (i64::from(x_min) + i64::from(x_max)) as f64 / 2.0;
    info!(y_min, y_max, x_min, x_max, ?dock_position, "触屏手势引擎已启动");

    let mut slots: HashMap<i32, (i32, i32)> = HashMap::new();
    let mut current_slot = 0i32;
    let mut last_touch_event = Instant::now();
    let mut pinch = Pinch::default();
    let mut edge = EdgeSwipe {
        origin: None,
        top_origin: None,
        top_drag: None,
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
            if let Some(drag) = edge.top_drag.as_ref() {
                if last_touch_event.elapsed() >= Duration::from_millis(450) {
                    let open = !drag.reversed && drag.last_progress >= TOP_DRAG_OPEN_THRESHOLD;
                    let left = drag.left;
                    edge.top_drag = None;
                    edge.origin = None;
                    edge.top_origin = None;
                    slots.clear();
                    warn!(open, left, "顶边拖拽超时自动收尾（疑似漏收抬手事件）");
                    let _ = events.try_send(AppEvent::TopEdgeDragEnd { open, left });
                }
            } else if !slots.is_empty() && last_touch_event.elapsed() >= Duration::from_millis(2000)
            {
                warn!(stale_slots = slots.len(), "触屏空闲超时，清理残留触点槽位");
                slots.clear();
                pinch = Pinch::default();
                edge.origin = None;
                edge.top_origin = None;
            }
            continue;
        }

        let fetched = device
            .fetch_events()
            .map_err(|error| format!("读取触屏事件失败：{error}"))?;
        let mut saw_event = false;
        for input_event in fetched {
            saw_event = true;
            match input_event.destructure() {
                EventSummary::Key(_, KeyCode::BTN_TOUCH, 0) => {
                    slots.clear();
                }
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
                EventSummary::Synchronization(_, SynchronizationCode::SYN_DROPPED, _) => {
                    warn!("触屏收到 SYN_DROPPED，重置所有触点与手势状态");
                    slots.clear();
                    pinch = Pinch::default();
                    edge.origin = None;
                    edge.top_origin = None;
                    if let Some(drag) = edge.top_drag.take() {
                        let _ = events.try_send(AppEvent::TopEdgeDragEnd {
                            open: false,
                            left: drag.left,
                        });
                    }
                }
                EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) => {
                    let cur_dock_pos = config_rx.borrow().dock.position;
                    evaluate(
                        &slots,
                        x_min,
                        x_max,
                        x_range,
                        y_min,
                        y_max,
                        y_range,
                        x_mid,
                        cur_dock_pos,
                        events,
                        &mut pinch,
                        &mut edge,
                    );
                }
                _ => {}
            }
        }
        if saw_event {
            last_touch_event = Instant::now();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate(
    slots: &HashMap<i32, (i32, i32)>,
    x_min: i32,
    x_max: i32,
    x_range: f64,
    y_min: i32,
    y_max: i32,
    y_range: f64,
    x_mid: f64,
    dock_position: DockPosition,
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

    // ── 单指边缘手势：按 dock_position 从对应边缘向内滑 → DockEdgeSwipe；顶边左右侧下拉 → 中心面板 ──
    let top_threshold = y_min as f64 + y_range * 0.06;
    let bottom_threshold = y_max as f64 - y_range * 0.06;
    let left_threshold = x_min as f64 + x_range * 0.06;
    let right_threshold = x_max as f64 - x_range * 0.06;
    let top_center_min = x_min as f64 + x_range * 0.30;
    let top_center_max = x_max as f64 - x_range * 0.30;
    if count == 0 {
        edge.origin = None;
        edge.top_origin = None;
        if let Some(drag) = edge.top_drag.take() {
            let open = !drag.reversed && drag.last_progress >= TOP_DRAG_OPEN_THRESHOLD;
            info!(
                open,
                left = drag.left,
                reversed = drag.reversed,
                last_progress = drag.last_progress,
                max_progress = drag.max_progress,
                "顶边拖拽松手"
            );
            let _ = events.try_send(AppEvent::TopEdgeDragEnd {
                open,
                left: drag.left,
            });
        }
    } else if count == 1 {
        let (x, y) = points[0];
        if let Some(mut drag) = edge.top_drag.take() {
            let progress = ((f64::from(y) - f64::from(drag.start_y)) / y_range).clamp(0.0, 1.0);
            drag.last_progress = progress;
            if progress > drag.max_progress {
                drag.max_progress = progress;
                drag.reversed = false;
            } else if drag.max_progress - progress >= TOP_DRAG_REVERSED_DROP {
                drag.reversed = true;
            }
            let _ = events.try_send(AppEvent::TopEdgeDrag {
                progress,
                left: drag.left,
            });
            edge.top_drag = Some(drag);
            edge.origin = None;
            edge.top_origin = None;
        } else if let Some((start_x, start_y, start_time)) = edge.top_origin {
            let dy = f64::from(y) - f64::from(start_y);
            if dy > y_range * TOP_DRAG_START_THRESHOLD {
                let left = f64::from(start_x) < x_mid;
                let progress = (dy / y_range).clamp(0.0, 1.0);
                info!(left, progress, "顶边拖拽开始 → TopEdgeDrag");
                let _ = events.try_send(AppEvent::TopEdgeDrag { progress, left });
                edge.top_drag = Some(TopDrag {
                    left,
                    start_y,
                    last_progress: progress,
                    max_progress: progress,
                    reversed: false,
                });
                edge.top_origin = None;
                edge.origin = None;
            } else if now.duration_since(start_time) > Duration::from_millis(1200)
                || dy < -y_range * 0.03
            {
                edge.top_origin = None;
            }
        } else if let Some((start_x, start_y, start_time)) = edge.origin {
            edge.top_origin = None;
            if now.duration_since(start_time) < Duration::from_millis(800) {
                let triggered = match dock_position {
                    DockPosition::Bottom => f64::from(y) <= f64::from(start_y) - y_range * 0.08,
                    DockPosition::Top => f64::from(y) >= f64::from(start_y) + y_range * 0.08,
                    DockPosition::Left => f64::from(x) >= f64::from(start_x) + x_range * 0.08,
                    DockPosition::Right => f64::from(x) <= f64::from(start_x) - x_range * 0.08,
                };
                if triggered {
                    info!(?dock_position, "检测到 Dock 边缘向内滑动 → DockEdgeSwipe");
                    let _ = events.try_send(AppEvent::DockEdgeSwipe);
                    edge.origin = None;
                }
            } else {
                edge.origin = None;
            }
        } else {
            let on_dock_edge = match dock_position {
                DockPosition::Bottom => f64::from(y) >= bottom_threshold,
                DockPosition::Top => {
                    f64::from(y) <= top_threshold
                        && f64::from(x) >= top_center_min
                        && f64::from(x) <= top_center_max
                }
                DockPosition::Left => f64::from(x) <= left_threshold,
                DockPosition::Right => f64::from(x) >= right_threshold,
            };
            if on_dock_edge {
                edge.origin = Some((x.round() as i32, y.round() as i32, now));
            } else if f64::from(y) <= top_threshold {
                edge.top_origin = Some((x.round() as i32, y.round() as i32, now));
            }
        }
    } else {
        if let Some(drag) = edge.top_drag.take() {
            let _ = events.try_send(AppEvent::TopEdgeDragEnd {
                open: false,
                left: drag.left,
            });
        }
        edge.origin = None;
        edge.top_origin = None;
    }

    let _ = (y_max, y_min, x_min, x_max, x_mid);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval_default(
        slots: &HashMap<i32, (i32, i32)>,
        x_mid: f64,
        pos: DockPosition,
        tx: &Sender<AppEvent>,
        pinch: &mut Pinch,
        edge: &mut EdgeSwipe,
    ) {
        evaluate(slots, 0, 9600, 9600.0, 0, 7200, 7200.0, x_mid, pos, tx, pinch, edge);
    }

    #[test]
    fn five_finger_inward_pinch_triggers() {
        let (tx, rx) = async_channel::unbounded();
        let mut pinch = Pinch::default();
        let mut edge = EdgeSwipe {
            origin: None,
            top_origin: None,
            top_drag: None,
        };
        let mut slots = HashMap::new();
        let initial = [(-200, 0), (200, 0), (0, -200), (0, 200), (0, 0)];
        for (slot, point) in initial.iter().enumerate() {
            slots.insert(slot as i32, *point);
        }
        eval_default(&slots, 0.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        assert!(rx.try_recv().is_err());

        for (slot, (x, y)) in initial.iter().enumerate() {
            slots.insert(slot as i32, (x / 2, y / 2));
        }
        eval_default(&slots, 0.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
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
            top_drag: None,
        };
        let mut slots = HashMap::new();
        slots.insert(0, (1000, 7000));
        eval_default(&slots, 4800.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        slots.insert(0, (1000, 6000));
        eval_default(&slots, 4800.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        assert!(matches!(rx.try_recv(), Ok(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn left_right_top_center_dock_edge_swipes_trigger() {
        // Left edge -> inward right
        let (tx, rx) = async_channel::unbounded();
        let mut pinch = Pinch::default();
        let mut edge = EdgeSwipe { origin: None, top_origin: None, top_drag: None };
        let mut slots = HashMap::new();
        slots.insert(0, (200, 3600));
        eval_default(&slots, 4800.0, DockPosition::Left, &tx, &mut pinch, &mut edge);
        slots.insert(0, (1200, 3600));
        eval_default(&slots, 4800.0, DockPosition::Left, &tx, &mut pinch, &mut edge);
        assert!(matches!(rx.try_recv(), Ok(AppEvent::DockEdgeSwipe)));

        // Right edge -> inward left
        let mut edge = EdgeSwipe { origin: None, top_origin: None, top_drag: None };
        slots.insert(0, (9400, 3600));
        eval_default(&slots, 4800.0, DockPosition::Right, &tx, &mut pinch, &mut edge);
        slots.insert(0, (8400, 3600));
        eval_default(&slots, 4800.0, DockPosition::Right, &tx, &mut pinch, &mut edge);
        assert!(matches!(rx.try_recv(), Ok(AppEvent::DockEdgeSwipe)));

        // Top center -> inward down
        let mut edge = EdgeSwipe { origin: None, top_origin: None, top_drag: None };
        slots.insert(0, (4800, 200));
        eval_default(&slots, 4800.0, DockPosition::Top, &tx, &mut pinch, &mut edge);
        slots.insert(0, (4800, 1200));
        eval_default(&slots, 4800.0, DockPosition::Top, &tx, &mut pinch, &mut edge);
        assert!(matches!(rx.try_recv(), Ok(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn four_finger_inward_pinch_triggers() {
        let (tx, rx) = async_channel::unbounded();
        let mut pinch = Pinch::default();
        let mut edge = EdgeSwipe {
            origin: None,
            top_origin: None,
            top_drag: None,
        };
        let mut slots = HashMap::new();
        let initial = [(-200, 0), (200, 0), (0, -200), (0, 200)];
        for (slot, point) in initial.iter().enumerate() {
            slots.insert(slot as i32, *point);
        }
        eval_default(&slots, 0.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        for (slot, (x, y)) in initial.iter().enumerate() {
            slots.insert(slot as i32, (x * 7 / 10, y * 7 / 10));
        }
        eval_default(&slots, 0.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        assert!(matches!(rx.try_recv(), Ok(AppEvent::FiveFingerPinch)));
    }

    #[test]
    fn top_edge_drag_reports_progress_and_release() {
        let (tx, rx) = async_channel::unbounded();
        let mut pinch = Pinch::default();
        let mut edge = EdgeSwipe {
            origin: None,
            top_origin: None,
            top_drag: None,
        };
        let mut slots = HashMap::new();
        slots.insert(0, (1000, 200));
        eval_default(&slots, 2000.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        assert!(rx.try_recv().is_err());
        slots.insert(0, (1000, 1100));
        eval_default(&slots, 2000.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        assert!(matches!(
            rx.try_recv(),
            Ok(AppEvent::TopEdgeDrag { progress, left }) if left && progress > 0.1
        ));
        // 松手：最后一帧 progress > 5.5% → open=true，left=true
        slots.clear();
        eval_default(&slots, 2000.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        assert!(matches!(
            rx.try_recv(),
            Ok(AppEvent::TopEdgeDragEnd {
                open: true,
                left: true
            })
        ));
    }

    #[test]
    fn top_edge_drag_back_cancels_open() {
        let (tx, rx) = async_channel::unbounded();
        let mut pinch = Pinch::default();
        let mut edge = EdgeSwipe {
            origin: None,
            top_origin: None,
            top_drag: None,
        };
        let mut slots = HashMap::new();
        slots.insert(0, (6000, 200));
        eval_default(&slots, 4800.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        slots.insert(0, (6000, 1300));
        eval_default(&slots, 4800.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        assert!(matches!(rx.try_recv(), Ok(AppEvent::TopEdgeDrag { .. })));
        // 不松手拖回起点附近
        slots.insert(0, (6000, 250));
        eval_default(&slots, 4800.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        assert!(matches!(
            rx.try_recv(),
            Ok(AppEvent::TopEdgeDrag { progress, left: false }) if progress < 0.01
        ));
        slots.clear();
        eval_default(&slots, 4800.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        assert!(matches!(
            rx.try_recv(),
            Ok(AppEvent::TopEdgeDragEnd {
                open: false,
                left: false
            })
        ));
    }

    #[test]
    fn top_edge_drag_back_above_threshold_still_cancels() {
        let (tx, rx) = async_channel::unbounded();
        let mut pinch = Pinch::default();
        let mut edge = EdgeSwipe {
            origin: None,
            top_origin: None,
            top_drag: None,
        };
        let mut slots = HashMap::new();
        slots.insert(0, (1000, 200));
        eval_default(&slots, 2000.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        slots.insert(0, (1000, 1300));
        eval_default(&slots, 2000.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        assert!(matches!(
            rx.try_recv(),
            Ok(AppEvent::TopEdgeDrag { progress, left: true }) if progress > 0.1
        ));
        // 回拖到 900：剩余 progress 仍 >1% 阈值，但比最高点回落 >2% → 必须取消打开。
        slots.insert(0, (1000, 900));
        eval_default(&slots, 2000.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        let _ = rx.try_recv();
        slots.clear();
        eval_default(&slots, 2000.0, DockPosition::Bottom, &tx, &mut pinch, &mut edge);
        assert!(matches!(
            rx.try_recv(),
            Ok(AppEvent::TopEdgeDragEnd {
                open: false,
                left: true
            })
        ));
    }
}

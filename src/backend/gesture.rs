//! 触屏手势引擎：直接读取 IPTSD Virtual Touchscreen 的 evdev 多指事件（非抢占只读，严禁 EVIOCGRAB）。
//!
//! - 四指或五指向内捏合：活动触点 >= 4 且 2.5 秒内平均离散度缩小到初始的 80% 以下 → FiveFingerPinch
//! - 单指底边横滑（Tablet）：达标后等待全部手指抬起（count == 0）再发出 TouchNavigation
//! - 单指从 Dock 停靠边缘的 8% 触发带向内滑动 ≥ 3% → DockEdgeSwipe（由 UI 仅 Tablet 时呼出 Dock）
//! - 单指顶边下拉：TopEdgeDrag / TopEdgeDragEnd
//!
//! 所有边缘与方向手势都会根据 `OrientationEngine` 广播的 `ScreenOrientation` 归一化到逻辑坐标 `[0.0, 1.0]`；
//! 四/五指捏合的离散度比值与旋转无关，保持在原始坐标空间计算。

use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use async_channel::Sender;
use evdev::{AbsoluteAxisCode as Abs, Device, EventSummary, KeyCode, SynchronizationCode};
use tracing::{info, warn};

use crate::core::config::{Config, DockPosition, GesturesConfig};
use crate::core::state::ScreenOrientation;
use crate::protocol::{AppEvent, TouchNavAction};

/// 顶边触发带厚度（占屏高的比例）。
const TOP_EDGE_ZONE: f64 = 0.06;
/// 顶边下拉移动超过 0.5% 屏高就开始跟手露出（约 5px / 1042px）。
const TOP_DRAG_START_THRESHOLD: f64 = 0.005;
/// 松手时只要还在下拉位置（≥1% 屏高，约 10px）且中途没有回拖超过 2% 屏高 → 快速展开。
const TOP_DRAG_OPEN_THRESHOLD: f64 = 0.01;
/// 下拉过程中从最高点往回（上）拖超过 2% 屏高 → 视为拖回取消，松手不打开；再创新高才重新武装。
const TOP_DRAG_REVERSED_DROP: f64 = 0.02;
/// Top 停靠时 Dock 边缘触发带的水平中心范围。
const TOP_CENTER_MIN: f64 = 0.30;
const TOP_CENTER_MAX: f64 = 0.70;
/// Dock 停靠边缘 / 底边横滑的触发带宽度（占该方向屏长的比例）。
const DOCK_EDGE_ZONE: f64 = 0.08;
/// 从停靠边缘触发带向内滑动多远后发出 DockEdgeSwipe（约 3% 屏长，1920 高时约 58px）。
const DOCK_SWIPE_DISTANCE: f64 = 0.03;
/// 单指底边横滑切换窗口的位移阈值（占屏宽比例）。
const BOTTOM_EDGE_SWIPE_DISTANCE: f64 = 0.05;
/// 方向锁主轴 dominance 比例（主轴位移须大于等于副轴位移 * 该系数）。
const AXIS_DOMINANCE: f64 = 1.4;

pub fn spawn(
    events: Sender<AppEvent>,
    config_rx: tokio::sync::watch::Receiver<Config>,
    orientation_rx: tokio::sync::watch::Receiver<ScreenOrientation>,
) {
    let _ = std::thread::Builder::new()
        .name("papapad-gesture".into())
        .spawn(move || {
            loop {
                if let Err(error) = run(&events, &config_rx, &orientation_rx) {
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

#[derive(Default)]
struct EdgeSwipe {
    origin: Option<EdgeOrigin>,
    top_origin: Option<(f64, f64, Instant)>,
    top_drag: Option<TopDrag>,
    /// 本次触摸一旦达到 ≥4 指就置为 true，直至全部抬指才清零，防止抬手经过单指时误触发边缘滑动。
    suppress_single_finger: bool,
    /// 达标后暂存的底边横滑动作，待全部手指抬起后再发出。
    pending_bottom_nav: Option<TouchNavAction>,
}

/// 边缘滑动的起点。记录触点槽位，偶发第二触点（手掌/误触）加入时仍能继续跟踪。
struct EdgeOrigin {
    slot: i32,
    lx: f64,
    ly: f64,
    dock_candidate: bool,
    bottom_window_candidate: bool,
    /// 本次滑动已经触发过，直到该触点抬起前不再重复发出事件。
    triggered: bool,
}

struct TopDrag {
    left: bool,
    start_ly: f64,
    last_progress: f64,
    max_progress: f64,
    reversed: bool,
}

/// 将硬件原始坐标归一化并按屏幕旋转方向变换到逻辑坐标 `[0.0, 1.0]`。
fn raw_to_logical(
    x: i32,
    y: i32,
    x_min: i32,
    x_range: f64,
    y_min: i32,
    y_range: f64,
    orientation: ScreenOrientation,
) -> (f64, f64) {
    let u = ((f64::from(x) - f64::from(x_min)) / x_range).clamp(0.0, 1.0);
    let v = ((f64::from(y) - f64::from(y_min)) / y_range).clamp(0.0, 1.0);
    match orientation {
        ScreenOrientation::Normal => (u, v),
        ScreenOrientation::Rotate90 => (1.0 - v, u), // iio "left-up" / Transform::_90
        ScreenOrientation::Rotate180 => (1.0 - u, 1.0 - v), // iio "bottom-up" / Transform::_180
        ScreenOrientation::Rotate270 => (v, 1.0 - u), // iio "right-up" / Transform::_270
    }
}

fn on_dock_edge(lx: f64, ly: f64, dock_position: DockPosition) -> bool {
    match dock_position {
        DockPosition::Bottom => ly >= 1.0 - DOCK_EDGE_ZONE,
        DockPosition::Top => {
            ly <= DOCK_EDGE_ZONE && lx >= TOP_CENTER_MIN && lx <= TOP_CENTER_MAX
        }
        DockPosition::Left => lx <= DOCK_EDGE_ZONE,
        DockPosition::Right => lx >= 1.0 - DOCK_EDGE_ZONE,
    }
}

fn on_bottom_window_edge(lx: f64, ly: f64, dock_position: DockPosition) -> bool {
    if ly < 1.0 - DOCK_EDGE_ZONE {
        return false;
    }
    match dock_position {
        DockPosition::Left => lx > DOCK_EDGE_ZONE,
        DockPosition::Right => lx < 1.0 - DOCK_EDGE_ZONE,
        DockPosition::Bottom | DockPosition::Top => true,
    }
}

fn horizontal_nav_action(dx: f64, natural_direction: bool) -> TouchNavAction {
    match (dx < 0.0, natural_direction) {
        (true, true) | (false, false) => TouchNavAction::FocusColumnRight,
        _ => TouchNavAction::FocusColumnLeft,
    }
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
    config_rx: &tokio::sync::watch::Receiver<Config>,
    orientation_rx: &tokio::sync::watch::Receiver<ScreenOrientation>,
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
    let orientation = *orientation_rx.borrow();
    info!(
        y_min,
        y_max,
        x_min,
        x_max,
        ?dock_position,
        ?orientation,
        "触屏手势引擎已启动"
    );

    let mut slots: HashMap<i32, (i32, i32)> = HashMap::new();
    let mut current_slot = 0i32;
    let mut last_touch_event = Instant::now();
    let mut pinch = Pinch::default();
    let mut edge = EdgeSwipe::default();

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
                    edge = EdgeSwipe::default();
                    slots.clear();
                    warn!(open, left, "顶边拖拽超时自动收尾（疑似漏收抬手事件）");
                    let _ = events.try_send(AppEvent::TopEdgeDragEnd { open, left });
                }
            } else if !slots.is_empty() && last_touch_event.elapsed() >= Duration::from_millis(2000)
            {
                warn!(stale_slots = slots.len(), "触屏空闲超时，清理残留触点槽位");
                slots.clear();
                pinch = Pinch::default();
                edge = EdgeSwipe::default();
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
                    edge.suppress_single_finger = false;
                    edge.pending_bottom_nav = None;
                    if let Some(drag) = edge.top_drag.take() {
                        let _ = events.try_send(AppEvent::TopEdgeDragEnd {
                            open: false,
                            left: drag.left,
                        });
                    }
                }
                EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) => {
                    let (cur_dock_pos, gestures) = {
                        let cfg = config_rx.borrow();
                        (cfg.dock.position, cfg.gestures.clone())
                    };
                    let cur_orientation = *orientation_rx.borrow();
                    evaluate(
                        &slots,
                        x_min,
                        x_range,
                        y_min,
                        y_range,
                        cur_dock_pos,
                        cur_orientation,
                        &gestures,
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
    x_range: f64,
    y_min: i32,
    y_range: f64,
    dock_position: DockPosition,
    orientation: ScreenOrientation,
    gestures: &GesturesConfig,
    events: &Sender<AppEvent>,
    pinch: &mut Pinch,
    edge: &mut EdgeSwipe,
) {
    evaluate_at(
        slots,
        x_min,
        x_range,
        y_min,
        y_range,
        dock_position,
        orientation,
        gestures,
        Instant::now(),
        events,
        pinch,
        edge,
    );
}

#[allow(clippy::too_many_arguments)]
fn evaluate_at(
    slots: &HashMap<i32, (i32, i32)>,
    x_min: i32,
    x_range: f64,
    y_min: i32,
    y_range: f64,
    dock_position: DockPosition,
    orientation: ScreenOrientation,
    gestures: &GesturesConfig,
    now: Instant,
    events: &Sender<AppEvent>,
    pinch: &mut Pinch,
    edge: &mut EdgeSwipe,
) {
    let raw_points = slots
        .values()
        .map(|&(x, y)| (f64::from(x), f64::from(y)))
        .collect::<Vec<_>>();
    let count = raw_points.len();

    // ── 四指或五指向内捏合（原始坐标空间，离散度比值与旋转无关） ────
    // Surface 触屏上 5 指常被固件/手掌抑制吃掉一两个触点；4 指也能可靠触发 Overview。
    if count >= 4 {
        let cx = raw_points.iter().map(|p| p.0).sum::<f64>() / count as f64;
        let cy = raw_points.iter().map(|p| p.1).sum::<f64>() / count as f64;
        let spread = raw_points
            .iter()
            .map(|p| ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt())
            .sum::<f64>()
            / count as f64;
        if !pinch.active {
            pinch.active = true;
            pinch.start = Some(now);
            pinch.initial_spread = spread;
            pinch.triggered = false;
            if gestures.enable_five_finger_overview {
                info!(count, spread, "检测到多指捏合候选开始");
            }
        } else if gestures.enable_five_finger_overview && !pinch.triggered {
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

    // ── 抬手结算与四指以上防冲突（逻辑归一化坐标） ──────────────────
    if count == 0 {
        if let Some(action) = edge.pending_bottom_nav.take() {
            info!(?action, "底边横滑抬手 → TouchNavigation");
            let _ = events.try_send(AppEvent::TouchNavigation(action));
        }
        edge.suppress_single_finger = false;
        edge.origin = None;
        edge.top_origin = None;
        edge.pending_bottom_nav = None;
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
        return;
    }

    if count >= 4 {
        edge.suppress_single_finger = true;
        edge.origin = None;
        edge.top_origin = None;
        edge.pending_bottom_nav = None;
        if let Some(drag) = edge.top_drag.take() {
            let _ = events.try_send(AppEvent::TopEdgeDragEnd {
                open: false,
                left: drag.left,
            });
        }
        return;
    }

    // ── 顶边拖拽（中心面板）只在单指时跟踪 ───────────────────────────
    if count == 1 {
        if let Some((&_slot, &(rx, ry))) = slots.iter().next() {
            let (lx, ly) = raw_to_logical(rx, ry, x_min, x_range, y_min, y_range, orientation);
            if let Some(mut drag) = edge.top_drag.take() {
                let progress = (ly - drag.start_ly).clamp(0.0, 1.0);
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
            } else if let Some((start_lx, start_ly, start_time)) = edge.top_origin {
                let dy = ly - start_ly;
                if dy > TOP_DRAG_START_THRESHOLD {
                    let left = start_lx < 0.5;
                    let progress = dy.clamp(0.0, 1.0);
                    info!(left, progress, ?orientation, "顶边拖拽开始 → TopEdgeDrag");
                    let _ = events.try_send(AppEvent::TopEdgeDrag { progress, left });
                    edge.top_drag = Some(TopDrag {
                        left,
                        start_ly,
                        last_progress: progress,
                        max_progress: progress,
                        reversed: false,
                    });
                    edge.top_origin = None;
                    edge.origin = None;
                } else if now.duration_since(start_time) > Duration::from_millis(1200) || dy < -0.03
                {
                    edge.top_origin = None;
                }
            } else if !edge.suppress_single_finger
                && edge.origin.is_none()
                && ly <= TOP_EDGE_ZONE
                && !on_dock_edge(lx, ly, dock_position)
            {
                // 顶边左右侧作为中心面板下拉起点；Top 停靠时的 Dock 边缘区不抢这个起点。
                edge.top_origin = Some((lx, ly, now));
            }
        }
    } else {
        if let Some(drag) = edge.top_drag.take() {
            let _ = events.try_send(AppEvent::TopEdgeDragEnd {
                open: false,
                left: drag.left,
            });
        }
        edge.top_origin = None;
    }

    // ── Dock 边缘内滑 & 底边横滑：按触点槽位跟踪，偶发第二触点（手掌/误触）不打断 ──
    let mut origin_lost = false;
    if let Some(origin) = edge.origin.as_mut() {
        match slots.get(&origin.slot) {
            Some(&(rx, ry)) => {
                if !origin.triggered {
                    let (cur_lx, cur_ly) =
                        raw_to_logical(rx, ry, x_min, x_range, y_min, y_range, orientation);
                    let dx = cur_lx - origin.lx;
                    let dy = cur_ly - origin.ly;

                    let dock_fired = origin.dock_candidate && {
                        let (inward, cross) = match dock_position {
                            DockPosition::Bottom => (-dy, dx.abs()),
                            DockPosition::Top => (dy, dx.abs()),
                            DockPosition::Left => (dx, dy.abs()),
                            DockPosition::Right => (-dx, dy.abs()),
                        };
                        inward >= DOCK_SWIPE_DISTANCE
                            && (!origin.bottom_window_candidate || inward >= cross * 1.1)
                    };

                    if dock_fired {
                        info!(?dock_position, ?orientation, "检测到 Dock 边缘向内滑动 → DockEdgeSwipe");
                        let _ = events.try_send(AppEvent::DockEdgeSwipe);
                        origin.triggered = true;
                    } else if origin.bottom_window_candidate
                        && dx.abs() >= BOTTOM_EDGE_SWIPE_DISTANCE
                        && dx.abs() >= dy.abs() * AXIS_DOMINANCE
                    {
                        let action = horizontal_nav_action(dx, gestures.natural_direction);
                        info!(
                            ?action,
                            dx,
                            dy,
                            ?orientation,
                            "锁定底边横滑动作，等待抬手触发"
                        );
                        edge.pending_bottom_nav = Some(action);
                        origin.triggered = true;
                    }
                }
            }
            None => origin_lost = true,
        }
    }
    if origin_lost {
        edge.origin = None;
    }

    // 只从单指起手认领新起点，避免双指缩放/滚动误触；顶边拖拽或 ≥4 指抑制期也不抢起点。
    if edge.origin.is_none()
        && count == 1
        && !edge.suppress_single_finger
        && edge.top_origin.is_none()
        && edge.top_drag.is_none()
        && let Some((&slot, &(sx, sy))) = slots.iter().next()
    {
        let (lx, ly) = raw_to_logical(sx, sy, x_min, x_range, y_min, y_range, orientation);
        let dock_candidate =
            gestures.enable_edge_swipe_dock && on_dock_edge(lx, ly, dock_position);
        let bottom_window_candidate = gestures.enable_bottom_edge_window_swipe
            && on_bottom_window_edge(lx, ly, dock_position);
        if dock_candidate || bottom_window_candidate {
            edge.origin = Some(EdgeOrigin {
                slot,
                lx,
                ly,
                dock_candidate,
                bottom_window_candidate,
                triggered: false,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rig {
        tx: Sender<AppEvent>,
        rx: async_channel::Receiver<AppEvent>,
        pinch: Pinch,
        edge: EdgeSwipe,
        t0: Instant,
    }

    impl Rig {
        fn new() -> Self {
            let (tx, rx) = async_channel::unbounded();
            Self {
                tx,
                rx,
                pinch: Pinch::default(),
                edge: EdgeSwipe::default(),
                t0: Instant::now(),
            }
        }

        fn eval(
            &mut self,
            slots: &HashMap<i32, (i32, i32)>,
            pos: DockPosition,
            orientation: ScreenOrientation,
            gestures: &GesturesConfig,
            elapsed_ms: u64,
        ) {
            evaluate_at(
                slots,
                0,
                9600.0,
                0,
                7200.0,
                pos,
                orientation,
                gestures,
                self.t0 + Duration::from_millis(elapsed_ms),
                &self.tx,
                &mut self.pinch,
                &mut self.edge,
            );
        }

        fn eval_default(&mut self, slots: &HashMap<i32, (i32, i32)>, pos: DockPosition) {
            self.eval(
                slots,
                pos,
                ScreenOrientation::Normal,
                &GesturesConfig::default(),
                0,
            );
        }

        fn recv(&self) -> Option<AppEvent> {
            self.rx.try_recv().ok()
        }
    }

    #[test]
    fn five_finger_inward_pinch_triggers() {
        let mut rig = Rig::new();
        let mut slots = HashMap::new();
        let initial = [(-200, 0), (200, 0), (0, -200), (0, 200), (0, 0)];
        for (slot, point) in initial.iter().enumerate() {
            slots.insert(slot as i32, *point);
        }
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());

        for (slot, (x, y)) in initial.iter().enumerate() {
            slots.insert(slot as i32, (x / 2, y / 2));
        }
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::FiveFingerPinch)));
        assert!(rig.pinch.triggered);
    }

    #[test]
    fn four_finger_inward_pinch_triggers() {
        let mut rig = Rig::new();
        let mut slots = HashMap::new();
        let initial = [(-200, 0), (200, 0), (0, -200), (0, 200)];
        for (slot, point) in initial.iter().enumerate() {
            slots.insert(slot as i32, *point);
        }
        rig.eval_default(&slots, DockPosition::Bottom);
        for (slot, (x, y)) in initial.iter().enumerate() {
            slots.insert(slot as i32, (x * 7 / 10, y * 7 / 10));
        }
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::FiveFingerPinch)));
    }

    #[test]
    fn bottom_edge_up_swipe_triggers() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 7000))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (1000, 6000));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn bottom_edge_swipe_accepts_lenient_zone_and_distance() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 6700))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());
        slots.insert(0, (1000, 6400));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn bottom_edge_swipe_requires_minimum_distance() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 7000))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (1000, 6950));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());
        slots.insert(0, (1000, 6700));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn bottom_edge_swipe_survives_second_contact() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 7000))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(1, (3000, 3600));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());
        slots.insert(0, (1000, 6700));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn two_finger_gesture_does_not_claim_dock_edge() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 7000)), (1, (2000, 7100))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (1000, 6600));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());
        assert!(rig.edge.origin.is_none());
    }

    #[test]
    fn top_origin_blocks_new_dock_edge_claim() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (900, 200))]);
        rig.eval_default(&slots, DockPosition::Left);
        assert!(rig.edge.top_origin.is_some());
        assert!(rig.edge.origin.is_none());
        slots.insert(0, (500, 200));
        rig.eval_default(&slots, DockPosition::Left);
        assert!(rig.recv().is_none());
        assert!(rig.edge.origin.is_none());
    }

    #[test]
    fn bottom_edge_swipe_triggers_once_per_touch() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 7000))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (1000, 6700));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
        slots.insert(0, (1000, 6300));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());
        slots.clear();
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (1000, 7000));
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (1000, 6700));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn left_right_top_center_dock_edge_swipes_trigger() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (200, 3600))]);
        rig.eval_default(&slots, DockPosition::Left);
        slots.insert(0, (1200, 3600));
        rig.eval_default(&slots, DockPosition::Left);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));

        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (9400, 3600))]);
        rig.eval_default(&slots, DockPosition::Right);
        slots.insert(0, (8400, 3600));
        rig.eval_default(&slots, DockPosition::Right);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));

        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 200))]);
        rig.eval_default(&slots, DockPosition::Top);
        slots.insert(0, (4800, 1200));
        rig.eval_default(&slots, DockPosition::Top);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn top_edge_drag_reports_progress_and_release() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 200))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());
        slots.insert(0, (1000, 1100));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TopEdgeDrag { progress, left }) if left && progress > 0.1
        ));
        slots.clear();
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TopEdgeDragEnd {
                open: true,
                left: true
            })
        ));
    }

    #[test]
    fn top_edge_drag_back_cancels_open() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (6000, 200))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (6000, 1300));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::TopEdgeDrag { .. })));
        slots.insert(0, (6000, 250));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TopEdgeDrag { progress, left: false }) if progress < 0.01
        ));
        slots.clear();
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TopEdgeDragEnd {
                open: false,
                left: false
            })
        ));
    }

    #[test]
    fn top_edge_drag_back_above_threshold_still_cancels() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 200))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (1000, 1300));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TopEdgeDrag { progress, left: true }) if progress > 0.1
        ));
        slots.insert(0, (1000, 900));
        rig.eval_default(&slots, DockPosition::Bottom);
        let _ = rig.recv();
        slots.clear();
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TopEdgeDragEnd {
                open: false,
                left: true
            })
        ));
    }

    #[test]
    fn bottom_edge_horizontal_swipe_respects_natural_direction() {
        let natural = GesturesConfig {
            natural_direction: true,
            ..GesturesConfig::default()
        };
        let inverted = GesturesConfig {
            natural_direction: false,
            ..GesturesConfig::default()
        };

        let cases = [
            (
                -700,
                TouchNavAction::FocusColumnRight,
                TouchNavAction::FocusColumnLeft,
            ),
            (
                700,
                TouchNavAction::FocusColumnLeft,
                TouchNavAction::FocusColumnRight,
            ),
        ];

        for (dx, nat_action, inv_action) in cases {
            let mut rig = Rig::new();
            let mut slots = HashMap::from([(0, (4800, 7000))]);
            rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &natural, 0);
            slots.insert(0, (4800 + dx, 7000));
            rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &natural, 20);
            assert!(rig.recv().is_none(), "滑动期间未抬手不应提前切换");
            slots.clear();
            rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &natural, 40);
            assert!(matches!(
                rig.recv(),
                Some(AppEvent::TouchNavigation(action)) if action == nat_action
            ));

            let mut rig = Rig::new();
            let mut slots = HashMap::from([(0, (4800, 7000))]);
            rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &inverted, 0);
            slots.insert(0, (4800 + dx, 7000));
            rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &inverted, 20);
            assert!(rig.recv().is_none(), "滑动期间未抬手不应提前切换");
            slots.clear();
            rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &inverted, 40);
            assert!(matches!(
                rig.recv(),
                Some(AppEvent::TouchNavigation(action)) if action == inv_action
            ));
        }
    }

    #[test]
    fn bottom_edge_horizontal_swipe_works_with_bottom_and_left_dock() {
        // Bottom dock: horizontal left -> armed while down, emitted on lift
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 7000))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (4100, 7000));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());
        slots.clear();
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TouchNavigation(TouchNavAction::FocusColumnRight))
        ));

        // Bottom dock: vertical up -> DockEdgeSwipe (no TouchNavigation)
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 7000))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (4800, 6400));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
        assert!(rig.recv().is_none());

        // Left dock: center-bottom horizontal right -> armed while down, emitted on lift
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 7000))]);
        rig.eval_default(&slots, DockPosition::Left);
        slots.insert(0, (5500, 7000));
        rig.eval_default(&slots, DockPosition::Left);
        assert!(rig.recv().is_none());
        slots.clear();
        rig.eval_default(&slots, DockPosition::Left);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TouchNavigation(TouchNavAction::FocusColumnLeft))
        ));

        // Left dock: bottom-left corner stays reserved for Dock, not bottom-edge window swipe
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (200, 7000))]);
        rig.eval_default(&slots, DockPosition::Left);
        slots.insert(0, (900, 7000));
        rig.eval_default(&slots, DockPosition::Left);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn bottom_edge_horizontal_swipe_waits_for_stray_second_contact_lift() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 7000))]);
        rig.eval_default(&slots, DockPosition::Left);
        slots.insert(1, (2000, 3600));
        rig.eval_default(&slots, DockPosition::Left);
        slots.insert(0, (4100, 7000));
        rig.eval_default(&slots, DockPosition::Left);
        assert!(rig.recv().is_none());
        slots.remove(&0);
        rig.eval_default(&slots, DockPosition::Left);
        assert!(rig.recv().is_none());
        slots.clear();
        rig.eval_default(&slots, DockPosition::Left);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TouchNavigation(TouchNavAction::FocusColumnRight))
        ));
        assert!(rig.recv().is_none());
    }

    #[test]
    fn orientation_mapping_transforms_dock_and_bottom_edge_swipes() {
        let cfg = GesturesConfig::default();

        // Rotate90: (u, v) -> (1 - v, u)
        // Logical bottom edge (ly >= 0.92) is raw right edge (u >= 0.92 -> x ~ 9400).
        // Moving raw -x (u decreases) means logical -y (inward up -> DockEdgeSwipe).
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (9400, 3600))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate90, &cfg, 0);
        slots.insert(0, (8600, 3600));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate90, &cfg, 20);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));

        // Rotate90: on logical bottom edge, moving raw +y (v increases) means logical -x (swipe left -> FocusColumnRight).
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (9400, 3600))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate90, &cfg, 0);
        slots.insert(0, (9400, 4400));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate90, &cfg, 20);
        assert!(rig.recv().is_none());
        slots.clear();
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate90, &cfg, 40);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TouchNavigation(TouchNavAction::FocusColumnRight))
        ));

        // Rotate180: (u, v) -> (1 - u, 1 - v)
        // Logical bottom edge is raw top edge (v <= 0.08 -> y ~ 200).
        // Moving raw +x (u increases) means logical -x (swipe left -> FocusColumnRight).
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 200))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate180, &cfg, 0);
        slots.insert(0, (5600, 200));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate180, &cfg, 20);
        assert!(rig.recv().is_none());
        slots.clear();
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate180, &cfg, 40);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TouchNavigation(TouchNavAction::FocusColumnRight))
        ));

        // Rotate270: (u, v) -> (v, 1 - u)
        // Logical bottom edge (ly >= 0.92) is raw left edge (u <= 0.08 -> x ~ 200).
        // Moving raw +x (u increases) means logical -y (inward up -> DockEdgeSwipe).
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (200, 3600))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate270, &cfg, 0);
        slots.insert(0, (1000, 3600));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate270, &cfg, 20);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));

        // Rotate270: on logical bottom edge, moving raw -y (v decreases) means logical -x (swipe left -> FocusColumnRight).
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (200, 3600))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate270, &cfg, 0);
        slots.insert(0, (200, 2800));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate270, &cfg, 20);
        assert!(rig.recv().is_none());
        slots.clear();
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate270, &cfg, 40);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TouchNavigation(TouchNavAction::FocusColumnRight))
        ));
    }

    #[test]
    fn gesture_config_toggles_suppress_events() {
        // Disable five-finger overview
        let cfg = GesturesConfig {
            enable_five_finger_overview: false,
            ..GesturesConfig::default()
        };
        let mut rig = Rig::new();
        let mut slots = HashMap::from([
            (0, (-200, 0)),
            (1, (200, 0)),
            (2, (0, -200)),
            (3, (0, 200)),
        ]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &cfg, 0);
        for val in slots.values_mut() {
            *val = (val.0 / 2, val.1 / 2);
        }
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &cfg, 20);
        assert!(rig.recv().is_none());

        // Disable dock edge swipe
        let cfg = GesturesConfig {
            enable_edge_swipe_dock: false,
            ..GesturesConfig::default()
        };
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 7000))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &cfg, 0);
        slots.insert(0, (4800, 6200));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &cfg, 20);
        assert!(rig.recv().is_none());

        // Disable bottom-edge window swipe
        let cfg = GesturesConfig {
            enable_bottom_edge_window_swipe: false,
            ..GesturesConfig::default()
        };
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 7000))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &cfg, 0);
        slots.insert(0, (4000, 7000));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &cfg, 20);
        slots.clear();
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &cfg, 40);
        assert!(rig.recv().is_none());
    }
}

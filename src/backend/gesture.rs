//! 触屏手势引擎：直接读取 IPTSD Virtual Touchscreen 的 evdev 多指事件（非抢占只读，严禁 EVIOCGRAB）。
//!
//! - 四指或五指向内捏合（归一化坐标空间）：活动触点 >= 4，指数量变化时重新锚定初始离散度，
//!   2.5 秒内平均离散度缩小到初始的 78% 以下 → FiveFingerPinch
//! - 单指底边横滑（Tablet）：达标后允许滑回取消，等待全部手指抬起（count == 0）再发出 TouchNavigation
//! - 单指从 Dock 停靠边缘的触发带（由 `dock.tablet_edge_threshold_px` 动态换算）向内滑动 ≥ 3%
//!   → DockEdgeSwipe（由 UI 仅 Tablet 时呼出 Dock）
//!
//! 所有坐标都会根据 `OrientationEngine` 广播的 `ScreenOrientation` 归一化到逻辑坐标 `[0.0, 1.0]`。

use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use async_channel::Sender;
use evdev::{AbsoluteAxisCode as Abs, Device, EventSummary, KeyCode, PropType, SynchronizationCode};
use tracing::{info, warn};

use crate::core::config::{Config, DockPosition, GesturesConfig};
use crate::core::state::ScreenOrientation;
use crate::protocol::{AppEvent, TouchNavAction};

/// Top 停靠时 Dock 边缘触发带的水平中心范围。
const TOP_CENTER_MIN: f64 = 0.30;
const TOP_CENTER_MAX: f64 = 0.70;
/// 边缘触发带默认下限与上限（占该方向屏长的比例，由 `tablet_edge_threshold_px` 动态换算）。
const EDGE_ZONE_MIN: f64 = 0.035;
const EDGE_ZONE_MAX: f64 = 0.08;
/// Surface Pro 7+（1.75x 缩放）参考短边逻辑像素，用于把 px 阈值换算为归一化比例。
const EDGE_REF_SPAN_PX: f64 = 1042.0;
/// 从停靠边缘触发带向内滑动多远后发出 DockEdgeSwipe（约 3% 屏长）。
const DOCK_SWIPE_DISTANCE: f64 = 0.03;
/// 单指底边横滑切换窗口的位移阈值（占屏宽比例）。
const BOTTOM_EDGE_SWIPE_DISTANCE: f64 = 0.05;
/// 底边横滑达标后若回滑至低于阈值 * 该系数，则取消本次切窗。
const BOTTOM_EDGE_CANCEL_RATIO: f64 = 0.6;
/// 边缘滑动单次最长有效时间，防止慢速滚动误触系统手势。
const EDGE_SWIPE_MAX_DURATION: Duration = Duration::from_millis(700);
/// 方向锁主轴 dominance 比例（主轴位移须大于等于副轴位移 * 该系数）。
const AXIS_DOMINANCE: f64 = 1.4;
/// 归一化坐标空间下多指捏合的最小初始离散度，过滤极近噪声触点。
const PINCH_MIN_INITIAL_SPREAD: f64 = 0.08;
/// 多指捏合触发收缩比例（< 初始离散度 * 该系数）。
const PINCH_TRIGGER_RATIO: f64 = 0.78;
/// 多指捏合最长判定窗口。
const PINCH_MAX_DURATION: Duration = Duration::from_millis(2500);

fn edge_zone_from_px(threshold_px: u32) -> f64 {
    ((threshold_px as f64) / EDGE_REF_SPAN_PX).clamp(EDGE_ZONE_MIN, EDGE_ZONE_MAX)
}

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
    finger_count: usize,
    start: Option<Instant>,
    initial_spread: f64,
    triggered: bool,
}

#[derive(Default)]
struct EdgeSwipe {
    origin: Option<EdgeOrigin>,
    /// 本次触摸一旦达到 ≥4 指就置为 true，直至全部抬指才清零，防止抬手经过单指时误触发边缘滑动。
    suppress_single_finger: bool,
    /// 达标后暂存的底边横滑动作，待全部手指抬起后再发出；滑回原位可取消。
    pending_bottom_nav: Option<TouchNavAction>,
}

/// 边缘滑动的起点。记录触点槽位与起手时间，偶发第二触点加入时仍能继续跟踪，超时则放弃。
struct EdgeOrigin {
    slot: i32,
    lx: f64,
    ly: f64,
    started_at: Instant,
    dock_candidate: bool,
    bottom_window_candidate: bool,
    /// Dock 边缘呼出一旦触发即锁定，避免同一次按压重复触发。
    dock_triggered: bool,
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

fn on_dock_edge(lx: f64, ly: f64, dock_position: DockPosition, edge_zone: f64) -> bool {
    match dock_position {
        DockPosition::Bottom => ly >= 1.0 - edge_zone,
        DockPosition::Top => ly <= edge_zone && lx >= TOP_CENTER_MIN && lx <= TOP_CENTER_MAX,
        DockPosition::Left => lx <= edge_zone,
        DockPosition::Right => lx >= 1.0 - edge_zone,
    }
}

fn on_bottom_window_edge(lx: f64, ly: f64, dock_position: DockPosition, edge_zone: f64) -> bool {
    if ly < 1.0 - edge_zone {
        return false;
    }
    match dock_position {
        DockPosition::Left => lx > edge_zone,
        DockPosition::Right => lx < 1.0 - edge_zone,
        DockPosition::Bottom | DockPosition::Top => true,
    }
}

fn horizontal_nav_action(dx: f64, natural_direction: bool) -> TouchNavAction {
    match (dx < 0.0, natural_direction) {
        (true, true) | (false, false) => TouchNavAction::FocusColumnRight,
        _ => TouchNavAction::FocusColumnLeft,
    }
}

fn complete_slots(active_slots: &HashMap<i32, (Option<i32>, Option<i32>)>) -> HashMap<i32, (i32, i32)> {
    let mut out = HashMap::with_capacity(active_slots.len());
    for (&slot, &(ox, oy)) in active_slots {
        if let (Some(x), Some(y)) = (ox, oy) {
            out.insert(slot, (x, y));
        }
    }
    out
}

fn find_touchscreen() -> Result<Device, String> {
    let mut best: Option<(u8, String, String, Device)> = None;
    for (path, device) in evdev::enumerate() {
        let Some(name) = device.name() else {
            continue;
        };
        let has_mt = device
            .supported_absolute_axes()
            .map(|axes| {
                axes.contains(Abs::ABS_MT_POSITION_X) && axes.contains(Abs::ABS_MT_POSITION_Y)
            })
            .unwrap_or(false);
        if !has_mt {
            continue;
        }
        let is_direct = device.properties().contains(PropType::DIRECT);
        let name_match = name.contains("Touchscreen") || name.contains("IPTSD");
        let score = match (is_direct, name_match) {
            (true, true) => 3,
            (false, true) => 2,
            (true, false) => 1,
            (false, false) => continue,
        };
        let path_str = path.display().to_string();
        if best.as_ref().is_none_or(|(best_score, _, _, _)| score > *best_score) {
            best = Some((score, name.to_string(), path_str, device));
        }
    }
    if let Some((score, name, path, device)) = best {
        info!(%name, %path, score, "手势引擎找到触屏设备");
        return Ok(device);
    }
    Err("未找到支持 MT 的触屏设备".into())
}

fn apply_mt_axis(
    active_slots: &mut HashMap<i32, (Option<i32>, Option<i32>)>,
    last_coords: &mut HashMap<i32, (Option<i32>, Option<i32>)>,
    slot: i32,
    axis: Abs,
    value: i32,
) {
    match axis {
        Abs::ABS_MT_TRACKING_ID => {
            if value < 0 {
                active_slots.remove(&slot);
            } else {
                let prev = last_coords.get(&slot).copied().unwrap_or((None, None));
                active_slots.insert(slot, prev);
            }
        }
        Abs::ABS_MT_POSITION_X => {
            let last = last_coords.entry(slot).or_insert((None, None));
            last.0 = Some(value);
            let has_other_axis = last.1.is_some();
            if let Some(active) = active_slots.get_mut(&slot) {
                active.0 = Some(value);
            } else if has_other_axis {
                active_slots.insert(slot, (Some(value), last.1));
            }
        }
        Abs::ABS_MT_POSITION_Y => {
            let last = last_coords.entry(slot).or_insert((None, None));
            last.1 = Some(value);
            let has_other_axis = last.0.is_some();
            if let Some(active) = active_slots.get_mut(&slot) {
                active.1 = Some(value);
            } else if has_other_axis {
                active_slots.insert(slot, (last.0, Some(value)));
            }
        }
        _ => {}
    }
}

fn run(
    events: &Sender<AppEvent>,
    config_rx: &tokio::sync::watch::Receiver<Config>,
    orientation_rx: &tokio::sync::watch::Receiver<ScreenOrientation>,
) -> Result<(), String> {
    let dock_position = config_rx.borrow().dock.position;
    let edge_px = config_rx.borrow().dock.tablet_edge_threshold_px;
    let mut device = find_touchscreen()?;
    let mut y_min = 0i32;
    let mut y_max = 1000i32;
    let mut x_min = 0i32;
    let mut x_max = 1000i32;
    let mut current_slot = 0i32;
    if let Ok(iter) = device.get_absinfo() {
        for (axis, abs) in iter {
            if axis == Abs::ABS_MT_POSITION_Y {
                y_min = abs.minimum();
                y_max = abs.maximum();
            } else if axis == Abs::ABS_MT_POSITION_X {
                x_min = abs.minimum();
                x_max = abs.maximum();
            } else if axis == Abs::ABS_MT_SLOT {
                current_slot = abs.value();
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
        current_slot,
        edge_zone = edge_zone_from_px(edge_px),
        ?dock_position,
        ?orientation,
        "触屏手势引擎已启动"
    );

    let mut active_slots: HashMap<i32, (Option<i32>, Option<i32>)> = HashMap::new();
    let mut last_coords: HashMap<i32, (Option<i32>, Option<i32>)> = HashMap::new();
    let mut dropping_until_sync = false;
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
            if !active_slots.is_empty() && last_touch_event.elapsed() >= Duration::from_millis(2000)
            {
                warn!(
                    stale_slots = active_slots.len(),
                    "触屏空闲超时，清理残留活动槽位"
                );
                active_slots.clear();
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
                EventSummary::Synchronization(_, SynchronizationCode::SYN_DROPPED, _) => {
                    warn!("触屏收到 SYN_DROPPED，丢弃当前残帧并重置状态");
                    dropping_until_sync = true;
                    active_slots.clear();
                    pinch = Pinch::default();
                    edge = EdgeSwipe::default();
                }
                EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) => {
                    if dropping_until_sync {
                        dropping_until_sync = false;
                        continue;
                    }
                    let (cur_dock_pos, gestures, cur_edge_px) = {
                        let cfg = config_rx.borrow();
                        (
                            cfg.dock.position,
                            cfg.gestures.clone(),
                            cfg.dock.tablet_edge_threshold_px,
                        )
                    };
                    let cur_orientation = *orientation_rx.borrow();
                    let snapshot = complete_slots(&active_slots);
                    evaluate(
                        &snapshot,
                        x_min,
                        x_range,
                        y_min,
                        y_range,
                        cur_dock_pos,
                        cur_orientation,
                        &gestures,
                        edge_zone_from_px(cur_edge_px),
                        events,
                        &mut pinch,
                        &mut edge,
                    );
                }
                _ if dropping_until_sync => {}
                EventSummary::Key(_, KeyCode::BTN_TOUCH, 0) => {
                    active_slots.clear();
                }
                EventSummary::AbsoluteAxis(_, axis, value) => {
                    if axis == Abs::ABS_MT_SLOT {
                        current_slot = value;
                    } else {
                        apply_mt_axis(&mut active_slots, &mut last_coords, current_slot, axis, value);
                    }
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
    edge_zone: f64,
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
        edge_zone,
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
    edge_zone: f64,
    now: Instant,
    events: &Sender<AppEvent>,
    pinch: &mut Pinch,
    edge: &mut EdgeSwipe,
) {
    let logical_points = slots
        .values()
        .map(|&(x, y)| raw_to_logical(x, y, x_min, x_range, y_min, y_range, orientation))
        .collect::<Vec<_>>();
    let count = logical_points.len();

    // ── 四指或五指向内捏合（归一化坐标空间） ─────────────────────────
    // 当指数量在 4↔5 之间变化时重新锚定初始离散度，避免增减手指瞬间误弹 Overview。
    if count >= 4 {
        let cx = logical_points.iter().map(|p| p.0).sum::<f64>() / count as f64;
        let cy = logical_points.iter().map(|p| p.1).sum::<f64>() / count as f64;
        let spread = logical_points
            .iter()
            .map(|p| ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt())
            .sum::<f64>()
            / count as f64;
        if !pinch.active || pinch.finger_count != count {
            let keep_triggered = pinch.active && pinch.triggered;
            pinch.active = true;
            pinch.finger_count = count;
            pinch.start = Some(now);
            pinch.initial_spread = spread;
            pinch.triggered = keep_triggered;
            if gestures.enable_five_finger_overview && !keep_triggered {
                info!(count, spread, "检测到多指捏合候选（重新锚定）");
            }
        } else if gestures.enable_five_finger_overview && !pinch.triggered {
            if let Some(start) = pinch.start {
                if now.duration_since(start) < PINCH_MAX_DURATION
                    && pinch.initial_spread > PINCH_MIN_INITIAL_SPREAD
                    && spread < pinch.initial_spread * PINCH_TRIGGER_RATIO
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
        pinch.finger_count = 0;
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
        edge.pending_bottom_nav = None;
        return;
    }

    if count >= 4 {
        edge.suppress_single_finger = true;
        edge.origin = None;
        edge.pending_bottom_nav = None;
        return;
    }

    // ── Dock 边缘内滑 & 底边横滑：按触点槽位跟踪，超时忽略，底边横滑支持回滑取消 ──
    let mut origin_lost = false;
    if let Some(origin) = edge.origin.as_mut() {
        if now.duration_since(origin.started_at) > EDGE_SWIPE_MAX_DURATION {
            if !origin.dock_triggered {
                origin_lost = true;
            }
        } else {
            match slots.get(&origin.slot) {
                Some(&(rx, ry)) => {
                    if !origin.dock_triggered {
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
                            info!(
                                ?dock_position,
                                ?orientation,
                                "检测到 Dock 边缘向内滑动 → DockEdgeSwipe"
                            );
                            let _ = events.try_send(AppEvent::DockEdgeSwipe);
                            origin.dock_triggered = true;
                            edge.pending_bottom_nav = None;
                        } else if origin.bottom_window_candidate {
                            if dx.abs() >= BOTTOM_EDGE_SWIPE_DISTANCE
                                && dx.abs() >= dy.abs() * AXIS_DOMINANCE
                            {
                                let action =
                                    horizontal_nav_action(dx, gestures.natural_direction);
                                if edge.pending_bottom_nav != Some(action) {
                                    info!(
                                        ?action,
                                        dx,
                                        dy,
                                        ?orientation,
                                        "锁定底边横滑动作，等待抬手触发"
                                    );
                                    edge.pending_bottom_nav = Some(action);
                                }
                            } else if dx.abs()
                                < BOTTOM_EDGE_SWIPE_DISTANCE * BOTTOM_EDGE_CANCEL_RATIO
                            {
                                edge.pending_bottom_nav = None;
                            }
                        }
                    }
                }
                None => origin_lost = true,
            }
        }
    }
    if origin_lost {
        edge.origin = None;
    }

    // 只从单指起手认领新起点，避免双指缩放/滚动误触。
    if edge.origin.is_none()
        && count == 1
        && !edge.suppress_single_finger
        && let Some((&slot, &(sx, sy))) = slots.iter().next()
    {
        let (lx, ly) = raw_to_logical(sx, sy, x_min, x_range, y_min, y_range, orientation);
        let dock_candidate =
            gestures.enable_edge_swipe_dock && on_dock_edge(lx, ly, dock_position, edge_zone);
        let bottom_window_candidate = gestures.enable_bottom_edge_window_swipe
            && on_bottom_window_edge(lx, ly, dock_position, edge_zone);
        if dock_candidate || bottom_window_candidate {
            edge.origin = Some(EdgeOrigin {
                slot,
                lx,
                ly,
                started_at: now,
                dock_candidate,
                bottom_window_candidate,
                dock_triggered: false,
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

        fn eval_with_zone(
            &mut self,
            slots: &HashMap<i32, (i32, i32)>,
            pos: DockPosition,
            orientation: ScreenOrientation,
            gestures: &GesturesConfig,
            edge_zone: f64,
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
                edge_zone,
                self.t0 + Duration::from_millis(elapsed_ms),
                &self.tx,
                &mut self.pinch,
                &mut self.edge,
            );
        }

        fn eval(
            &mut self,
            slots: &HashMap<i32, (i32, i32)>,
            pos: DockPosition,
            orientation: ScreenOrientation,
            gestures: &GesturesConfig,
            elapsed_ms: u64,
        ) {
            self.eval_with_zone(
                slots,
                pos,
                orientation,
                gestures,
                edge_zone_from_px(16),
                elapsed_ms,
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
        let initial = [(2400, 3600), (7200, 3600), (4800, 1800), (4800, 5400), (4800, 3600)];
        let mut slots = HashMap::new();
        for (slot, point) in initial.iter().enumerate() {
            slots.insert(slot as i32, *point);
        }
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());

        for (slot, (x, y)) in initial.iter().enumerate() {
            slots.insert(slot as i32, (4800 + (x - 4800) / 2, 3600 + (y - 3600) / 2));
        }
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::FiveFingerPinch)));
        assert!(rig.pinch.triggered);
    }

    #[test]
    fn four_finger_inward_pinch_triggers() {
        let mut rig = Rig::new();
        let initial = [(2400, 3600), (7200, 3600), (4800, 1800), (4800, 5400)];
        let mut slots = HashMap::new();
        for (slot, point) in initial.iter().enumerate() {
            slots.insert(slot as i32, *point);
        }
        rig.eval_default(&slots, DockPosition::Bottom);
        for (slot, (x, y)) in initial.iter().enumerate() {
            slots.insert(
                slot as i32,
                (4800 + (x - 4800) * 7 / 10, 3600 + (y - 3600) * 7 / 10),
            );
        }
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::FiveFingerPinch)));
    }

    #[test]
    fn four_to_five_finger_change_reanchors_without_false_pinch() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([
            (0, (2000, 3600)),
            (1, (7600, 3600)),
            (2, (4800, 1400)),
            (3, (4800, 5800)),
        ]);
        rig.eval_default(&slots, DockPosition::Bottom);
        // 第 5 指落在质心附近，平均离散度骤降，但因为数量从 4 -> 5 应重新锚定而不误触发。
        slots.insert(4, (4800, 3600));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());
        assert!(!rig.pinch.triggered);
    }

    #[test]
    fn missing_axis_never_creates_zero_ghost_coordinate() {
        let mut active = HashMap::new();
        let mut last = HashMap::new();
        // 新槽位只来了 POSITION_X、没有 Y，不应产生 (x, 0) 幽灵触点。
        apply_mt_axis(&mut active, &mut last, 0, Abs::ABS_MT_POSITION_X, 4800);
        assert!(complete_slots(&active).is_empty());

        // 随后收到 Y 后才形成完整坐标。
        apply_mt_axis(&mut active, &mut last, 0, Abs::ABS_MT_POSITION_Y, 3600);
        assert_eq!(complete_slots(&active).get(&0), Some(&(4800, 3600)));

        // 空闲清理 active 后再微动 X，复用上次已知 Y（3600），绝不跳到 0。
        active.clear();
        apply_mt_axis(&mut active, &mut last, 0, Abs::ABS_MT_POSITION_X, 4850);
        assert_eq!(complete_slots(&active).get(&0), Some(&(4850, 3600)));
    }

    #[test]
    fn bottom_edge_up_swipe_triggers() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 7050))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (1000, 6200));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn configurable_edge_zone_respects_threshold_px() {
        // 默认 16px (0.035) 下 y=6700 (v=0.93) 不应触发。
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 6700))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (1000, 6300));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());

        // 放宽到 0.08 后同样起点可以触发。
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 6700))]);
        rig.eval_with_zone(
            &slots,
            DockPosition::Bottom,
            ScreenOrientation::Normal,
            &GesturesConfig::default(),
            0.08,
            0,
        );
        slots.insert(0, (1000, 6300));
        rig.eval_with_zone(
            &slots,
            DockPosition::Bottom,
            ScreenOrientation::Normal,
            &GesturesConfig::default(),
            0.08,
            40,
        );
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn slow_edge_swipe_times_out() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 7050))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &GesturesConfig::default(), 0);
        slots.insert(0, (1000, 6200));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &GesturesConfig::default(), 800);
        assert!(rig.recv().is_none());
    }

    #[test]
    fn bottom_edge_swipe_requires_minimum_distance() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 7050))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (1000, 7000));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());
        slots.insert(0, (1000, 6700));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn bottom_edge_swipe_survives_second_contact() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 7050))]);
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
        let mut slots = HashMap::from([(0, (1000, 7050)), (1, (2000, 7100))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (1000, 6600));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());
        assert!(rig.edge.origin.is_none());
    }

    #[test]
    fn bottom_edge_swipe_triggers_once_per_touch() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (1000, 7050))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (1000, 6700));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
        slots.insert(0, (1000, 6300));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());
        slots.clear();
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (1000, 7050));
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (1000, 6700));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn left_right_top_center_dock_edge_swipes_trigger() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (150, 3600))]);
        rig.eval_default(&slots, DockPosition::Left);
        slots.insert(0, (1200, 3600));
        rig.eval_default(&slots, DockPosition::Left);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));

        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (9450, 3600))]);
        rig.eval_default(&slots, DockPosition::Right);
        slots.insert(0, (8400, 3600));
        rig.eval_default(&slots, DockPosition::Right);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));

        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 150))]);
        rig.eval_default(&slots, DockPosition::Top);
        slots.insert(0, (4800, 1200));
        rig.eval_default(&slots, DockPosition::Top);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn bottom_edge_horizontal_swipe_can_cancel_by_sliding_back() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 7050))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &GesturesConfig::default(), 0);
        // 滑过阈值武装切窗
        slots.insert(0, (4100, 7050));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &GesturesConfig::default(), 40);
        assert!(rig.edge.pending_bottom_nav.is_some());
        // 滑回起点附近应取消
        slots.insert(0, (4700, 7050));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &GesturesConfig::default(), 90);
        assert!(rig.edge.pending_bottom_nav.is_none());
        slots.clear();
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &GesturesConfig::default(), 120);
        assert!(rig.recv().is_none());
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
            let mut slots = HashMap::from([(0, (4800, 7050))]);
            rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &natural, 0);
            slots.insert(0, (4800 + dx, 7050));
            rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &natural, 20);
            assert!(rig.recv().is_none(), "滑动期间未抬手不应提前切换");
            slots.clear();
            rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &natural, 40);
            assert!(matches!(
                rig.recv(),
                Some(AppEvent::TouchNavigation(action)) if action == nat_action
            ));

            let mut rig = Rig::new();
            let mut slots = HashMap::from([(0, (4800, 7050))]);
            rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &inverted, 0);
            slots.insert(0, (4800 + dx, 7050));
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
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 7050))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (4100, 7050));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(rig.recv().is_none());
        slots.clear();
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TouchNavigation(TouchNavAction::FocusColumnRight))
        ));

        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 7050))]);
        rig.eval_default(&slots, DockPosition::Bottom);
        slots.insert(0, (4800, 6400));
        rig.eval_default(&slots, DockPosition::Bottom);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
        assert!(rig.recv().is_none());

        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 7050))]);
        rig.eval_default(&slots, DockPosition::Left);
        slots.insert(0, (5500, 7050));
        rig.eval_default(&slots, DockPosition::Left);
        assert!(rig.recv().is_none());
        slots.clear();
        rig.eval_default(&slots, DockPosition::Left);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TouchNavigation(TouchNavAction::FocusColumnLeft))
        ));

        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (150, 7050))]);
        rig.eval_default(&slots, DockPosition::Left);
        slots.insert(0, (900, 7050));
        rig.eval_default(&slots, DockPosition::Left);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));
    }

    #[test]
    fn bottom_edge_horizontal_swipe_waits_for_stray_second_contact_lift() {
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 7050))]);
        rig.eval_default(&slots, DockPosition::Left);
        slots.insert(1, (2000, 3600));
        rig.eval_default(&slots, DockPosition::Left);
        slots.insert(0, (4100, 7050));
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
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (9450, 3600))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate90, &cfg, 0);
        slots.insert(0, (8600, 3600));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate90, &cfg, 20);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));

        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (9450, 3600))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate90, &cfg, 0);
        slots.insert(0, (9450, 4400));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate90, &cfg, 20);
        assert!(rig.recv().is_none());
        slots.clear();
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate90, &cfg, 40);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TouchNavigation(TouchNavAction::FocusColumnRight))
        ));

        // Rotate180: (u, v) -> (1 - u, 1 - v)
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 150))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate180, &cfg, 0);
        slots.insert(0, (5600, 150));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate180, &cfg, 20);
        assert!(rig.recv().is_none());
        slots.clear();
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate180, &cfg, 40);
        assert!(matches!(
            rig.recv(),
            Some(AppEvent::TouchNavigation(TouchNavAction::FocusColumnRight))
        ));

        // Rotate270: (u, v) -> (v, 1 - u)
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (150, 3600))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate270, &cfg, 0);
        slots.insert(0, (1000, 3600));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate270, &cfg, 20);
        assert!(matches!(rig.recv(), Some(AppEvent::DockEdgeSwipe)));

        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (150, 3600))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Rotate270, &cfg, 0);
        slots.insert(0, (150, 2800));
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
        let cfg = GesturesConfig {
            enable_five_finger_overview: false,
            ..GesturesConfig::default()
        };
        let mut rig = Rig::new();
        let mut slots = HashMap::from([
            (0, (2400, 3600)),
            (1, (7200, 3600)),
            (2, (4800, 1800)),
            (3, (4800, 5400)),
        ]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &cfg, 0);
        for val in slots.values_mut() {
            *val = (4800 + (val.0 - 4800) / 2, 3600 + (val.1 - 3600) / 2);
        }
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &cfg, 20);
        assert!(rig.recv().is_none());

        let cfg = GesturesConfig {
            enable_edge_swipe_dock: false,
            ..GesturesConfig::default()
        };
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 7050))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &cfg, 0);
        slots.insert(0, (4800, 6200));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &cfg, 20);
        assert!(rig.recv().is_none());

        let cfg = GesturesConfig {
            enable_bottom_edge_window_swipe: false,
            ..GesturesConfig::default()
        };
        let mut rig = Rig::new();
        let mut slots = HashMap::from([(0, (4800, 7050))]);
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &cfg, 0);
        slots.insert(0, (4000, 7050));
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &cfg, 20);
        slots.clear();
        rig.eval(&slots, DockPosition::Bottom, ScreenOrientation::Normal, &cfg, 40);
        assert!(rig.recv().is_none());
    }
}

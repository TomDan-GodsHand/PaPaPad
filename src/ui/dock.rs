//! Dock 最简原型（图标版）：居中、透明背景。
//! 内容只有：开始按钮 + 手动固定的快捷方式 + 当前开启的软件。
//! 开启的软件只显示图标，同一 app_id 的多个窗口折叠为一个图标并用数字角标表示数量。
//!
//! 图标点击语义（直接跳转窗口，无最小化）：
//! - 该应用有多个窗口且当前已聚焦 → 依次切换到下一个窗口
//! - 其他情况 → 直接聚焦/跳转到该应用的窗口

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use chrono::Local;
use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::{info, warn};

use crate::core::config::{Config, DockPosition, WindowScope, format_clock};
use crate::core::state::{AppEntry, AppState, FormFactor, NiriWindow, TrayItem, TrayMenuEntry};
use crate::protocol::AppCommand;
use crate::ui::calendar_popup::CalendarPopup;
use crate::ui::center_panel::{CenterPage, CenterPanelUi};
use crate::ui::desktop_menu::build_context_menu_item;
use crate::ui::metrics::{CONTEXT_MENU_LIST_SPACING, DOCK_HEIGHT};
use crate::ui::start_menu::StartMenuUi;
use crate::ui::topbar::{
    build_tray_button, draw_battery_icon, draw_bluetooth_icon, populate_dbusmenu_box,
    show_tray_popover, sort_tray_items, tray_item_is_hidden,
};

/// Dock 呼出 / 折叠的滑动动画时长。
const DOCK_ANIM_MS: u64 = 200;
/// 平板边缘呼出后临时显示的时长，超时自动折叠。
const DOCK_TEMP_SHOW: Duration = Duration::from_secs(4);
/// 新工作区拖放槽展开 / 收起动画时长。
const NEW_WS_DROP_ANIM_MS: u32 = 150;
/// 主按钮拖动手势启动阈值（逻辑像素），低于该距离仍视为普通点击。
const DRAG_THRESHOLD_DESKTOP_PX: f64 = 8.0;
const DRAG_THRESHOLD_TABLET_PX: f64 = 20.0;
/// 拖离 Dock 交叉轴超过该距离时取消落点高亮，避免误触发。
const DRAG_CROSS_CANCEL_PX: f64 = 160.0;

#[derive(Debug, Clone)]
enum ActiveDragKind {
    Pinned {
        desktop_id: String,
        index: usize,
    },
    Window {
        workspace_id: u64,
        app_key: String,
        group_index: usize,
        window_ids: Vec<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ResolvedDropTarget {
    Pinned {
        dst_id: String,
        slot_idx: usize,
        after: bool,
    },
    SameWorkspaceWindow {
        slot_idx: usize,
        dst_col: usize,
        dst_tile: usize,
        after: bool,
    },
    OtherWorkspaceWindow {
        workspace_id: u64,
        slot_idx: usize,
        target_column: Option<usize>,
        after: bool,
    },
    OtherWorkspaceGroup {
        workspace_id: u64,
    },
    NewWorkspace,
}

struct PinnedSlot {
    desktop_id: String,
    widget: gtk::Box,
}

struct WindowSlot {
    workspace_id: u64,
    app_key: String,
    group_index: usize,
    first_pos: Option<(usize, usize)>,
    widget: gtk::Box,
    ws_group: gtk::Box,
}

struct WorkspaceGroupSlot {
    workspace_id: u64,
    widget: gtk::Box,
}

#[derive(Default)]
struct DockDropLayout {
    pinned_snapshot: Vec<String>,
    pinned_slots: Vec<PinnedSlot>,
    window_slots: Vec<WindowSlot>,
    ws_groups: Vec<WorkspaceGroupSlot>,
}

struct ActiveDockDrag {
    source_widget: gtk::Box,
    ghost: gtk::Box,
    ghost_w: f64,
    ghost_h: f64,
    kind: ActiveDragKind,
    last_target: Option<ResolvedDropTarget>,
}

#[derive(Debug, Clone)]
struct WindowHitItem {
    slot_idx: usize,
    workspace_id: u64,
    app_key: String,
    group_index: usize,
    first_pos: Option<(usize, usize)>,
    start: f64,
    end: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WindowHitResult {
    SameWorkspace {
        slot_idx: usize,
        dst_col: usize,
        dst_tile: usize,
        after: bool,
    },
    OtherWorkspaceWindow {
        workspace_id: u64,
        slot_idx: usize,
        target_column: Option<usize>,
        after: bool,
    },
    OtherWorkspaceGroup {
        workspace_id: u64,
    },
    NewWorkspace,
}

fn dock_transition_type(position: DockPosition) -> gtk::RevealerTransitionType {
    match position {
        DockPosition::Bottom => gtk::RevealerTransitionType::SlideUp,
        DockPosition::Top => gtk::RevealerTransitionType::SlideDown,
        DockPosition::Left => gtk::RevealerTransitionType::SlideRight,
        DockPosition::Right => gtk::RevealerTransitionType::SlideLeft,
    }
}

fn new_ws_transition_type(vertical: bool) -> gtk::RevealerTransitionType {
    if vertical {
        gtk::RevealerTransitionType::SlideDown
    } else {
        gtk::RevealerTransitionType::SlideRight
    }
}

fn reorder_pinned_ids(current: &[String], src_id: &str, dst_id: &str) -> Option<Vec<String>> {
    if src_id == dst_id {
        return None;
    }
    let src_idx = current.iter().position(|id| id == src_id)?;
    let dst_idx = current.iter().position(|id| id == dst_id)?;
    let mut next = current.to_vec();
    let moved = next.remove(src_idx);
    next.insert(dst_idx, moved);
    Some(next)
}

fn hit_test_pinned(slots: &[(usize, f64, f64)], src_index: usize, pos: f64) -> Option<(usize, bool)> {
    let first = slots.first()?;
    let last = slots.last()?;
    for &(slot_idx, start, end) in slots {
        if pos >= start - 2.0 && pos <= end + 2.0 {
            if slot_idx == src_index {
                return None;
            }
            return Some((slot_idx, src_index < slot_idx));
        }
    }
    if pos < first.1 && pos >= first.1 - 24.0 && src_index != first.0 {
        return Some((first.0, false));
    }
    if pos > last.2 && pos <= last.2 + 24.0 && src_index != last.0 {
        return Some((last.0, true));
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn hit_test_window(
    window_slots: &[WindowHitItem],
    ws_groups: &[(u64, f64, f64)],
    new_ws_range: Option<(f64, f64)>,
    windows_box_end: Option<f64>,
    src_ws: u64,
    src_key: &str,
    src_group_idx: usize,
    pos: f64,
) -> Option<WindowHitResult> {
    if let Some((ns, ne)) = new_ws_range.filter(|&(ns, ne)| ne > ns) {
        if pos >= ns - 4.0 && pos <= ne + 80.0 {
            return Some(WindowHitResult::NewWorkspace);
        }
    }
    if let Some(we) = windows_box_end {
        if pos > we + 4.0 && pos <= we + 120.0 {
            return Some(WindowHitResult::NewWorkspace);
        }
    }
    for item in window_slots {
        if pos >= item.start - 2.0 && pos <= item.end + 2.0 {
            if item.workspace_id == src_ws {
                if item.app_key == src_key {
                    return None;
                }
                let (dst_col, dst_tile) = item.first_pos?;
                return Some(WindowHitResult::SameWorkspace {
                    slot_idx: item.slot_idx,
                    dst_col,
                    dst_tile,
                    after: src_group_idx < item.group_index,
                });
            }
            let mid = (item.start + item.end) * 0.5;
            let after = pos >= mid;
            let target_column = item.first_pos.map(|(col, _)| if after { col + 1 } else { col });
            return Some(WindowHitResult::OtherWorkspaceWindow {
                workspace_id: item.workspace_id,
                slot_idx: item.slot_idx,
                target_column,
                after,
            });
        }
    }
    for &(ws_id, gs, ge) in ws_groups {
        if ws_id != src_ws && pos >= gs - 4.0 && pos <= ge + 4.0 {
            return Some(WindowHitResult::OtherWorkspaceGroup {
                workspace_id: ws_id,
            });
        }
    }
    None
}

fn widget_axis_range(
    widget: &impl IsA<gtk::Widget>,
    relative_to: &impl IsA<gtk::Widget>,
    vertical: bool,
) -> Option<(f64, f64)> {
    let bounds = widget.compute_bounds(relative_to)?;
    if vertical {
        let start = bounds.y() as f64;
        Some((start, start + bounds.height() as f64))
    } else {
        let start = bounds.x() as f64;
        Some((start, start + bounds.width() as f64))
    }
}

fn clear_drop_indicator(widget: &impl IsA<gtk::Widget>) {
    widget.remove_css_class("dock-drop-before");
    widget.remove_css_class("dock-drop-after");
}

fn set_drop_indicator(widget: &impl IsA<gtk::Widget>, after: bool) {
    if after {
        widget.remove_css_class("dock-drop-before");
        widget.add_css_class("dock-drop-after");
    } else {
        widget.remove_css_class("dock-drop-after");
        widget.add_css_class("dock-drop-before");
    }
}

pub struct DockUi {
    window: gtk::ApplicationWindow,
    hint_window: gtk::ApplicationWindow,
    hint_btn: gtk::Button,
    hint_bar: gtk::Box,
    revealer: gtk::Revealer,
    drag_overlay: gtk::Overlay,
    drag_layer: gtk::Fixed,
    center_box: gtk::CenterBox,
    content: gtk::Box,
    pinned_box: gtk::Box,
    windows_box: gtk::Box,
    new_ws_revealer: gtk::Revealer,
    new_ws_drop: gtk::Box,
    system_area: gtk::Box,
    tray_box: gtk::Box,
    status_box: gtk::Box,
    tray_anchors: RefCell<HashMap<String, gtk::Button>>,
    notif_btn: gtk::Button,
    notif_dot: gtk::Box,
    wifi_icon: gtk::Image,
    bluetooth_area: gtk::DrawingArea,
    bt_connected: Rc<Cell<bool>>,
    battery_area: gtk::DrawingArea,
    battery_pct: Rc<Cell<u8>>,
    battery_charging: Rc<Cell<bool>>,
    show_battery_pct: Rc<Cell<bool>>,
    clock_label: gtk::Label,
    start_menu: Rc<StartMenuUi>,
    commands: Sender<AppCommand>,
    pinned: RefCell<Vec<String>>,
    position: Cell<DockPosition>,
    vertical: Cell<bool>,
    exclusive_zone: i32,
    layer_shell: bool,
    /// 当前是否桌面形态（桌面常驻显示）。
    desktop: Cell<bool>,
    /// 平板形态下是否处于临时呼出状态。
    revealed: Cell<bool>,
    reveal_generation: Cell<u64>,
    active_drag: Rc<RefCell<Option<ActiveDockDrag>>>,
    drop_layout: RefCell<DockDropLayout>,
    pending_refresh: Rc<RefCell<Option<AppState>>>,
}

impl DockUi {
    pub fn new(
        app: &gtk::Application,
        commands: Sender<AppCommand>,
        start_menu: Rc<StartMenuUi>,
        calendar_popup: Rc<CalendarPopup>,
        center_panel: Rc<CenterPanelUi>,
        config: &Config,
        theme_class: &str,
    ) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad Dock"));
        window.set_decorated(false);
        let position = config.dock.position;
        let vertical = matches!(position, DockPosition::Left | DockPosition::Right);
        window.add_css_class("papapad-surface");
        window.add_css_class("dock-window");
        window.add_css_class("mode-desktop");
        window.add_css_class(theme_class);
        window.add_css_class("text-on-dark");
        window.add_css_class(if vertical {
            "dock-vertical"
        } else {
            "dock-horizontal"
        });

        let layer_shell = gtk4_layer_shell::is_supported();
        let exclusive_zone = DOCK_HEIGHT;
        if layer_shell {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-dock"));
            window.set_layer(Layer::Top);
            match position {
                DockPosition::Bottom => {
                    window.set_anchor(Edge::Bottom, true);
                    window.set_anchor(Edge::Left, true);
                    window.set_anchor(Edge::Right, true);
                }
                DockPosition::Top => {
                    window.set_anchor(Edge::Top, true);
                    window.set_anchor(Edge::Left, true);
                    window.set_anchor(Edge::Right, true);
                }
                DockPosition::Left => {
                    window.set_anchor(Edge::Left, true);
                    window.set_anchor(Edge::Top, true);
                    window.set_anchor(Edge::Bottom, true);
                }
                DockPosition::Right => {
                    window.set_anchor(Edge::Right, true);
                    window.set_anchor(Edge::Top, true);
                    window.set_anchor(Edge::Bottom, true);
                }
            }
            window.set_keyboard_mode(KeyboardMode::None);
            window.set_exclusive_zone(exclusive_zone);
        }

        // 整个 Dock 内容按停靠方向动态居中；桌面模式系统区（托盘/状态/时钟）放在末尾（最下/最右）。
        let content_orientation = if vertical {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        };
        let center = gtk::CenterBox::new();
        center.set_orientation(content_orientation);
        center.add_css_class("dock-center");
        center.set_hexpand(true);
        center.set_vexpand(true);
        if vertical {
            center.set_size_request(DOCK_HEIGHT, -1);
        } else {
            center.set_size_request(-1, DOCK_HEIGHT);
        }
        let content = gtk::Box::new(content_orientation, 6);
        content.add_css_class("dock-frame");
        content.set_halign(gtk::Align::Center);
        content.set_valign(gtk::Align::Center);

        let start_button = gtk::Button::new();
        start_button.set_child(Some(&build_start_icon()));
        start_button.add_css_class("dock-button");
        start_button.add_css_class("dock-start");
        start_button.set_tooltip_text(Some("开始菜单"));
        let menu = Rc::clone(&start_menu);
        start_button.connect_clicked(move |_| menu.toggle());

        let overview_button = gtk::Button::new();
        overview_button.set_child(Some(&build_overview_icon()));
        overview_button.add_css_class("dock-button");
        overview_button.add_css_class("dock-overview");
        overview_button.set_tooltip_text(Some("多任务总览（可拖拽窗口换工作区）"));
        {
            let cmds = commands.clone();
            overview_button.connect_clicked(move |_| {
                if let Err(error) = cmds.try_send(AppCommand::ToggleOverview) {
                    warn!(%error, "从 Dock 打开 Overview 失败");
                }
            });
        }

        let pinned_box = gtk::Box::new(content_orientation, 4);
        pinned_box.add_css_class("dock-pinned");
        let windows_box = gtk::Box::new(content_orientation, 4);
        windows_box.add_css_class("dock-windows");

        // 拖动运行窗口图标时滑出，作为「移至新工作区」的拖放槽。
        let new_ws_drop = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        new_ws_drop.add_css_class("dock-ws-drop-new");
        new_ws_drop.set_halign(gtk::Align::Center);
        new_ws_drop.set_valign(gtk::Align::Center);
        new_ws_drop.set_tooltip_text(Some("拖到此处移至新工作区"));
        let new_ws_icon = gtk::Image::from_icon_name("list-add-symbolic");
        new_ws_icon.set_pixel_size(16);
        new_ws_icon.set_halign(gtk::Align::Center);
        new_ws_icon.set_valign(gtk::Align::Center);
        new_ws_drop.append(&new_ws_icon);

        let new_ws_revealer = gtk::Revealer::new();
        new_ws_revealer.set_transition_type(new_ws_transition_type(vertical));
        new_ws_revealer.set_transition_duration(NEW_WS_DROP_ANIM_MS);
        new_ws_revealer.set_reveal_child(false);
        new_ws_revealer.set_visible(false);
        new_ws_revealer.set_child(Some(&new_ws_drop));
        new_ws_revealer.connect_child_revealed_notify(|r| {
            if !r.is_child_revealed() && !r.reveals_child() {
                r.set_visible(false);
            }
        });

        content.append(&start_button);
        content.append(&overview_button);
        content.append(&pinned_box);
        content.append(&windows_box);
        content.append(&new_ws_revealer);
        center.set_center_widget(Some(&content));

        // ── 桌面模式末尾系统区：托盘（≤4+折叠） / 状态（≤3） / 时钟 ─────
        let system_area = gtk::Box::new(content_orientation, 6);
        system_area.add_css_class("dock-system-area");
        system_area.set_halign(gtk::Align::Center);
        system_area.set_valign(gtk::Align::Center);

        let tray_box = gtk::Box::new(content_orientation, 2);
        tray_box.add_css_class("dock-tray");
        tray_box.set_halign(gtk::Align::Center);
        tray_box.set_valign(gtk::Align::Center);
        tray_box.set_visible(false);

        let wifi_icon = gtk::Image::from_icon_name("network-wireless-signal-none-symbolic");
        wifi_icon.set_pixel_size(16);
        wifi_icon.add_css_class("status-icon");
        let bt_connected = Rc::new(Cell::new(false));
        let bluetooth_area = gtk::DrawingArea::new();
        bluetooth_area.add_css_class("status-icon");
        bluetooth_area.set_content_width(18);
        bluetooth_area.set_content_height(16);
        bluetooth_area.set_halign(gtk::Align::Center);
        bluetooth_area.set_valign(gtk::Align::Center);
        bluetooth_area.set_visible(false);
        {
            let connected = Rc::clone(&bt_connected);
            bluetooth_area.set_draw_func(move |area, cr, _w, _h| {
                draw_bluetooth_icon(area, cr, connected.get());
            });
        }
        let show_battery_pct = Rc::new(Cell::new(config.topbar.show_battery_percentage));
        let battery_pct = Rc::new(Cell::new(0u8));
        let battery_charging = Rc::new(Cell::new(false));
        let battery_area = gtk::DrawingArea::new();
        battery_area.add_css_class("status-icon");
        battery_area.set_content_width(32);
        battery_area.set_content_height(16);
        battery_area.set_halign(gtk::Align::Center);
        battery_area.set_valign(gtk::Align::Center);
        {
            let show_pct = Rc::clone(&show_battery_pct);
            let pct_cell = Rc::clone(&battery_pct);
            let charging_cell = Rc::clone(&battery_charging);
            battery_area.set_draw_func(move |area, cr, _w, _h| {
                draw_battery_icon(area, cr, pct_cell.get(), charging_cell.get(), show_pct.get());
            });
        }
        let status_box = gtk::Box::new(content_orientation, 4);
        status_box.add_css_class("dock-status");
        status_box.set_halign(gtk::Align::Center);
        status_box.set_valign(gtk::Align::Center);
        status_box.append(&wifi_icon);
        status_box.append(&bluetooth_area);
        status_box.append(&battery_area);

        let status_btn = gtk::Button::new();
        status_btn.add_css_class("dock-button");
        status_btn.add_css_class("dock-status-btn");
        status_btn.set_tooltip_text(Some("控制中心"));
        status_btn.set_child(Some(&status_box));
        {
            let cp = Rc::clone(&center_panel);
            let pop = Rc::clone(&calendar_popup);
            let sm = Rc::clone(&start_menu);
            status_btn.connect_clicked(move |_| {
                pop.hide();
                sm.close();
                cp.toggle(CenterPage::Control);
            });
        }

        let clock_label = gtk::Label::new(Some(""));
        clock_label.add_css_class("dock-clock-label");
        clock_label.set_justify(gtk::Justification::Center);
        clock_label.set_xalign(0.5);
        clock_label.set_halign(gtk::Align::Center);
        clock_label.set_valign(gtk::Align::Center);

        let clock_btn = gtk::Button::new();
        clock_btn.add_css_class("dock-button");
        clock_btn.add_css_class("dock-clock-btn");
        clock_btn.set_tooltip_text(Some("点击打开日历"));
        clock_btn.set_child(Some(&clock_label));
        {
            let pop = Rc::clone(&calendar_popup);
            let cp = Rc::clone(&center_panel);
            let sm = Rc::clone(&start_menu);
            clock_btn.connect_clicked(move |_| {
                cp.close();
                sm.close();
                pop.toggle();
            });
        }

        let notif_icon = gtk::Image::from_icon_name("preferences-system-notifications-symbolic");
        notif_icon.set_pixel_size(16);
        notif_icon.add_css_class("status-icon");
        let notif_dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        notif_dot.add_css_class("dock-notif-dot");
        notif_dot.set_halign(gtk::Align::End);
        notif_dot.set_valign(gtk::Align::Start);
        notif_dot.set_visible(false);
        let notif_overlay = gtk::Overlay::new();
        notif_overlay.set_child(Some(&notif_icon));
        notif_overlay.add_overlay(&notif_dot);
        let notif_btn = gtk::Button::new();
        notif_btn.add_css_class("dock-button");
        notif_btn.add_css_class("dock-notif-btn");
        notif_btn.set_tooltip_text(Some("通知中心"));
        notif_btn.set_child(Some(&notif_overlay));
        notif_btn.set_visible(false);
        {
            let cp = Rc::clone(&center_panel);
            let pop = Rc::clone(&calendar_popup);
            let sm = Rc::clone(&start_menu);
            notif_btn.connect_clicked(move |_| {
                pop.hide();
                sm.close();
                cp.toggle(CenterPage::Notifications);
            });
        }

        system_area.append(&tray_box);
        system_area.append(&notif_btn);
        system_area.append(&status_btn);
        system_area.append(&clock_btn);
        center.set_end_widget(Some(&system_area));
        // Overlay 浮影层：拖动 Dock 图标时在窗口内绘制跟手浮影，不依赖 Wayland 外部 DnD。
        let drag_overlay = gtk::Overlay::new();
        drag_overlay.set_child(Some(&center));
        let drag_layer = gtk::Fixed::new();
        drag_layer.set_can_target(false);
        drag_layer.set_halign(gtk::Align::Fill);
        drag_layer.set_valign(gtk::Align::Fill);
        drag_overlay.add_overlay(&drag_layer);

        // Revealer 负责呼出 / 折叠滑动动画；折叠后窗口高度为 0，不遮挡触控。
        let revealer = gtk::Revealer::new();
        revealer.set_transition_type(dock_transition_type(position));
        revealer.set_transition_duration(DOCK_ANIM_MS as u32);
        revealer.set_reveal_child(true);
        revealer.set_child(Some(&drag_overlay));
        window.set_child(Some(&revealer));

        // ── 平板模式隐藏 Dock 时的边缘提示条（点击也可直接呼出） ────────
        let hint_window = gtk::ApplicationWindow::new(app);
        hint_window.set_title(Some("PaPaPad Dock 提示条"));
        hint_window.set_decorated(false);
        hint_window.add_css_class("papapad-surface");
        hint_window.add_css_class("dock-hint-window");
        hint_window.add_css_class(theme_class);
        hint_window.set_visible(false);
        if layer_shell {
            hint_window.init_layer_shell();
            hint_window.set_namespace(Some("papapad-dock-hint"));
            hint_window.set_layer(Layer::Overlay);
            hint_window.set_keyboard_mode(KeyboardMode::None);
            hint_window.set_exclusive_zone(0);
            match config.dock.position {
                DockPosition::Bottom => {
                    hint_window.set_anchor(Edge::Bottom, true);
                    hint_window.set_margin(Edge::Bottom, 4);
                }
                DockPosition::Top => {
                    hint_window.set_anchor(Edge::Top, true);
                    hint_window.set_margin(Edge::Top, 4);
                }
                DockPosition::Left => {
                    hint_window.set_anchor(Edge::Left, true);
                    hint_window.set_margin(Edge::Left, 4);
                }
                DockPosition::Right => {
                    hint_window.set_anchor(Edge::Right, true);
                    hint_window.set_margin(Edge::Right, 4);
                }
            }
        }
        let hint_btn = gtk::Button::new();
        hint_btn.add_css_class("dock-edge-hint");
        hint_btn.add_css_class(if vertical {
            "is-vertical"
        } else {
            "is-horizontal"
        });
        let hint_bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        hint_bar.add_css_class("dock-edge-hint-bar");
        hint_bar.add_css_class(if vertical {
            "is-vertical"
        } else {
            "is-horizontal"
        });
        hint_bar.set_halign(gtk::Align::Center);
        hint_bar.set_valign(gtk::Align::Center);
        hint_btn.set_child(Some(&hint_bar));
        hint_btn.set_tooltip_text(Some("向内滑动或点击呼出 Dock"));
        hint_window.set_child(Some(&hint_btn));

        let ui = Rc::new(Self {
            window,
            hint_window,
            hint_btn: hint_btn.clone(),
            hint_bar,
            revealer,
            drag_overlay,
            drag_layer,
            center_box: center,
            content,
            pinned_box,
            windows_box,
            new_ws_revealer,
            new_ws_drop,
            system_area,
            tray_box,
            status_box,
            tray_anchors: RefCell::new(HashMap::new()),
            notif_btn,
            notif_dot,
            wifi_icon,
            bluetooth_area,
            bt_connected,
            battery_area,
            battery_pct,
            battery_charging,
            show_battery_pct,
            clock_label,
            start_menu,
            commands,
            pinned: RefCell::new(config.dock.pinned_apps.clone()),
            position: Cell::new(position),
            vertical: Cell::new(vertical),
            exclusive_zone,
            layer_shell,
            desktop: Cell::new(true),
            revealed: Cell::new(false),
            reveal_generation: Cell::new(0),
            active_drag: Rc::new(RefCell::new(None)),
            drop_layout: RefCell::new(DockDropLayout::default()),
            pending_refresh: Rc::new(RefCell::new(None)),
        });
        ui.refresh_clock(&config.topbar.clock_format);
        info!(
            ?position,
            layer_shell, "Dock 已创建（桌面模式常驻，平板模式隐藏）"
        );
        // 周期自愈：桌面模式下若 Dock 表面意外不可见（挂起/上电后丢失），主动重新 present。
        {
            let weak = Rc::downgrade(&ui);
            let _ = gtk::glib::timeout_add_local(Duration::from_secs(5), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.self_heal_tick();
                }
                gtk::glib::ControlFlow::Continue
            });
        }
        let weak = Rc::downgrade(&ui);
        hint_btn.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.reveal_temporarily();
            }
        });
        {
            let weak = Rc::downgrade(&ui);
            ui.revealer.connect_child_revealed_notify(move |revealer| {
                if let Some(ui) = weak.upgrade() {
                    ui.on_revealer_child_revealed(revealer.is_child_revealed());
                }
            });
        }
        let _ = WindowScope::AllWorkspaces;
        ui
    }

    pub fn set_form(self: &Rc<Self>, form: FormFactor) {
        let desktop = form == FormFactor::Desktop;
        self.desktop.set(desktop);
        self.window.remove_css_class("mode-desktop");
        self.window.remove_css_class("mode-tablet");
        self.window.add_css_class(form.css_class());
        self.bump_reveal_generation();
        if desktop {
            // 桌面模式：顶栏隐藏，Dock 内显示系统区（托盘 / 状态 / 时钟）。
            self.revealed.set(false);
            self.system_area.set_visible(true);
            self.hide_hint();
            if !self.window.get_visible() {
                self.window.present();
            }
            if !self.revealer.reveals_child() {
                self.revealer.set_reveal_child(true);
            }
        } else {
            // 平板模式：恢复顶栏，Dock 默认折叠且不显示系统区。
            self.revealed.set(false);
            self.system_area.set_visible(false);
            self.start_menu.close();
            if !self.window.get_visible() {
                // 首次进入平板：直接以折叠态映射，避免启动时闪出 Dock。
                self.revealer.set_reveal_child(false);
                self.window.present();
                self.show_hint();
            } else {
                self.collapse_visual();
            }
        }
        self.sync_exclusive_zone();
        info!(
            ?form,
            desktop,
            window_visible = self.window.get_visible(),
            hint_visible = self.hint_window.get_visible(),
            dock_revealed = self.revealer.is_child_revealed(),
            position = ?self.position.get(),
            "Dock 应用形态"
        );
    }

    /// 确保 Dock 表面处于映射状态（桌面自愈与显示器恢复都走这里）。
    pub fn ensure_visible(&self, reason: &str) {
        let was_visible = self.window.get_visible();
        let desktop = self.desktop.get();
        if desktop {
            self.system_area.set_visible(true);
            self.hide_hint();
            self.window.present();
            self.revealer.set_reveal_child(true);
        } else {
            // 平板下恢复被显示器休眠/系统恢复丢失的层表面：
            // 已折叠的 Dock 表面恢复映射并补回提示条，已呼出的则保持提示条隐藏。
            self.window.present();
            if self.revealed.get() {
                self.hide_hint();
            } else {
                self.show_hint();
            }
        }
        self.sync_exclusive_zone();
        info!(
            reason,
            was_visible,
            desktop,
            position = ?self.position.get(),
            "Dock 表面已重新 present"
        );
    }

    fn self_heal_tick(&self) {
        if !self.desktop.get() {
            return;
        }
        if !self.window.get_visible() || !self.revealer.reveals_child() {
            warn!(
                position = ?self.position.get(),
                "检测到桌面模式下 Dock 不可见，执行自愈 present"
            );
            self.ensure_visible("周期自愈");
        }
    }

    fn bump_reveal_generation(&self) -> u64 {
        let generation = self.reveal_generation.get() + 1;
        self.reveal_generation.set(generation);
        generation
    }

    /// Dock 实际占据屏幕空间时预留 `exclusive_zone`，让 niri 中的窗口自动退让。
    /// 桌面形态常驻预留；平板形态仅临时呼出期间预留，折叠后恢复 0。
    fn sync_exclusive_zone(&self) {
        if !self.layer_shell {
            return;
        }
        let zone = if self.desktop.get() || self.revealed.get() {
            self.exclusive_zone
        } else {
            0
        };
        self.window.set_exclusive_zone(zone);
    }

    fn show_hint(&self) {
        self.hint_window.present();
    }

    fn hide_hint(&self) {
        self.hint_window.set_visible(false);
    }

    /// Revealer 折叠完成后恢复边缘提示条；期间若重新呼出或切到桌面则跳过。
    fn on_revealer_child_revealed(&self, child_revealed: bool) {
        if !child_revealed && !self.desktop.get() && !self.revealed.get() {
            self.show_hint();
            info!("Dock 已折叠，恢复边缘提示条");
        }
    }

    /// 执行折叠动画：提示条先隐藏，Revealer 完全折叠后再由 `child-revealed` 回调恢复。
    fn collapse_visual(&self) {
        self.hide_hint();
        let animating = self.revealer.reveals_child() || self.revealer.is_child_revealed();
        self.revealer.set_reveal_child(false);
        if !animating {
            self.show_hint();
        }
    }

    pub fn is_revealed(&self) -> bool {
        self.revealed.get()
    }

    pub fn apply_contrast(&self, light_text: bool) {
        self.window.remove_css_class("text-on-dark");
        self.window.remove_css_class("text-on-light");
        self.window.add_css_class(if light_text {
            "text-on-dark"
        } else {
            "text-on-light"
        });
        self.bluetooth_area.queue_draw();
        self.battery_area.queue_draw();
    }

    pub fn set_theme_class(&self, class: &str) {
        self.window.remove_css_class("theme-light");
        self.window.remove_css_class("theme-dark");
        self.window.add_css_class(class);
        self.hint_window.remove_css_class("theme-light");
        self.hint_window.remove_css_class("theme-dark");
        self.hint_window.add_css_class(class);
    }

    pub fn set_solid_bg(&self, solid: bool) {
        if solid {
            self.window.add_css_class("has-solid-bg");
        } else {
            self.window.remove_css_class("has-solid-bg");
        }
        self.bluetooth_area.queue_draw();
        self.battery_area.queue_draw();
    }

    pub fn queue_draw(&self) {
        self.window.queue_draw();
    }

    pub fn refresh_notifications(&self, count: usize) {
        self.notif_btn.set_visible(count > 0);
        self.notif_dot.set_visible(count > 0);
        if count > 0 {
            self.notif_btn
                .set_tooltip_text(Some(&format!("通知中心（{count} 条未读）")));
        } else {
            self.notif_btn.set_tooltip_text(Some("通知中心"));
        }
    }

    pub fn apply_config(&self, config: &Config) {
        *self.pinned.borrow_mut() = config.dock.pinned_apps.clone();
        self.show_battery_pct
            .set(config.topbar.show_battery_percentage);
        let pos = config.dock.position;
        if self.position.get() != pos {
            self.position.set(pos);
            let vertical = matches!(pos, DockPosition::Left | DockPosition::Right);
            self.vertical.set(vertical);
            let orient = if vertical {
                gtk::Orientation::Vertical
            } else {
                gtk::Orientation::Horizontal
            };

            self.window.remove_css_class("dock-vertical");
            self.window.remove_css_class("dock-horizontal");
            self.window.add_css_class(if vertical {
                "dock-vertical"
            } else {
                "dock-horizontal"
            });
            self.revealer
                .set_transition_type(dock_transition_type(pos));
            self.new_ws_revealer
                .set_transition_type(new_ws_transition_type(vertical));

            self.center_box.set_orientation(orient);
            if vertical {
                self.center_box.set_size_request(DOCK_HEIGHT, -1);
            } else {
                self.center_box.set_size_request(-1, DOCK_HEIGHT);
            }
            self.content.set_orientation(orient);
            self.pinned_box.set_orientation(orient);
            self.windows_box.set_orientation(orient);
            self.system_area.set_orientation(orient);
            self.tray_box.set_orientation(orient);
            self.status_box.set_orientation(orient);

            let hint_dir_class = if vertical {
                "is-vertical"
            } else {
                "is-horizontal"
            };
            self.hint_btn.remove_css_class("is-vertical");
            self.hint_btn.remove_css_class("is-horizontal");
            self.hint_btn.add_css_class(hint_dir_class);
            self.hint_bar.remove_css_class("is-vertical");
            self.hint_bar.remove_css_class("is-horizontal");
            self.hint_bar.add_css_class(hint_dir_class);

            if self.layer_shell {
                for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                    self.window.set_anchor(edge, false);
                    self.hint_window.set_anchor(edge, false);
                    self.hint_window.set_margin(edge, 0);
                }
                match pos {
                    DockPosition::Bottom => {
                        self.window.set_anchor(Edge::Bottom, true);
                        self.window.set_anchor(Edge::Left, true);
                        self.window.set_anchor(Edge::Right, true);
                        self.hint_window.set_anchor(Edge::Bottom, true);
                        self.hint_window.set_margin(Edge::Bottom, 4);
                    }
                    DockPosition::Top => {
                        self.window.set_anchor(Edge::Top, true);
                        self.window.set_anchor(Edge::Left, true);
                        self.window.set_anchor(Edge::Right, true);
                        self.hint_window.set_anchor(Edge::Top, true);
                        self.hint_window.set_margin(Edge::Top, 4);
                    }
                    DockPosition::Left => {
                        self.window.set_anchor(Edge::Left, true);
                        self.window.set_anchor(Edge::Top, true);
                        self.window.set_anchor(Edge::Bottom, true);
                        self.hint_window.set_anchor(Edge::Left, true);
                        self.hint_window.set_margin(Edge::Left, 4);
                    }
                    DockPosition::Right => {
                        self.window.set_anchor(Edge::Right, true);
                        self.window.set_anchor(Edge::Top, true);
                        self.window.set_anchor(Edge::Bottom, true);
                        self.hint_window.set_anchor(Edge::Right, true);
                        self.hint_window.set_margin(Edge::Right, 4);
                    }
                }
            }
        }
        self.battery_area.queue_draw();
    }

    pub fn refresh_clock(&self, pattern: &str) {
        let now = Local::now();
        let text = if self.vertical.get() {
            now.format("%H:%M\n%-m/%-d").to_string()
        } else {
            format_clock(pattern, &now)
        };
        self.clock_label.set_text(&text);
    }

    pub fn refresh_status(&self, state: &AppState, show_battery_pct: bool) {
        self.wifi_icon.remove_css_class("status-icon-dim");
        if state.wifi.wired_connected {
            self.wifi_icon.set_visible(true);
            self.wifi_icon.set_icon_name(Some("network-wired-symbolic"));
            self.wifi_icon.set_tooltip_text(Some("有线网络已连接"));
        } else if let Some(ssid) = state.wifi.connected_ssid.as_deref() {
            let icon = if state.wifi.signal_pct >= 75 {
                "network-wireless-signal-excellent-symbolic"
            } else if state.wifi.signal_pct >= 50 {
                "network-wireless-signal-good-symbolic"
            } else if state.wifi.signal_pct >= 25 {
                "network-wireless-signal-ok-symbolic"
            } else {
                "network-wireless-signal-weak-symbolic"
            };
            self.wifi_icon.set_visible(true);
            self.wifi_icon.set_icon_name(Some(icon));
            self.wifi_icon
                .set_tooltip_text(Some(&format!("{ssid} · {}%", state.wifi.signal_pct)));
        } else {
            self.wifi_icon.set_visible(false);
        }

        if !state.bluetooth.powered {
            self.bluetooth_area.set_visible(false);
        } else {
            let connected = state.bluetooth.connected_devices > 0;
            self.bt_connected.set(connected);
            self.bluetooth_area.set_visible(true);
            self.bluetooth_area.queue_draw();
            if connected {
                self.bluetooth_area.set_tooltip_text(Some(&format!(
                    "蓝牙已开启 · 已连接 {} 台",
                    state.bluetooth.connected_devices
                )));
            } else {
                self.bluetooth_area.set_tooltip_text(Some("蓝牙已开启"));
            }
        }

        self.show_battery_pct.set(show_battery_pct);
        self.battery_pct.set(state.battery.pct);
        self.battery_charging.set(state.battery.charging);
        self.battery_area.queue_draw();
        self.battery_area
            .set_tooltip_text(Some(&format!("{}% · {}", state.battery.pct, state.battery.status)));
    }

    pub fn refresh_tray(&self, items: &[TrayItem], hidden_ids: &[String], tray_order: &[String]) {
        clear_box(&self.tray_box);
        self.tray_anchors.borrow_mut().clear();

        let mut visible_items: Vec<TrayItem> = items
            .iter()
            .filter(|item| item.status != "Passive" && !tray_item_is_hidden(&item.id, hidden_ids))
            .cloned()
            .collect();
        sort_tray_items(&mut visible_items, tray_order);
        if visible_items.is_empty() {
            self.tray_box.set_visible(false);
            return;
        }
        self.tray_box.set_visible(true);

        let all_visible_ids: Vec<String> =
            visible_items.iter().map(|item| item.id.clone()).collect();
        const MAX_INLINE: usize = 4;
        let (inline, overflow) = if visible_items.len() > MAX_INLINE {
            visible_items.split_at(MAX_INLINE)
        } else {
            (visible_items.as_slice(), &[][..])
        };
        for item in inline {
            let btn = build_tray_button(item, &all_visible_ids, self.commands.clone());
            self.tray_anchors
                .borrow_mut()
                .insert(item.key.clone(), btn.clone());
            self.tray_box.append(&btn);
        }
        if !overflow.is_empty() {
            let arrow_icon = match self.position.get() {
                DockPosition::Bottom => "pan-up-symbolic",
                DockPosition::Top => "pan-down-symbolic",
                DockPosition::Left => "pan-end-symbolic",
                DockPosition::Right => "pan-start-symbolic",
            };
            let overflow_btn = gtk::Button::from_icon_name(arrow_icon);
            overflow_btn.add_css_class("dock-button");
            overflow_btn.add_css_class("dock-tray-overflow");
            overflow_btn.set_tooltip_text(Some(&format!("更多托盘项（{}）", overflow.len())));
            for item in overflow {
                self.tray_anchors
                    .borrow_mut()
                    .insert(item.key.clone(), overflow_btn.clone());
            }
            let ov_items = overflow.to_vec();
            let ids = all_visible_ids.clone();
            let cmds = self.commands.clone();
            let anchor = overflow_btn.clone();
            overflow_btn.connect_clicked(move |_| {
                show_tray_popover(&anchor, &ov_items, &ids, cmds.clone());
            });
            self.tray_box.append(&overflow_btn);
        }
    }

    pub fn show_dbusmenu_popover(
        &self,
        key: &str,
        bus_name: &str,
        menu_path: &str,
        items: &[TrayMenuEntry],
    ) {
        if items.is_empty() {
            return;
        }
        let popover = gtk::Popover::new();
        popover.add_css_class("papapad-context-menu");
        popover.set_has_arrow(false);
        popover.set_autohide(true);

        if let Some(btn) = self.tray_anchors.borrow().get(key) {
            popover.set_parent(btn);
        } else {
            popover.set_parent(&self.tray_box);
        }

        let scroll = gtk::ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_propagate_natural_height(true);
        scroll.set_max_content_height(460);

        let list = gtk::Box::new(gtk::Orientation::Vertical, CONTEXT_MENU_LIST_SPACING);
        populate_dbusmenu_box(&list, items, bus_name, menu_path, &popover, &self.commands);

        scroll.set_child(Some(&list));
        popover.set_child(Some(&scroll));
        popover.connect_closed(|p| {
            p.unparent();
        });
        popover.popup();
    }

    pub fn set_material_class(&self, class: &str) {
        self.window.remove_css_class("material-glass");
        self.window.remove_css_class("material-mica");
        self.window.add_css_class(class);
    }

    pub fn set_pinned(&self, pinned: Vec<String>) {
        *self.pinned.borrow_mut() = pinned;
    }

    /// 平板下 Dock 默认折叠；从停靠边缘向内滑时滑出显示 4 秒（不占用 exclusive zone）。
    pub fn reveal_temporarily(self: &Rc<Self>) {
        if self.desktop.get() {
            return;
        }
        let generation = self.bump_reveal_generation();
        self.revealed.set(true);
        self.sync_exclusive_zone();
        self.hide_hint();
        // 无条件 present：显示器恢复后 GTK 可能仍认为窗口可见但 layer-shell 表面已丢失。
        self.window.present();
        if !self.revealer.reveals_child() {
            self.revealer.set_reveal_child(true);
            info!("平板边缘呼出 Dock（临时显示 4 秒）");
        } else {
            info!("平板 Dock 保持显示，临时显示延长 4 秒");
        }
        let weak = Rc::downgrade(self);
        let _ = gtk::glib::timeout_add_local_once(DOCK_TEMP_SHOW, move || {
            if let Some(ui) = weak.upgrade() {
                if ui.reveal_generation.get() == generation && !ui.desktop.get() {
                    ui.collapse_revealed();
                }
            }
        });
    }

    /// 折叠平板临时呼出的 Dock（滑动动画结束后恢复边缘提示条）。
    fn collapse_revealed(&self) {
        if self.desktop.get() {
            return;
        }
        self.revealed.set(false);
        self.sync_exclusive_zone();
        self.bump_reveal_generation();
        info!("Dock 临时显示结束，开始折叠");
        self.collapse_visual();
    }

    fn clear_all_drop_highlights(&self) {
        let layout = self.drop_layout.borrow();
        for slot in &layout.pinned_slots {
            clear_drop_indicator(&slot.widget);
        }
        for slot in &layout.window_slots {
            clear_drop_indicator(&slot.widget);
            slot.ws_group.remove_css_class("dock-ws-drop-hover");
        }
        for grp in &layout.ws_groups {
            grp.widget.remove_css_class("dock-ws-drop-hover");
        }
        self.new_ws_drop.remove_css_class("dock-ws-drop-hover");
    }

    fn ghost_coords(&self, drag: &ActiveDockDrag, px: f64, py: f64) -> (f64, f64) {
        let vertical = self.vertical.get();
        let overlay_cross = if vertical {
            self.drag_overlay.width() as f64
        } else {
            self.drag_overlay.height() as f64
        };
        if vertical {
            let clamped_x = (px - drag.ghost_w * 0.5)
                .clamp(0.0, (overlay_cross - drag.ghost_w).max(0.0));
            (clamped_x, py - drag.ghost_h * 0.5)
        } else {
            let clamped_y = (py - drag.ghost_h * 0.5)
                .clamp(0.0, (overlay_cross - drag.ghost_h).max(0.0));
            (px - drag.ghost_w * 0.5, clamped_y)
        }
    }

    fn resolve_target(&self, drag: &ActiveDockDrag, px: f64, py: f64) -> Option<ResolvedDropTarget> {
        let vertical = self.vertical.get();
        let (src_cross_start, src_cross_end) =
            widget_axis_range(&drag.source_widget, &self.drag_overlay, !vertical)?;
        let src_cross_center = (src_cross_start + src_cross_end) * 0.5;
        let (pos, cross_pos) = if vertical { (py, px) } else { (px, py) };
        if (cross_pos - src_cross_center).abs() > DRAG_CROSS_CANCEL_PX {
            return None;
        }

        let layout = self.drop_layout.borrow();
        match &drag.kind {
            ActiveDragKind::Pinned { index: src_idx, .. } => {
                let mut hit_slots = Vec::with_capacity(layout.pinned_slots.len());
                for (slot_idx, slot) in layout.pinned_slots.iter().enumerate() {
                    if let Some((start, end)) =
                        widget_axis_range(&slot.widget, &self.drag_overlay, vertical)
                    {
                        hit_slots.push((slot_idx, start, end));
                    }
                }
                let (slot_idx, after) = hit_test_pinned(&hit_slots, *src_idx, pos)?;
                let dst = layout.pinned_slots.get(slot_idx)?;
                Some(ResolvedDropTarget::Pinned {
                    dst_id: dst.desktop_id.clone(),
                    slot_idx,
                    after,
                })
            }
            ActiveDragKind::Window {
                workspace_id: src_ws,
                app_key: src_key,
                group_index: src_group_idx,
                ..
            } => {
                let mut win_items = Vec::with_capacity(layout.window_slots.len());
                for (slot_idx, slot) in layout.window_slots.iter().enumerate() {
                    if let Some((start, end)) =
                        widget_axis_range(&slot.widget, &self.drag_overlay, vertical)
                    {
                        win_items.push(WindowHitItem {
                            slot_idx,
                            workspace_id: slot.workspace_id,
                            app_key: slot.app_key.clone(),
                            group_index: slot.group_index,
                            first_pos: slot.first_pos,
                            start,
                            end,
                        });
                    }
                }
                let mut ws_ranges = Vec::with_capacity(layout.ws_groups.len());
                for grp in &layout.ws_groups {
                    if let Some((start, end)) =
                        widget_axis_range(&grp.widget, &self.drag_overlay, vertical)
                    {
                        ws_ranges.push((grp.workspace_id, start, end));
                    }
                }
                let new_ws_range = if self.new_ws_revealer.get_visible() {
                    widget_axis_range(&self.new_ws_drop, &self.drag_overlay, vertical)
                } else {
                    None
                };
                let windows_box_end =
                    widget_axis_range(&self.windows_box, &self.drag_overlay, vertical)
                        .map(|(_, end)| end);
                match hit_test_window(
                    &win_items,
                    &ws_ranges,
                    new_ws_range,
                    windows_box_end,
                    *src_ws,
                    src_key,
                    *src_group_idx,
                    pos,
                )? {
                    WindowHitResult::SameWorkspace {
                        slot_idx,
                        dst_col,
                        dst_tile,
                        after,
                    } => Some(ResolvedDropTarget::SameWorkspaceWindow {
                        slot_idx,
                        dst_col,
                        dst_tile,
                        after,
                    }),
                    WindowHitResult::OtherWorkspaceWindow {
                        workspace_id,
                        slot_idx,
                        target_column,
                        after,
                    } => Some(ResolvedDropTarget::OtherWorkspaceWindow {
                        workspace_id,
                        slot_idx,
                        target_column,
                        after,
                    }),
                    WindowHitResult::OtherWorkspaceGroup { workspace_id } => {
                        Some(ResolvedDropTarget::OtherWorkspaceGroup { workspace_id })
                    }
                    WindowHitResult::NewWorkspace => Some(ResolvedDropTarget::NewWorkspace),
                }
            }
        }
    }

    fn apply_drop_highlight(&self, target: Option<&ResolvedDropTarget>) {
        self.clear_all_drop_highlights();
        let Some(target) = target else {
            return;
        };
        let layout = self.drop_layout.borrow();
        match target {
            ResolvedDropTarget::Pinned { slot_idx, after, .. } => {
                if let Some(slot) = layout.pinned_slots.get(*slot_idx) {
                    set_drop_indicator(&slot.widget, *after);
                }
            }
            ResolvedDropTarget::SameWorkspaceWindow {
                slot_idx, after, ..
            } => {
                if let Some(slot) = layout.window_slots.get(*slot_idx) {
                    set_drop_indicator(&slot.widget, *after);
                }
            }
            ResolvedDropTarget::OtherWorkspaceWindow {
                slot_idx, after, ..
            } => {
                if let Some(slot) = layout.window_slots.get(*slot_idx) {
                    slot.ws_group.add_css_class("dock-ws-drop-hover");
                    set_drop_indicator(&slot.widget, *after);
                }
            }
            ResolvedDropTarget::OtherWorkspaceGroup { workspace_id } => {
                if let Some(grp) = layout
                    .ws_groups
                    .iter()
                    .find(|g| g.workspace_id == *workspace_id)
                {
                    grp.widget.add_css_class("dock-ws-drop-hover");
                }
            }
            ResolvedDropTarget::NewWorkspace => {
                self.new_ws_drop.add_css_class("dock-ws-drop-hover");
            }
        }
    }

    fn begin_drag(
        self: &Rc<Self>,
        source_widget: &gtk::Box,
        kind: ActiveDragKind,
        local_x: f64,
        local_y: f64,
    ) {
        if self.active_drag.borrow().is_some() {
            self.finish_drag();
        }
        let ghost = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        ghost.add_css_class("dock-button");
        ghost.add_css_class("dock-app");
        ghost.add_css_class("dock-drag-ghost");
        ghost.set_can_target(false);
        let ghost_w = source_widget.width().max(30) as f64;
        let ghost_h = source_widget.height().max(30) as f64;
        ghost.set_size_request(ghost_w as i32, ghost_h as i32);
        if let Some(icon_child) = source_widget.first_child() {
            let paintable = gtk::WidgetPaintable::new(Some(&icon_child));
            let picture = gtk::Picture::for_paintable(&paintable);
            picture.set_can_shrink(true);
            picture.set_halign(gtk::Align::Center);
            picture.set_valign(gtk::Align::Center);
            picture.set_size_request(icon_child.width().max(24), icon_child.height().max(24));
            ghost.append(&picture);
        }

        let is_window = matches!(kind, ActiveDragKind::Window { .. });
        if is_window {
            self.new_ws_revealer.set_visible(true);
            self.new_ws_revealer.set_reveal_child(true);
        }
        if !self.desktop.get() {
            self.bump_reveal_generation();
        }
        source_widget.add_css_class("dock-drag-source");

        let drag = ActiveDockDrag {
            source_widget: source_widget.clone(),
            ghost: ghost.clone(),
            ghost_w,
            ghost_h,
            kind: kind.clone(),
            last_target: None,
        };
        let (px, py) = source_widget
            .compute_point(
                &self.drag_overlay,
                &gtk::graphene::Point::new(local_x as f32, local_y as f32),
            )
            .map(|p| (p.x() as f64, p.y() as f64))
            .unwrap_or((ghost_w * 0.5, ghost_h * 0.5));
        let (gx, gy) = self.ghost_coords(&drag, px, py);
        self.drag_layer.put(&ghost, gx, gy);
        *self.active_drag.borrow_mut() = Some(drag);

        match kind {
            ActiveDragKind::Pinned { desktop_id, index } => {
                info!(desktop_id = %desktop_id, index, "开始拖动 Dock 固定应用图标");
            }
            ActiveDragKind::Window {
                workspace_id,
                app_key,
                group_index,
                ..
            } => {
                info!(workspace_id, app_key = %app_key, group_index, "开始拖动 Dock 窗口图标");
            }
        }
    }

    fn update_drag(self: &Rc<Self>, local_x: f64, local_y: f64) {
        let Some((px, py, target)) = ({
            let drag_ref = self.active_drag.borrow();
            let Some(drag) = drag_ref.as_ref() else {
                return;
            };
            let Some(pt) = drag.source_widget.compute_point(
                &self.drag_overlay,
                &gtk::graphene::Point::new(local_x as f32, local_y as f32),
            ) else {
                return;
            };
            let px = pt.x() as f64;
            let py = pt.y() as f64;
            let (gx, gy) = self.ghost_coords(drag, px, py);
            self.drag_layer.move_(&drag.ghost, gx, gy);
            let target = self.resolve_target(drag, px, py);
            Some((px, py, target))
        }) else {
            return;
        };
        let _ = (px, py);
        let changed = {
            let mut drag_ref = self.active_drag.borrow_mut();
            let Some(drag) = drag_ref.as_mut() else {
                return;
            };
            if drag.last_target != target {
                drag.last_target = target.clone();
                true
            } else {
                false
            }
        };
        if changed {
            self.apply_drop_highlight(target.as_ref());
        }
    }

    fn commit_drag(self: &Rc<Self>, local_x: f64, local_y: f64) {
        let (kind, target) = {
            let drag_ref = self.active_drag.borrow();
            let Some(drag) = drag_ref.as_ref() else {
                return;
            };
            let resolved = drag
                .source_widget
                .compute_point(
                    &self.drag_overlay,
                    &gtk::graphene::Point::new(local_x as f32, local_y as f32),
                )
                .and_then(|pt| self.resolve_target(drag, pt.x() as f64, pt.y() as f64))
                .or_else(|| drag.last_target.clone());
            (drag.kind.clone(), resolved)
        };

        if let Some(target) = target {
            match (kind, target) {
                (
                    ActiveDragKind::Pinned {
                        desktop_id: src_id, ..
                    },
                    ResolvedDropTarget::Pinned { dst_id, .. },
                ) => {
                    let snapshot = self.drop_layout.borrow().pinned_snapshot.clone();
                    if let Some(next) = reorder_pinned_ids(&snapshot, &src_id, &dst_id) {
                        info!(src = %src_id, dst = %dst_id, "Dock 固定应用拖拽重排");
                        if let Err(error) = self.commands.try_send(AppCommand::SetPinnedApps(next))
                        {
                            warn!(%error, "Dock 固定应用拖拽排序发送失败");
                        }
                    }
                }
                (
                    ActiveDragKind::Window {
                        workspace_id,
                        window_ids,
                        ..
                    },
                    ResolvedDropTarget::SameWorkspaceWindow {
                        dst_col, dst_tile, ..
                    },
                ) => {
                    info!(workspace_id, dst_col, dst_tile, "Dock 同工作区拖拽重排");
                    if let Err(error) = self.commands.try_send(AppCommand::ReorderWindowsInWorkspace {
                        window_ids,
                        target_column: dst_col,
                        target_tile: Some(dst_tile),
                    }) {
                        warn!(%error, workspace_id, "Dock 同工作区拖拽排序发送失败");
                    }
                }
                (
                    ActiveDragKind::Window { window_ids, .. },
                    ResolvedDropTarget::OtherWorkspaceWindow {
                        workspace_id,
                        target_column,
                        ..
                    },
                ) => {
                    info!(workspace_id, ?target_column, "Dock 跨工作区拖拽移动（按列定位）");
                    if let Err(error) = self.commands.try_send(AppCommand::MoveWindowsToWorkspace {
                        window_ids,
                        target_workspace_id: Some(workspace_id),
                        target_column,
                    }) {
                        warn!(%error, workspace_id, "Dock 跨工作区拖拽移动发送失败");
                    }
                }
                (
                    ActiveDragKind::Window { window_ids, .. },
                    ResolvedDropTarget::OtherWorkspaceGroup { workspace_id },
                ) => {
                    info!(workspace_id, "Dock 跨工作区拖拽移动");
                    if let Err(error) = self.commands.try_send(AppCommand::MoveWindowsToWorkspace {
                        window_ids,
                        target_workspace_id: Some(workspace_id),
                        target_column: None,
                    }) {
                        warn!(%error, workspace_id, "Dock 拖拽切换工作区失败");
                    }
                }
                (
                    ActiveDragKind::Window { window_ids, .. },
                    ResolvedDropTarget::NewWorkspace,
                ) => {
                    info!("Dock 拖拽移至新工作区");
                    if let Err(error) = self.commands.try_send(AppCommand::MoveWindowsToWorkspace {
                        window_ids,
                        target_workspace_id: None,
                        target_column: None,
                    }) {
                        warn!(%error, "Dock 拖拽移至新工作区失败");
                    }
                }
                _ => {}
            }
        }
        self.finish_drag();
    }

    fn finish_drag(self: &Rc<Self>) {
        self.clear_all_drop_highlights();
        if let Some(drag) = self.active_drag.borrow_mut().take() {
            drag.source_widget.remove_css_class("dock-drag-source");
            drag.ghost.unparent();
        }
        self.new_ws_drop.remove_css_class("dock-ws-drop-hover");
        self.new_ws_revealer.set_reveal_child(false);
        if !self.desktop.get() && self.revealed.get() {
            self.reveal_temporarily();
        }
        if let Some(state) = self.pending_refresh.borrow_mut().take() {
            let weak = Rc::downgrade(self);
            let _ = gtk::glib::idle_add_local_once(move || {
                if let Some(ui) = weak.upgrade() {
                    ui.refresh(&state);
                }
            });
        }
    }

    fn attach_item_gestures(
        self: &Rc<Self>,
        item: &gtk::Box,
        kind: ActiveDragKind,
        on_click: impl Fn() + 'static,
    ) {
        let drag_started = Rc::new(Cell::new(false));
        let start_x = Rc::new(Cell::new(0.0));
        let start_y = Rc::new(Cell::new(0.0));

        let drag = gtk::GestureDrag::new();
        drag.set_button(gtk::gdk::BUTTON_PRIMARY);
        {
            let started = Rc::clone(&drag_started);
            let sx = Rc::clone(&start_x);
            let sy = Rc::clone(&start_y);
            drag.connect_drag_begin(move |_, x, y| {
                started.set(false);
                sx.set(x);
                sy.set(y);
            });
        }
        {
            let started = Rc::clone(&drag_started);
            let sx = Rc::clone(&start_x);
            let sy = Rc::clone(&start_y);
            let weak = Rc::downgrade(self);
            let item_ref = item.clone();
            let kind_ref = kind;
            drag.connect_drag_update(move |gesture, ox, oy| {
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                if !started.get() {
                    let threshold = if ui.desktop.get() {
                        DRAG_THRESHOLD_DESKTOP_PX
                    } else {
                        DRAG_THRESHOLD_TABLET_PX
                    };
                    if ox.hypot(oy) < threshold {
                        return;
                    }
                    started.set(true);
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    ui.begin_drag(&item_ref, kind_ref.clone(), sx.get(), sy.get());
                }
                ui.update_drag(sx.get() + ox, sy.get() + oy);
            });
        }
        {
            let started = Rc::clone(&drag_started);
            let sx = Rc::clone(&start_x);
            let sy = Rc::clone(&start_y);
            let weak = Rc::downgrade(self);
            drag.connect_drag_end(move |_, ox, oy| {
                if started.replace(false) {
                    if let Some(ui) = weak.upgrade() {
                        ui.commit_drag(sx.get() + ox, sy.get() + oy);
                    }
                }
            });
        }
        {
            let started = Rc::clone(&drag_started);
            let weak = Rc::downgrade(self);
            drag.connect_cancel(move |_, _| {
                if started.replace(false) {
                    if let Some(ui) = weak.upgrade() {
                        ui.finish_drag();
                    }
                }
            });
        }
        item.add_controller(drag);

        let click = gtk::GestureClick::new();
        click.set_button(gtk::gdk::BUTTON_PRIMARY);
        {
            let started = Rc::clone(&drag_started);
            let active_drag = Rc::clone(&self.active_drag);
            let item_ref = item.clone();
            click.connect_released(move |_, _, x, y| {
                if started.get() || active_drag.borrow().is_some() {
                    return;
                }
                let w = item_ref.width() as f64;
                let h = item_ref.height() as f64;
                if x >= 0.0 && y >= 0.0 && x <= w && y <= h {
                    on_click();
                }
            });
        }
        item.add_controller(click);
    }

    pub fn refresh(self: &Rc<Self>, state: &AppState) {
        if self.active_drag.borrow().is_some() {
            *self.pending_refresh.borrow_mut() = Some(state.clone());
            return;
        }
        clear_box(&self.pinned_box);
        clear_box(&self.windows_box);
        let pinned_snapshot = self.pinned.borrow().clone();
        let mut next_layout = DockDropLayout {
            pinned_snapshot: pinned_snapshot.clone(),
            ..Default::default()
        };

        let mut pinned_idx: usize = 0;
        for desktop_id in &pinned_snapshot {
            let Some(app) = state.apps.iter().find(|app| &app.desktop_id == desktop_id) else {
                continue;
            };
            let current_idx = pinned_idx;
            pinned_idx += 1;
            let item = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            item.add_css_class("dock-button");
            item.add_css_class("dock-app");
            item.add_css_class("dock-pinned-app");
            item.set_halign(gtk::Align::Center);
            item.set_valign(gtk::Align::Center);
            item.set_tooltip_text(Some(&format!("{}（固定 · 可拖动排序）", app.name)));
            let icon = papapad_builtin_icon(desktop_id, 26)
                .unwrap_or_else(|| icon_widget(app.icon.as_deref(), &app.name));
            icon.set_halign(gtk::Align::Center);
            icon.set_valign(gtk::Align::Center);
            icon.set_hexpand(true);
            icon.set_vexpand(true);
            item.append(&icon);

            let commands = self.commands.clone();
            let id = desktop_id.clone();
            self.attach_item_gestures(
                &item,
                ActiveDragKind::Pinned {
                    desktop_id: desktop_id.clone(),
                    index: current_idx,
                },
                move || {
                    if let Err(error) = commands.try_send(AppCommand::LaunchApp {
                        desktop_id: id.clone(),
                    }) {
                        warn!(%error, desktop_id = %id, "从 Dock 启动应用失败");
                    }
                },
            );
            attach_dock_context_menu(
                item.upcast_ref(),
                self.commands.clone(),
                Rc::clone(&self.active_drag),
                Rc::downgrade(self),
                Some(desktop_id.clone()),
                true,
                Vec::new(),
            );

            next_layout.pinned_slots.push(PinnedSlot {
                desktop_id: desktop_id.clone(),
                widget: item.clone(),
            });
            self.pinned_box.append(&item);
        }

        self.pinned_box
            .set_visible(self.pinned_box.first_child().is_some());

        let orient = if self.vertical.get() {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        };
        let sep_orient = if self.vertical.get() {
            gtk::Orientation::Horizontal
        } else {
            gtk::Orientation::Vertical
        };

        // 按工作区分组展示窗口，不同工作区之间以细分隔线隔开。
        let mut workspaces: Vec<_> = state.niri.workspaces.iter().collect();
        workspaces.sort_by_key(|ws| (ws.idx, ws.id));

        let mut appended_any_group = false;
        for ws in workspaces {
            let mut groups: Vec<(String, Vec<&NiriWindow>)> = Vec::new();
            for window in &state.niri.windows {
                if window.workspace_id != Some(ws.id) {
                    continue;
                }
                let key = if window.app_id.is_empty() {
                    format!("#{}", window.id)
                } else {
                    window.app_id.clone()
                };
                match groups.iter_mut().find(|(existing, _)| *existing == key) {
                    Some((_, windows)) => windows.push(window),
                    None => groups.push((key, vec![window])),
                }
            }
            if groups.is_empty() {
                continue;
            }
            if appended_any_group {
                let sep = gtk::Separator::new(sep_orient);
                sep.add_css_class("dock-ws-sep");
                self.windows_box.append(&sep);
            }
            appended_any_group = true;

            let ws_group = gtk::Box::new(orient, 4);
            ws_group.add_css_class("dock-ws-group");
            if ws.is_focused {
                ws_group.add_css_class("is-current-ws");
            }
            next_layout.ws_groups.push(WorkspaceGroupSlot {
                workspace_id: ws.id,
                widget: ws_group.clone(),
            });

            for (group_idx, (key, windows)) in groups.into_iter().enumerate() {
                let first_pos = windows[0].pos_in_layout;
                let item = self.running_entry(state, ws.id, group_idx, &key, &windows);
                next_layout.window_slots.push(WindowSlot {
                    workspace_id: ws.id,
                    app_key: key,
                    group_index: group_idx,
                    first_pos,
                    widget: item.clone(),
                    ws_group: ws_group.clone(),
                });
                ws_group.append(&item);
            }
            self.windows_box.append(&ws_group);
        }
        *self.drop_layout.borrow_mut() = next_layout;
        self.windows_box.set_visible(appended_any_group);
        self.content.queue_resize();
    }

    fn running_entry(
        self: &Rc<Self>,
        state: &AppState,
        ws_id: u64,
        group_idx: usize,
        app_key: &str,
        windows: &[&NiriWindow],
    ) -> gtk::Box {
        let first = windows[0];
        let app = state
            .apps
            .iter()
            .find(|app| app_matches_window(app, first, app_key));
        let label = app
            .map(|app| app.name.clone())
            .unwrap_or_else(|| first.title.clone());
        let item = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        item.add_css_class("dock-button");
        item.add_css_class("dock-app");
        item.add_css_class("dock-window");
        item.set_halign(gtk::Align::Center);
        item.set_valign(gtk::Align::Center);
        if windows.iter().any(|window| window.is_focused) {
            item.add_css_class("dock-app-focused");
        }
        let count = windows.len();
        item.set_tooltip_text(Some(&if count > 1 {
            format!("{label} ×{count}（点击切换窗口 · 可拖动排序/换工作区）")
        } else {
            format!("{label}（点击跳转窗口 · 可拖动排序/换工作区）")
        }));

        let icon = papapad_builtin_icon(&first.app_id, 26)
            .unwrap_or_else(|| icon_widget(app.and_then(|app| app.icon.as_deref()), &label));
        if count > 1 {
            let overlay = gtk::Overlay::new();
            overlay.set_halign(gtk::Align::Center);
            overlay.set_valign(gtk::Align::Center);
            overlay.set_hexpand(true);
            overlay.set_vexpand(true);
            overlay.set_child(Some(&icon));
            let badge = gtk::Label::new(Some(&count.to_string()));
            badge.add_css_class("dock-app-count");
            badge.set_halign(gtk::Align::End);
            badge.set_valign(gtk::Align::Start);
            overlay.add_overlay(&badge);
            item.append(&overlay);
        } else {
            icon.set_halign(gtk::Align::Center);
            icon.set_valign(gtk::Align::Center);
            icon.set_hexpand(true);
            icon.set_vexpand(true);
            item.append(&icon);
        }

        let info = windows
            .iter()
            .map(|window| (window.id, window.is_focused))
            .collect::<Vec<_>>();
        let window_ids: Vec<u64> = windows.iter().map(|w| w.id).collect();
        let commands = self.commands.clone();
        self.attach_item_gestures(
            &item,
            ActiveDragKind::Window {
                workspace_id: ws_id,
                app_key: app_key.to_string(),
                group_index: group_idx,
                window_ids: window_ids.clone(),
            },
            move || {
                let focused = info.iter().position(|(_, is_focused)| *is_focused);
                let command = if let Some(index) = focused.filter(|_| info.len() > 1) {
                    let next = info[(index + 1) % info.len()];
                    Some(AppCommand::FocusWindow { id: next.0 })
                } else {
                    info.first()
                        .map(|(id, _)| AppCommand::FocusWindow { id: *id })
                };
                if let Some(command) = command {
                    if let Err(error) = commands.try_send(command) {
                        warn!(%error, "Dock 应用图标操作发送失败");
                    }
                }
            },
        );
        let matched_desktop_id = app.map(|a| a.desktop_id.clone());
        let is_pinned = matched_desktop_id
            .as_deref()
            .is_some_and(|id| self.pinned.borrow().iter().any(|p| p == id));
        attach_dock_context_menu(
            item.upcast_ref(),
            self.commands.clone(),
            Rc::clone(&self.active_drag),
            Rc::downgrade(self),
            matched_desktop_id,
            is_pinned,
            window_ids,
        );

        item
    }
}

fn attach_dock_context_menu(
    anchor: &gtk::Widget,
    commands: Sender<AppCommand>,
    active_drag: Rc<RefCell<Option<ActiveDockDrag>>>,
    dock_weak: std::rc::Weak<DockUi>,
    desktop_id: Option<String>,
    is_pinned: bool,
    window_ids: Vec<u64>,
) {
    let rc = gtk::GestureClick::new();
    rc.set_button(3);
    let anchor_rc = anchor.clone();
    let cmds_rc = commands.clone();
    let id_rc = desktop_id.clone();
    let wids_rc = window_ids.clone();
    let weak_rc = dock_weak.clone();
    rc.connect_pressed(move |_, _, _, _| {
        show_dock_context_menu(
            &anchor_rc,
            cmds_rc.clone(),
            weak_rc.clone(),
            id_rc.clone(),
            is_pinned,
            wids_rc.clone(),
        );
    });
    anchor.add_controller(rc);

    let lp = gtk::GestureLongPress::new();
    let anchor_lp = anchor.clone();
    let weak_lp = dock_weak;
    lp.connect_pressed(move |gesture, _, _| {
        if active_drag.borrow().is_some() {
            return;
        }
        gesture.set_state(gtk::EventSequenceState::Claimed);
        show_dock_context_menu(
            &anchor_lp,
            commands.clone(),
            weak_lp.clone(),
            desktop_id.clone(),
            is_pinned,
            window_ids.clone(),
        );
    });
    anchor.add_controller(lp);
}

fn show_dock_context_menu(
    anchor: &gtk::Widget,
    commands: Sender<AppCommand>,
    dock_weak: std::rc::Weak<DockUi>,
    desktop_id: Option<String>,
    is_pinned: bool,
    window_ids: Vec<u64>,
) {
    let has_windows = !window_ids.is_empty();
    let popover = gtk::Popover::new();
    popover.add_css_class("papapad-context-menu");
    popover.set_has_arrow(false);
    popover.set_autohide(true);
    popover.set_parent(anchor);

    let list = gtk::Box::new(gtk::Orientation::Vertical, CONTEXT_MENU_LIST_SPACING);

    if let Some(first_id) = window_ids.first().copied() {
        let max_btn =
            build_context_menu_item(Some("window-maximize-symbolic"), "最大列宽 / 最大化 / 恢复");
        let cmds = commands.clone();
        let pop = popover.clone();
        max_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(AppCommand::MaximizeWindow { id: first_id });
            pop.popdown();
        });
        list.append(&max_btn);

        let fs_btn = build_context_menu_item(Some("view-fullscreen-symbolic"), "全屏 / 退出全屏");
        let cmds = commands.clone();
        let pop = popover.clone();
        fs_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(AppCommand::FullscreenWindow { id: first_id });
            pop.popdown();
        });
        list.append(&fs_btn);

        let move_up_btn = build_context_menu_item(Some("go-up-symbolic"), "移至上一个工作区");
        let cmds = commands.clone();
        let pop = popover.clone();
        move_up_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(AppCommand::MoveWindowToWorkspaceUp { id: first_id });
            pop.popdown();
        });
        list.append(&move_up_btn);

        let move_down_btn = build_context_menu_item(Some("go-down-symbolic"), "移至下一个工作区");
        let cmds = commands.clone();
        let pop = popover.clone();
        move_down_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(AppCommand::MoveWindowToWorkspaceDown { id: first_id });
            pop.popdown();
        });
        list.append(&move_down_btn);
    }

    if has_windows && desktop_id.is_some() {
        let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
        sep.add_css_class("context-menu-separator");
        list.append(&sep);
    }

    if let Some(id) = desktop_id.clone() {
        let open_label = if has_windows {
            "打开新窗口"
        } else {
            "打开应用"
        };
        let open_btn = build_context_menu_item(Some("list-add-symbolic"), open_label);
        let cmds = commands.clone();
        let pop = popover.clone();
        open_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(AppCommand::LaunchApp {
                desktop_id: id.clone(),
            });
            pop.popdown();
        });
        list.append(&open_btn);

        let pin_btn = build_context_menu_item(
            Some("view-pin-symbolic"),
            if is_pinned {
                "从 Dock 取消固定"
            } else {
                "固定到 Dock"
            },
        );
        let cmds = commands.clone();
        let pin_id = desktop_id.clone().unwrap();
        let pop = popover.clone();
        pin_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(AppCommand::TogglePinApp {
                desktop_id: pin_id.clone(),
            });
            pop.popdown();
        });
        list.append(&pin_btn);
    }

    if has_windows {
        let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
        sep.add_css_class("context-menu-separator");
        list.append(&sep);

        let close_label = if window_ids.len() > 1 {
            format!("关闭全部窗口 ({})", window_ids.len())
        } else {
            "关闭窗口".to_string()
        };
        let close_btn = build_context_menu_item(Some("window-close-symbolic"), &close_label);
        close_btn.add_css_class("context-menu-danger");
        let cmds = commands.clone();
        let ids_to_close = window_ids.clone();
        let pop = popover.clone();
        close_btn.connect_clicked(move |_| {
            for id in &ids_to_close {
                let _ = cmds.try_send(AppCommand::CloseWindow { id: Some(*id) });
            }
            pop.popdown();
        });
        list.append(&close_btn);
    }

    if list.first_child().is_none() {
        popover.unparent();
        return;
    }

    popover.set_child(Some(&list));
    if let Some(ui) = dock_weak.upgrade() {
        if !ui.desktop.get() {
            // 打开上下文菜单期间暂停平板 Dock 自动折叠。
            ui.bump_reveal_generation();
        }
    }
    popover.connect_closed(move |pop| {
        pop.unparent();
        if let Some(ui) = dock_weak.upgrade() {
            if !ui.desktop.get() && ui.revealed.get() {
                ui.reveal_temporarily();
            }
        }
    });
    popover.popup();
}

fn build_start_icon() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(28);
    area.set_content_height(28);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.add_css_class("dock-start-icon");
    area.set_draw_func(|area, cr, width, height| {
        let color = area.color();
        let size = width.min(height) as f64;
        if size <= 0.0 {
            return;
        }
        let scale = size / 24.0;
        let ox = (width as f64 - size) * 0.5;
        let oy = (height as f64 - size) * 0.5;
        let _ = cr.save();
        cr.translate(ox, oy);
        cr.scale(scale, scale);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);

        // 主体颜色（随 CSS `.dock-start { color: ...; }` 实时变化）
        cr.set_source_rgba(
            color.red() as f64,
            color.green() as f64,
            color.blue() as f64,
            color.alpha() as f64,
        );
        // D · 切角弹跳 P（外扩铺满画布，与 26px App 图标齐平）：左斜竖杠
        cr.set_line_width(3.0);
        cr.move_to(8.4, 2.4);
        cr.line_to(5.2, 21.6);
        let _ = cr.stroke();

        // 切角弹跳大肚
        cr.set_line_width(2.8);
        cr.move_to(5.2, 5.0);
        cr.line_to(19.2, 2.0);
        cr.curve_to(20.4, 6.8, 18.8, 12.2, 14.0, 13.4);
        cr.line_to(4.6, 13.2);
        let _ = cr.stroke();

        // 右下平衡小墨点
        cr.set_source_rgba(
            color.red() as f64,
            color.green() as f64,
            color.blue() as f64,
            (color.alpha() as f64) * 0.72,
        );
        cr.new_sub_path();
        cr.arc(17.4, 19.6, 1.7, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        let _ = cr.restore();
    });
    area
}

/// 方案 C（niri 滚动列）手绘风格多任务总览图标，颜色随 `.dock-overview` CSS 实时变化。
fn build_overview_icon() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(28);
    area.set_content_height(28);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.add_css_class("dock-overview-icon");
    area.set_draw_func(|area, cr, width, height| {
        let color = area.color();
        let size = width.min(height) as f64;
        if size <= 0.0 {
            return;
        }
        let scale = size / 24.0;
        let ox = (width as f64 - size) * 0.5;
        let oy = (height as f64 - size) * 0.5;
        let r = color.red() as f64;
        let g = color.green() as f64;
        let b = color.blue() as f64;
        let a = color.alpha() as f64;

        let _ = cr.save();
        cr.translate(ox, oy);
        cr.scale(scale, scale);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);

        // 左侧探出的歪斜副列
        cr.set_source_rgba(r, g, b, a * 0.62);
        cr.set_line_width(2.4);
        cr.move_to(5.8, 6.2);
        cr.line_to(2.6, 7.0);
        cr.line_to(2.2, 18.2);
        cr.line_to(5.4, 17.6);
        let _ = cr.stroke();

        // 右侧探出的歪斜副列
        cr.move_to(18.8, 5.8);
        cr.line_to(21.6, 6.6);
        cr.line_to(20.8, 17.2);
        cr.line_to(18.2, 16.6);
        let _ = cr.stroke();

        // 中央加粗歪斜主列
        cr.set_source_rgba(r, g, b, a);
        cr.set_line_width(2.7);
        cr.move_to(7.8, 4.4);
        cr.line_to(16.8, 3.2);
        cr.line_to(15.6, 19.4);
        cr.line_to(6.8, 20.2);
        cr.close_path();
        let _ = cr.stroke();

        // 呼应开始菜单图标的手绘墨点
        cr.set_source_rgba(r, g, b, a * 0.72);
        cr.new_sub_path();
        cr.arc(11.6, 11.6, 1.4, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        let _ = cr.restore();
    });
    area
}

fn app_matches_window(app: &AppEntry, window: &NiriWindow, app_key: &str) -> bool {
    if let Some(class) = app.startup_wm_class.as_deref() {
        if class == app_key {
            return true;
        }
    }
    if app.desktop_id == app_key {
        return true;
    }
    if let Some(stem) = app.desktop_id.strip_suffix(".desktop") {
        if stem == app_key {
            return true;
        }
    }
    if !window.app_id.is_empty() {
        if app.desktop_id == format!("{}.desktop", window.app_id) {
            return true;
        }
    }
    false
}

pub(crate) fn papapad_builtin_icon(id: &str, size: i32) -> Option<gtk::Widget> {
    match id {
        "io.github.tomdan.papapad.settings" | "papapad-settings.desktop" => {
            Some(build_settings_icon(size).upcast())
        }
        "io.github.tomdan.papapad.calendar" | "papapad-calendar.desktop" => {
            Some(build_calendar_icon(size).upcast())
        }
        "io.github.tomdan.papapad.store" | "papapad-store.desktop" => {
            Some(build_store_icon(size).upcast())
        }
        _ => None,
    }
}

/// 方案 S1（歪扭小齿轮）手绘风格设置图标，颜色随 `.dock-papapad-icon` CSS 实时变化。
fn build_settings_icon(size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(size);
    area.set_content_height(size);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.add_css_class("dock-papapad-icon");
    area.set_draw_func(|area, cr, width, height| {
        let color = area.color();
        let size = width.min(height) as f64;
        if size <= 0.0 {
            return;
        }
        let scale = size / 24.0;
        let ox = (width as f64 - size) * 0.5;
        let oy = (height as f64 - size) * 0.5;
        let r = color.red() as f64;
        let g = color.green() as f64;
        let b = color.blue() as f64;
        let a = color.alpha() as f64;

        let _ = cr.save();
        cr.translate(ox, oy);
        cr.scale(scale, scale);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);

        cr.set_source_rgba(r, g, b, a);
        cr.set_line_width(2.2);
        let pts: &[(f64, f64)] = &[
            (10.2, 3.2), (13.8, 2.8), (14.4, 5.6), (17.0, 6.8),
            (19.4, 5.2), (21.0, 8.4), (18.6, 10.6), (19.0, 13.4),
            (21.4, 15.2), (19.4, 18.4), (16.8, 17.0), (14.2, 18.6),
            (13.6, 21.4), (9.8, 21.0), (9.4, 18.2), (6.8, 16.8),
            (4.4, 18.4), (2.8, 15.0), (5.4, 13.0), (5.0, 10.0),
            (2.6, 8.2), (4.8, 5.0), (7.2, 6.6), (9.6, 5.2),
        ];
        cr.move_to(pts[0].0, pts[0].1);
        for &(x, y) in &pts[1..] {
            cr.line_to(x, y);
        }
        cr.close_path();
        let _ = cr.stroke();

        cr.set_line_width(2.4);
        cr.new_sub_path();
        cr.arc(11.6, 12.2, 3.0, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();

        cr.set_source_rgba(r, g, b, a * 0.65);
        cr.new_sub_path();
        cr.arc(12.4, 11.6, 0.9, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        let _ = cr.restore();
    });
    area
}

/// 方案 A4（歪嘴吃豆人）手绘风格应用中心图标，颜色随 `.dock-papapad-icon` CSS 实时变化。
pub(crate) fn build_store_icon(size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(size);
    area.set_content_height(size);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.add_css_class("dock-papapad-icon");
    area.set_draw_func(|area, cr, width, height| {
        let color = area.color();
        let size = width.min(height) as f64;
        if size <= 0.0 {
            return;
        }
        let scale = size / 24.0;
        let ox = (width as f64 - size) * 0.5;
        let oy = (height as f64 - size) * 0.5;
        let r = color.red() as f64;
        let g = color.green() as f64;
        let b = color.blue() as f64;
        let a = color.alpha() as f64;

        let _ = cr.save();
        cr.translate(ox, oy);
        cr.scale(scale, scale);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);

        // 歪嘴吃豆人外轮廓
        cr.set_source_rgba(r, g, b, a);
        cr.set_line_width(2.3);
        cr.move_to(15.6, 7.4);
        cr.line_to(10.6, 12.2);
        cr.line_to(16.2, 16.4);
        cr.curve_to(14.6, 19.6, 10.6, 21.0, 6.8, 19.8);
        cr.curve_to(3.4, 18.6, 1.9, 14.8, 2.8, 10.8);
        cr.curve_to(3.6, 6.4, 7.4, 3.6, 11.4, 4.2);
        cr.curve_to(13.2, 4.5, 14.8, 5.8, 15.6, 7.4);
        cr.close_path();
        let _ = cr.stroke();

        // 眼睛
        cr.set_source_rgba(r, g, b, a);
        cr.new_sub_path();
        cr.arc(9.6, 7.8, 1.15, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();

        // 前方三颗大小渐变的豆子
        cr.set_source_rgba(r, g, b, a * 0.62);
        cr.new_sub_path();
        cr.arc(15.8, 12.0, 1.1, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();

        cr.set_source_rgba(r, g, b, a * 0.72);
        cr.new_sub_path();
        cr.arc(18.8, 11.6, 1.45, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();

        cr.set_source_rgba(r, g, b, a);
        cr.new_sub_path();
        cr.arc(21.6, 12.2, 1.75, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();

        let _ = cr.restore();
    });
    area
}

/// 方案 C4（涂鸦点阵历）手绘风格日历图标，颜色随 `.dock-papapad-icon` CSS 实时变化。
fn build_calendar_icon(size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(size);
    area.set_content_height(size);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.add_css_class("dock-papapad-icon");
    area.set_draw_func(|area, cr, width, height| {
        let color = area.color();
        let size = width.min(height) as f64;
        if size <= 0.0 {
            return;
        }
        let scale = size / 24.0;
        let ox = (width as f64 - size) * 0.5;
        let oy = (height as f64 - size) * 0.5;
        let r = color.red() as f64;
        let g = color.green() as f64;
        let b = color.blue() as f64;
        let a = color.alpha() as f64;

        let _ = cr.save();
        cr.translate(ox, oy);
        cr.scale(scale, scale);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);

        cr.set_source_rgba(r, g, b, a);
        cr.set_line_width(2.5);
        cr.move_to(3.8, 6.4);
        cr.line_to(20.2, 4.6);
        cr.line_to(19.0, 20.0);
        cr.line_to(3.4, 19.2);
        cr.close_path();
        let _ = cr.stroke();

        cr.set_line_width(2.6);
        cr.move_to(3.8, 9.8);
        cr.line_to(19.8, 8.2);
        let _ = cr.stroke();

        cr.set_source_rgba(r, g, b, a * 0.58);
        for &(cx, cy) in &[(7.8, 13.2), (12.2, 12.8), (16.0, 12.2), (8.2, 16.6)] {
            cr.new_sub_path();
            cr.arc(cx, cy, 1.2, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        }

        cr.set_source_rgba(r, g, b, a);
        cr.new_sub_path();
        cr.arc(13.2, 16.0, 2.1, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        let _ = cr.restore();
    });
    area
}

fn icon_widget(icon: Option<&str>, fallback_text: &str) -> gtk::Widget {
    if let Some(icon) = icon.filter(|icon| !icon.is_empty()) {
        let image = if icon.starts_with('/') {
            gtk::Image::from_file(Path::new(icon))
        } else {
            gtk::Image::from_icon_name(icon)
        };
        image.set_pixel_size(26);
        image.upcast::<gtk::Widget>()
    } else {
        let first = fallback_text
            .chars()
            .find(|ch| !ch.is_whitespace())
            .unwrap_or('?');
        let label = gtk::Label::new(Some(&first.to_string()));
        label.add_css_class("dock-app-fallback");
        label.upcast::<gtk::Widget>()
    }
}

fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        child.unparent();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reorder_pinned_ids_handles_moves_and_skipped_entries() {
        let ids: Vec<String> = vec!["a", "uninstalled", "b", "c"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(
            reorder_pinned_ids(&ids, "a", "c"),
            Some(
                vec!["uninstalled", "b", "c", "a"]
                    .into_iter()
                    .map(String::from)
                    .collect()
            )
        );
        assert_eq!(
            reorder_pinned_ids(&ids, "c", "a"),
            Some(
                vec!["c", "a", "uninstalled", "b"]
                    .into_iter()
                    .map(String::from)
                    .collect()
            )
        );
        assert_eq!(
            reorder_pinned_ids(&ids, "b", "c"),
            Some(
                vec!["a", "uninstalled", "c", "b"]
                    .into_iter()
                    .map(String::from)
                    .collect()
            )
        );
        assert_eq!(reorder_pinned_ids(&ids, "b", "b"), None);
        assert_eq!(reorder_pinned_ids(&ids, "missing", "b"), None);
        assert_eq!(reorder_pinned_ids(&ids, "b", "missing"), None);
    }

    #[test]
    fn hit_test_pinned_covers_moves_self_and_edge_snap() {
        let slots = [(0, 100.0, 138.0), (1, 142.0, 180.0), (2, 184.0, 222.0)];
        // Dragging item 0 forward onto item 2 -> after=true
        assert_eq!(hit_test_pinned(&slots, 0, 200.0), Some((2, true)));
        // Dragging item 2 backward onto item 0 -> after=false
        assert_eq!(hit_test_pinned(&slots, 2, 115.0), Some((0, false)));
        // Adjacent swap
        assert_eq!(hit_test_pinned(&slots, 1, 160.0), None);
        assert_eq!(hit_test_pinned(&slots, 1, 195.0), Some((2, true)));
        // Edge snapping
        assert_eq!(hit_test_pinned(&slots, 2, 85.0), Some((0, false)));
        assert_eq!(hit_test_pinned(&slots, 0, 85.0), None);
        assert_eq!(hit_test_pinned(&slots, 0, 240.0), Some((2, true)));
        assert_eq!(hit_test_pinned(&slots, 2, 240.0), None);
        // Far away returns None
        assert_eq!(hit_test_pinned(&slots, 1, 400.0), None);
    }

    #[test]
    fn hit_test_window_covers_same_ws_cross_ws_and_new_ws() {
        let items = vec![
            WindowHitItem {
                slot_idx: 0,
                workspace_id: 10,
                app_key: "a".into(),
                group_index: 0,
                first_pos: Some((1, 1)),
                start: 100.0,
                end: 138.0,
            },
            WindowHitItem {
                slot_idx: 1,
                workspace_id: 10,
                app_key: "b".into(),
                group_index: 1,
                first_pos: Some((2, 1)),
                start: 142.0,
                end: 180.0,
            },
            WindowHitItem {
                slot_idx: 2,
                workspace_id: 10,
                app_key: "float".into(),
                group_index: 2,
                first_pos: None,
                start: 184.0,
                end: 222.0,
            },
            WindowHitItem {
                slot_idx: 3,
                workspace_id: 20,
                app_key: "c".into(),
                group_index: 0,
                first_pos: Some((1, 1)),
                start: 240.0,
                end: 278.0,
            },
        ];
        let groups = [(10, 96.0, 226.0), (20, 236.0, 290.0)];

        // Same workspace forward & backward
        assert_eq!(
            hit_test_window(&items, &groups, None, Some(290.0), 10, "a", 0, 160.0),
            Some(WindowHitResult::SameWorkspace {
                slot_idx: 1,
                dst_col: 2,
                dst_tile: 1,
                after: true,
            })
        );
        assert_eq!(
            hit_test_window(&items, &groups, None, Some(290.0), 10, "b", 1, 110.0),
            Some(WindowHitResult::SameWorkspace {
                slot_idx: 0,
                dst_col: 1,
                dst_tile: 1,
                after: false,
            })
        );
        // Self & floating ignored
        assert_eq!(
            hit_test_window(&items, &groups, None, Some(290.0), 10, "a", 0, 120.0),
            None
        );
        assert_eq!(
            hit_test_window(&items, &groups, None, Some(290.0), 10, "a", 0, 200.0),
            None
        );
        // Cross workspace: top half -> col 1, bottom half -> col 2
        assert_eq!(
            hit_test_window(&items, &groups, None, Some(290.0), 10, "a", 0, 250.0),
            Some(WindowHitResult::OtherWorkspaceWindow {
                workspace_id: 20,
                slot_idx: 3,
                target_column: Some(1),
                after: false,
            })
        );
        assert_eq!(
            hit_test_window(&items, &groups, None, Some(290.0), 10, "a", 0, 270.0),
            Some(WindowHitResult::OtherWorkspaceWindow {
                workspace_id: 20,
                slot_idx: 3,
                target_column: Some(2),
                after: true,
            })
        );
        // Cross workspace empty padding inside target group
        assert_eq!(
            hit_test_window(&items, &groups, None, Some(290.0), 10, "a", 0, 286.0),
            Some(WindowHitResult::OtherWorkspaceGroup { workspace_id: 20 })
        );
        // New workspace slot & trailing snap past windows_box_end
        assert_eq!(
            hit_test_window(
                &items,
                &groups,
                Some((298.0, 336.0)),
                Some(290.0),
                10,
                "a",
                0,
                310.0,
            ),
            Some(WindowHitResult::NewWorkspace)
        );
        assert_eq!(
            hit_test_window(&items, &groups, None, Some(290.0), 10, "a", 0, 340.0),
            Some(WindowHitResult::NewWorkspace)
        );
    }
}

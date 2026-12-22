//! Dock 最简原型（图标版）：居中、透明背景。
//! 内容只有：开始按钮 + 手动固定的快捷方式 + 当前开启的软件。
//! 开启的软件只显示图标，同一 app_id 的多个窗口折叠为一个图标并用数字角标表示数量。
//!
//! 图标点击语义（保留最小化能力）：
//! - 该应用只有 1 个窗口且已聚焦 → 最小化到 `papapad-minimized`
//! - 该应用有多个窗口 → 依次切换；遇到最小化的窗口则恢复它
//! - 没有聚焦窗口 → 聚焦该应用的一个普通窗口；若全部已最小化 → 恢复第一个
//! 最小化后的应用仍显示图标（带数量），再次点击可恢复。

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::warn;

use crate::core::config::{Config, DockPosition, WindowScope};
use crate::core::state::{AppEntry, AppState, FormFactor, NiriWindow};
use crate::protocol::AppCommand;
use crate::ui::metrics::DOCK_HEIGHT;
use crate::ui::start_menu::StartMenuUi;

pub struct DockUi {
    window: gtk::ApplicationWindow,
    pinned_box: gtk::Box,
    windows_box: gtk::Box,
    start_menu: Rc<StartMenuUi>,
    commands: Sender<AppCommand>,
    pinned: RefCell<Vec<String>>,
    all_workspaces: bool,
    exclusive_zone: i32,
    layer_shell: bool,
    visible: Cell<bool>,
    reveal_generation: Cell<u64>,
}

impl DockUi {
    pub fn new(
        app: &gtk::Application,
        commands: Sender<AppCommand>,
        start_menu: Rc<StartMenuUi>,
        config: &Config,
        theme_class: &str,
    ) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad Dock"));
        window.set_decorated(false);
        window.set_resizable(false);
        let position = config.dock.position;
        let vertical = matches!(position, DockPosition::Left | DockPosition::Right);
        let (default_width, default_height) = if vertical {
            (DOCK_HEIGHT, 1042)
        } else {
            (1563, DOCK_HEIGHT)
        };
        window.set_default_size(default_width, default_height);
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

        // 整个 Dock 内容水平居中；容器本身透明，与 TopBar 一致。
        let center = gtk::CenterBox::new();
        center.add_css_class("dock-center");
        center.set_hexpand(true);
        let content_orientation = if vertical {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        };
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

        let pinned_box = gtk::Box::new(content_orientation, 4);
        pinned_box.add_css_class("dock-pinned");
        let windows_box = gtk::Box::new(content_orientation, 4);
        windows_box.add_css_class("dock-windows");

        content.append(&start_button);
        content.append(&pinned_box);
        content.append(&windows_box);
        center.set_center_widget(Some(&content));
        window.set_child(Some(&center));

        Rc::new(Self {
            window,
            pinned_box,
            windows_box,
            start_menu,
            commands,
            pinned: RefCell::new(config.dock.pinned_apps.clone()),
            all_workspaces: config.dock.window_scope == WindowScope::AllWorkspaces,
            exclusive_zone,
            layer_shell,
            visible: Cell::new(true),
            reveal_generation: Cell::new(0),
        })
    }

    pub fn set_form(&self, form: FormFactor) {
        let desktop = form == FormFactor::Desktop;
        self.visible.set(desktop);
        self.window.remove_css_class("mode-desktop");
        self.window.remove_css_class("mode-tablet");
        self.window.add_css_class(form.css_class());
        if self.layer_shell {
            self.window
                .set_exclusive_zone(if desktop { self.exclusive_zone } else { 0 });
        }
        if desktop {
            // 首次必须在 TopBar 之后 present，这样同为 Top 层的两个 exclusive 表面
            // 在顶部停靠时顺序才是 TopBar 在上、Dock 在其下。
            if !self.window.get_visible() {
                self.window.present();
            }
        } else {
            self.window.set_visible(false);
            self.start_menu.close();
        }
    }

    pub fn apply_contrast(&self, light_text: bool) {
        self.window.remove_css_class("text-on-dark");
        self.window.remove_css_class("text-on-light");
        self.window.add_css_class(if light_text {
            "text-on-dark"
        } else {
            "text-on-light"
        });
    }

    pub fn set_theme_class(&self, class: &str) {
        self.window.remove_css_class("theme-light");
        self.window.remove_css_class("theme-dark");
        self.window.add_css_class(class);
    }

    pub fn set_material_class(&self, class: &str) {
        self.window.remove_css_class("material-glass");
        self.window.remove_css_class("material-mica");
        self.window.add_css_class(class);
    }

    pub fn set_pinned(&self, pinned: Vec<String>) {
        *self.pinned.borrow_mut() = pinned;
    }

    /// Tablet 下 Dock 默认隐藏；从底边向内滑时临时显示 4 秒（不占用 exclusive zone）。
    pub fn reveal_temporarily(self: &Rc<Self>) {
        if self.visible.get() {
            return;
        }
        let generation = self.reveal_generation.get() + 1;
        self.reveal_generation.set(generation);
        self.window.present();
        let weak = Rc::downgrade(self);
        let _ = gtk::glib::timeout_add_local_once(std::time::Duration::from_secs(4), move || {
            if let Some(ui) = weak.upgrade() {
                if ui.reveal_generation.get() == generation && !ui.visible.get() {
                    ui.window.set_visible(false);
                }
            }
        });
    }

    pub fn refresh(&self, state: &AppState) {
        clear_box(&self.pinned_box);
        let pinned_snapshot = self.pinned.borrow().clone();
        for desktop_id in &pinned_snapshot {
            let Some(app) = state.apps.iter().find(|app| &app.desktop_id == desktop_id) else {
                continue;
            };
            let button = gtk::Button::new();
            button.add_css_class("dock-button");
            button.add_css_class("dock-app");
            button.add_css_class("dock-pinned-app");
            button.set_tooltip_text(Some(&format!("{}（固定）", app.name)));
            button.set_child(Some(&icon_widget(app.icon.as_deref(), &app.name)));
            let commands = self.commands.clone();
            let id = desktop_id.clone();
            button.connect_clicked(move |_| {
                if let Err(error) = commands.try_send(AppCommand::LaunchApp {
                    desktop_id: id.clone(),
                }) {
                    warn!(%error, desktop_id = %id, "从 Dock 启动应用失败");
                }
            });
            attach_dock_context_menu(
                &button,
                self.commands.clone(),
                Some(desktop_id.clone()),
                true,
                None,
            );
            self.pinned_box.append(&button);
        }

        clear_box(&self.windows_box);
        let focused_workspace_id = state
            .niri
            .workspaces
            .iter()
            .find(|workspace| workspace.is_focused)
            .map(|workspace| workspace.id);

        // 只把当前工作区的普通窗口纳入；最小化的窗口（无论原工作区）仍保留在 Dock 里。
        let mut groups: Vec<(String, Vec<&NiriWindow>)> = Vec::new();
        for window in &state.niri.windows {
            if !window.is_minimized {
                let in_scope = self.all_workspaces || window.workspace_id == focused_workspace_id;
                if !in_scope {
                    continue;
                }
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

        for (key, windows) in groups {
            self.windows_box
                .append(&self.running_entry(state, &key, &windows));
        }
    }

    fn running_entry(
        &self,
        state: &AppState,
        app_key: &str,
        windows: &[&NiriWindow],
    ) -> gtk::Button {
        let first = windows[0];
        let app = state
            .apps
            .iter()
            .find(|app| app_matches_window(app, first, app_key));
        let label = app
            .map(|app| app.name.clone())
            .unwrap_or_else(|| first.title.clone());
        let button = gtk::Button::new();
        button.add_css_class("dock-button");
        button.add_css_class("dock-app");
        button.add_css_class("dock-window");
        if windows.iter().any(|window| window.is_focused) {
            button.add_css_class("dock-app-focused");
        }
        if windows.iter().all(|window| window.is_minimized) {
            button.add_css_class("dock-app-minimized");
        }
        let count = windows.len();
        button.set_tooltip_text(Some(&if count > 1 {
            format!("{label} ×{count}（点击依次切换）")
        } else {
            format!("{label}（点击聚焦 / 再点最小化）")
        }));

        let icon = icon_widget(app.and_then(|app| app.icon.as_deref()), &label);
        if count > 1 {
            let overlay = gtk::Overlay::new();
            overlay.set_child(Some(&icon));
            let badge = gtk::Label::new(Some(&count.to_string()));
            badge.add_css_class("dock-app-count");
            badge.set_halign(gtk::Align::End);
            badge.set_valign(gtk::Align::Start);
            overlay.add_overlay(&badge);
            button.set_child(Some(&overlay));
        } else {
            button.set_child(Some(&icon));
        }

        let info = windows
            .iter()
            .map(|window| (window.id, window.is_focused, window.is_minimized))
            .collect::<Vec<_>>();
        let commands = self.commands.clone();
        button.connect_clicked(move |_| {
            let focused = info.iter().position(|(_, is_focused, _)| *is_focused);
            let command = if let Some(index) = focused {
                if info.len() == 1 {
                    Some(AppCommand::MinimizeWindow { id: info[0].0 })
                } else {
                    let next = info[(index + 1) % info.len()];
                    if next.2 {
                        Some(AppCommand::RestoreWindow { id: next.0 })
                    } else {
                        Some(AppCommand::FocusWindow { id: next.0 })
                    }
                }
            } else if let Some((id, _, false)) = info.iter().find(|(_, _, minimized)| !*minimized) {
                Some(AppCommand::FocusWindow { id: *id })
            } else {
                info.first()
                    .map(|(id, _, _)| AppCommand::RestoreWindow { id: *id })
            };
            if let Some(command) = command {
                if let Err(error) = commands.try_send(command) {
                    warn!(%error, "Dock 应用图标操作发送失败");
                }
            }
        });
        let matched_desktop_id = app.map(|a| a.desktop_id.clone());
        let is_pinned = matched_desktop_id
            .as_deref()
            .is_some_and(|id| self.pinned.borrow().iter().any(|p| p == id));
        let toggle_win_cmd = if windows.iter().all(|w| w.is_minimized) {
            Some(AppCommand::RestoreWindow { id: first.id })
        } else {
            Some(AppCommand::MinimizeWindow { id: first.id })
        };
        attach_dock_context_menu(
            &button,
            self.commands.clone(),
            matched_desktop_id,
            is_pinned,
            toggle_win_cmd,
        );
        button
    }
}

fn attach_dock_context_menu(
    button: &gtk::Button,
    commands: Sender<AppCommand>,
    desktop_id: Option<String>,
    is_pinned: bool,
    window_action: Option<AppCommand>,
) {
    let rc = gtk::GestureClick::new();
    rc.set_button(3);
    let btn_rc = button.clone();
    let cmds_rc = commands.clone();
    let id_rc = desktop_id.clone();
    let win_rc = window_action.clone();
    rc.connect_pressed(move |_, _, _, _| {
        show_dock_context_menu(&btn_rc, cmds_rc.clone(), id_rc.clone(), is_pinned, win_rc.clone());
    });
    button.add_controller(rc);

    let lp = gtk::GestureLongPress::new();
    let btn_lp = button.clone();
    lp.connect_pressed(move |_, _, _| {
        show_dock_context_menu(
            &btn_lp,
            commands.clone(),
            desktop_id.clone(),
            is_pinned,
            window_action.clone(),
        );
    });
    button.add_controller(lp);
}

fn show_dock_context_menu(
    anchor: &gtk::Button,
    commands: Sender<AppCommand>,
    desktop_id: Option<String>,
    is_pinned: bool,
    window_action: Option<AppCommand>,
) {
    let popover = gtk::Popover::new();
    popover.add_css_class("papapad-context-menu");
    popover.set_has_arrow(false);
    popover.set_autohide(true);
    popover.set_parent(anchor);

    let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
    list.set_margin_top(4);
    list.set_margin_bottom(4);
    list.set_margin_start(4);
    list.set_margin_end(4);

    if let Some(id) = desktop_id.clone() {
        let open_label = if window_action.is_some() {
            "打开新窗口"
        } else {
            "打开应用"
        };
        let open_btn = gtk::Button::with_label(open_label);
        open_btn.add_css_class("context-menu-item");
        let cmds = commands.clone();
        let pop = popover.clone();
        open_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(AppCommand::LaunchApp {
                desktop_id: id.clone(),
            });
            pop.popdown();
        });
        list.append(&open_btn);

        let pin_btn = gtk::Button::with_label(if is_pinned {
            "从 Dock 取消固定"
        } else {
            "固定到 Dock"
        });
        pin_btn.add_css_class("context-menu-item");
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

    if let Some(cmd) = window_action {
        let label = match cmd {
            AppCommand::RestoreWindow { .. } => "恢复窗口",
            _ => "最小化窗口",
        };
        let win_btn = gtk::Button::with_label(label);
        win_btn.add_css_class("context-menu-item");
        let cmds = commands;
        let pop = popover.clone();
        win_btn.connect_clicked(move |_| {
            let _ = cmds.try_send(cmd.clone());
            pop.popdown();
        });
        list.append(&win_btn);
    }

    popover.set_child(Some(&list));
    popover.connect_closed(|pop| {
        pop.unparent();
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

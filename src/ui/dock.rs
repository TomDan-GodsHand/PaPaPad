//! Dock 最简原型：默认底部，桌面常驻、平板隐藏。
//! 提供开始按钮、Overview、固定应用、当前工作区窗口条带以及最小化/恢复。

use std::cell::Cell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::warn;

use crate::core::config::{Config, WindowScope};
use crate::core::state::{AppState, FormFactor, NiriWindow};
use crate::protocol::AppCommand;
use crate::ui::metrics::DOCK_HEIGHT;
use crate::ui::start_menu::StartMenuUi;

pub struct DockUi {
    window: gtk::ApplicationWindow,
    pinned_box: gtk::Box,
    windows_box: gtk::Box,
    workspace_label: gtk::Label,
    start_menu: Rc<StartMenuUi>,
    commands: Sender<AppCommand>,
    pinned: Vec<String>,
    all_workspaces: bool,
    layer_shell: bool,
    visible: Cell<bool>,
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
        window.set_default_size(1563, DOCK_HEIGHT);
        window.add_css_class("papapad-surface");
        window.add_css_class("dock-window");
        window.add_css_class("mode-desktop");
        window.add_css_class(theme_class);

        let layer_shell = gtk4_layer_shell::is_supported();
        if layer_shell {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-dock"));
            window.set_layer(Layer::Top);
            window.set_anchor(Edge::Bottom, true);
            window.set_anchor(Edge::Left, true);
            window.set_anchor(Edge::Right, true);
            window.set_keyboard_mode(KeyboardMode::None);
            window.set_exclusive_zone(DOCK_HEIGHT);
        }

        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.add_css_class("dock-frame");
        root.set_hexpand(true);
        root.set_valign(gtk::Align::Fill);

        let start_button = gtk::Button::with_label("开始");
        start_button.add_css_class("dock-button");
        start_button.add_css_class("dock-start");
        start_button.set_tooltip_text(Some("开始菜单"));
        let menu = Rc::clone(&start_menu);
        start_button.connect_clicked(move |_| menu.toggle());

        let overview_button = gtk::Button::with_label("Overview");
        overview_button.add_css_class("dock-button");
        overview_button.set_tooltip_text(Some("切换 niri Overview"));
        let commands_for_overview = commands.clone();
        overview_button.connect_clicked(move |_| {
            if let Err(error) = commands_for_overview.try_send(AppCommand::ToggleOverview) {
                warn!(%error, "发送 ToggleOverview 失败");
            }
        });

        let workspace_label = gtk::Label::new(Some("工作区 —"));
        workspace_label.add_css_class("dock-workspace");

        let pinned_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        pinned_box.add_css_class("dock-pinned");
        let windows_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        windows_box.add_css_class("dock-windows");
        windows_box.set_hexpand(true);

        root.append(&start_button);
        root.append(&overview_button);
        root.append(&workspace_label);
        root.append(&pinned_box);
        root.append(&windows_box);
        window.set_child(Some(&root));

        Rc::new(Self {
            window,
            pinned_box,
            windows_box,
            workspace_label,
            start_menu,
            commands,
            pinned: config.dock.pinned_apps.clone(),
            all_workspaces: config.dock.window_scope == WindowScope::AllWorkspaces,
            layer_shell,
            visible: Cell::new(true),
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
                .set_exclusive_zone(if desktop { DOCK_HEIGHT } else { 0 });
        }
        if desktop {
            self.window.present();
        } else {
            self.window.set_visible(false);
            self.start_menu.close();
        }
    }

    pub fn refresh(&self, state: &AppState) {
        let focused_workspace = state.niri.workspaces.iter().find(|w| w.is_focused);
        self.workspace_label.set_text(&match focused_workspace {
            Some(workspace) => format!("工作区 {}", workspace.idx),
            None => "工作区 —".to_string(),
        });
        let focused_workspace_id = focused_workspace.map(|workspace| workspace.id);

        clear_box(&self.pinned_box);
        for desktop_id in &self.pinned {
            let Some(app) = state.apps.iter().find(|app| &app.desktop_id == desktop_id) else {
                continue;
            };
            let button = gtk::Button::with_label(&app.name);
            button.add_css_class("dock-button");
            button.add_css_class("dock-pinned-app");
            button.set_tooltip_text(Some(desktop_id));
            let commands = self.commands.clone();
            let id = desktop_id.clone();
            button.connect_clicked(move |_| {
                if let Err(error) = commands.try_send(AppCommand::LaunchApp {
                    desktop_id: id.clone(),
                }) {
                    warn!(%error, desktop_id = %id, "从 Dock 启动应用失败");
                }
            });
            self.pinned_box.append(&button);
        }

        clear_box(&self.windows_box);
        for window in &state.niri.windows {
            if !window.is_minimized {
                let in_scope = self.all_workspaces || window.workspace_id == focused_workspace_id;
                if !in_scope {
                    continue;
                }
            }
            self.windows_box.append(&self.window_entry(window));
        }
    }

    fn window_entry(&self, window: &NiriWindow) -> gtk::Box {
        let entry = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        entry.add_css_class("dock-window-entry");
        let title = truncate_chars(&window.title, 14);
        let label = if window.is_minimized {
            format!("↺ {title}")
        } else {
            title
        };
        let main_button = gtk::Button::with_label(&label);
        main_button.add_css_class("dock-button");
        main_button.add_css_class("dock-window");
        if window.is_focused {
            main_button.add_css_class("dock-window-focused");
        }
        if window.is_minimized {
            main_button.add_css_class("dock-window-minimized");
        }
        main_button.set_tooltip_text(Some(&format!("{} · id {}", window.title, window.id)));
        let id = window.id;
        let minimized = window.is_minimized;
        let commands_for_main = self.commands.clone();
        main_button.connect_clicked(move |_| {
            let command = if minimized {
                AppCommand::RestoreWindow { id }
            } else {
                AppCommand::FocusWindow { id }
            };
            if let Err(error) = commands_for_main.try_send(command) {
                warn!(%error, id, "Dock 窗口操作发送失败");
            }
        });
        entry.append(&main_button);

        if !window.is_minimized {
            let minimize_button = gtk::Button::with_label("—");
            minimize_button.add_css_class("dock-button");
            minimize_button.add_css_class("dock-minimize");
            minimize_button.set_tooltip_text(Some("最小化到 papapad-minimized"));
            let commands_for_min = self.commands.clone();
            minimize_button.connect_clicked(move |_| {
                if let Err(error) = commands_for_min.try_send(AppCommand::MinimizeWindow { id }) {
                    warn!(%error, id, "发送 MinimizeWindow 失败");
                }
            });
            entry.append(&minimize_button);
        }
        entry
    }
}

fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        child.unparent();
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut short = text.chars().take(max.saturating_sub(1)).collect::<String>();
        short.push('…');
        short
    }
}

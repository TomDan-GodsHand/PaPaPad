//! 桌面空白处右键 / 长按菜单载体（`Layer::Bottom`，`namespace = "papapad-desktop"`）。
//!
//! 透明铺满整个屏幕位于壁纸（`awww-daemon`）之上、所有窗口之下：
//! - 鼠标右键或触屏长按空白桌面弹出 PaPaPad 统一风格的 `.papapad-context-menu`；
//! - 提供打开终端、所有应用、亮/暗主题切换、液态玻璃/云母材质切换、设置、锁屏、电源菜单。

use std::cell::Cell;
use std::process::Command;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::{info, warn};

use crate::core::config::SurfaceMaterial;
use crate::core::state::ThemeScheme;
use crate::protocol::AppCommand;
use crate::ui::power_menu::PowerMenuUi;
use crate::ui::start_menu::StartMenuUi;

pub struct DesktopMenuUi {
    window: gtk::ApplicationWindow,
    theme_class: Cell<&'static str>,
    material: Cell<SurfaceMaterial>,
}

impl DesktopMenuUi {
    pub fn new(
        app: &gtk::Application,
        commands: Sender<AppCommand>,
        start_menu: Rc<StartMenuUi>,
        power_menu: Rc<PowerMenuUi>,
        theme_class: &'static str,
        material: SurfaceMaterial,
    ) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad Desktop"));
        window.set_decorated(false);
        window.add_css_class("papapad-surface");
        window.add_css_class("desktop-window");
        window.add_css_class(theme_class);
        window.add_css_class(material.css_class());

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-desktop"));
            window.set_layer(Layer::Bottom);
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
        }

        let canvas = gtk::Box::new(gtk::Orientation::Vertical, 0);
        canvas.add_css_class("desktop-canvas");
        canvas.set_can_target(true);
        canvas.set_hexpand(true);
        canvas.set_vexpand(true);
        window.set_child(Some(&canvas));

        let ui = Rc::new(Self {
            window: window.clone(),
            theme_class: Cell::new(theme_class),
            material: Cell::new(material),
        });

        let right_click = gtk::GestureClick::new();
        right_click.set_button(3);
        right_click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let canvas_rc = canvas.clone();
        let win_rc = window.clone();
        let cmds_rc = commands.clone();
        let start_rc = Rc::clone(&start_menu);
        let power_rc = Rc::clone(&power_menu);
        let ui_rc = Rc::clone(&ui);
        right_click.connect_pressed(move |_, _, x, y| {
            info!(x, y, "桌面右键/长按菜单触发");
            show_desktop_menu(
                &win_rc,
                &canvas_rc,
                x,
                y,
                cmds_rc.clone(),
                Rc::clone(&start_rc),
                Rc::clone(&power_rc),
                ui_rc.theme_class.get(),
                ui_rc.material.get(),
            );
        });
        canvas.add_controller(right_click);

        let long_press = gtk::GestureLongPress::new();
        long_press.set_propagation_phase(gtk::PropagationPhase::Capture);
        let canvas_lp = canvas.clone();
        let win_lp = window.clone();
        let ui_lp = Rc::clone(&ui);
        long_press.connect_pressed(move |_, x, y| {
            info!(x, y, "桌面右键/长按菜单触发");
            show_desktop_menu(
                &win_lp,
                &canvas_lp,
                x,
                y,
                commands.clone(),
                Rc::clone(&start_menu),
                Rc::clone(&power_menu),
                ui_lp.theme_class.get(),
                ui_lp.material.get(),
            );
        });
        canvas.add_controller(long_press);

        resize_to_monitor(&window, &canvas);
        window.present();
        ui
    }

    pub fn set_theme_class(&self, class: &'static str) {
        self.theme_class.set(class);
        self.window.remove_css_class("theme-light");
        self.window.remove_css_class("theme-dark");
        self.window.add_css_class(class);
    }

    pub fn set_material_class(&self, material: SurfaceMaterial) {
        self.material.set(material);
        self.window.remove_css_class("material-glass");
        self.window.remove_css_class("material-mica");
        self.window.add_css_class(material.css_class());
    }
}

#[allow(clippy::too_many_arguments)]
fn show_desktop_menu(
    window: &gtk::ApplicationWindow,
    anchor: &gtk::Box,
    x: f64,
    y: f64,
    commands: Sender<AppCommand>,
    start_menu: Rc<StartMenuUi>,
    power_menu: Rc<PowerMenuUi>,
    theme_class: &'static str,
    material: SurfaceMaterial,
) {
    if gtk4_layer_shell::is_supported() {
        window.set_keyboard_mode(KeyboardMode::OnDemand);
    }
    let popover = gtk::Popover::new();
    popover.add_css_class("papapad-context-menu");
    popover.set_has_arrow(false);
    popover.set_autohide(true);
    popover.set_parent(anchor);
    popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(
        x.round() as i32,
        y.round() as i32,
        1,
        1,
    )));

    let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
    list.set_margin_top(6);
    list.set_margin_bottom(6);
    list.set_margin_start(6);
    list.set_margin_end(6);

    add_action(&list, &popover, "打开终端", || {
        spawn_terminal();
    });
    {
        let start = Rc::clone(&start_menu);
        add_action(&list, &popover, "所有应用", move || {
            start.toggle();
        });
    }

    add_separator(&list);

    let is_dark = theme_class == "theme-dark";
    let theme_label = if is_dark {
        "切换为亮色模式"
    } else {
        "切换为暗色模式"
    };
    {
        let cmds = commands.clone();
        let next = if is_dark {
            ThemeScheme::Light
        } else {
            ThemeScheme::Dark
        };
        add_action(&list, &popover, theme_label, move || {
            let _ = cmds.try_send(AppCommand::SetThemeScheme(next));
        });
    }

    let mat_label = match material {
        SurfaceMaterial::LiquidGlass => "切换为云母 (Mica)",
        SurfaceMaterial::Mica => "切换为液态玻璃",
    };
    {
        let cmds = commands.clone();
        let next = match material {
            SurfaceMaterial::LiquidGlass => SurfaceMaterial::Mica,
            SurfaceMaterial::Mica => SurfaceMaterial::LiquidGlass,
        };
        add_action(&list, &popover, mat_label, move || {
            let _ = cmds.try_send(AppCommand::SetSurfaceMaterial(next));
        });
    }

    add_action(&list, &popover, "PaPaPad 设置", || {
        spawn_settings();
    });

    add_separator(&list);

    {
        let cmds = commands.clone();
        add_action(&list, &popover, "锁定屏幕", move || {
            let _ = cmds.try_send(AppCommand::LockSession);
        });
    }
    {
        let power = Rc::clone(&power_menu);
        add_action(&list, &popover, "电源菜单", move || {
            power.open();
        });
    }

    popover.set_child(Some(&list));
    let win_close = window.clone();
    popover.connect_closed(move |p| {
        if gtk4_layer_shell::is_supported() {
            win_close.set_keyboard_mode(KeyboardMode::None);
        }
        p.unparent();
    });
    popover.popup();
}

fn resize_to_monitor(window: &gtk::ApplicationWindow, canvas: &gtk::Box) {
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let Some(monitor) = display
        .monitors()
        .item(0)
        .and_downcast::<gtk::gdk::Monitor>()
    else {
        return;
    };
    let geometry = monitor.geometry();
    window.set_default_size(geometry.width(), geometry.height());
    canvas.set_size_request(geometry.width(), geometry.height());
    info!(
        width = geometry.width(),
        height = geometry.height(),
        "DesktopMenu Layer::Bottom 已显示"
    );
}

fn add_action<F: Fn() + 'static>(list: &gtk::Box, popover: &gtk::Popover, label: &str, f: F) {
    let btn = gtk::Button::with_label(label);
    btn.add_css_class("context-menu-item");
    let pop = popover.clone();
    btn.connect_clicked(move |_| {
        pop.popdown();
        f();
    });
    list.append(&btn);
}

fn add_separator(list: &gtk::Box) {
    let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
    sep.add_css_class("context-menu-separator");
    list.append(&sep);
}

fn spawn_terminal() {
    let candidates = [
        "ghostty",
        "foot",
        "kitty",
        "alacritty",
        "wezterm",
        "kgx",
        "gnome-terminal",
    ];
    for bin in candidates {
        if Command::new(bin).spawn().is_ok() {
            return;
        }
    }
    warn!("未找到可用的终端模拟器");
}

fn spawn_settings() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if let Err(error) = Command::new(exe).arg("--settings").spawn() {
        warn!(%error, "启动 PaPaPad 设置失败");
    }
}

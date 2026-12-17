//! 旋转过渡：输出 transform 切换后短暂盖一层黑色再淡出，避免硬切。
//! 这是最简“旋转动画”原型（淡入淡出，不是真正的旋转位移动画）。

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

pub struct RotationFade {
    window: gtk::ApplicationWindow,
    generation: Cell<u64>,
}

impl RotationFade {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad Rotation Fade"));
        window.set_decorated(false);
        window.add_css_class("papapad-surface");
        window.add_css_class("rotation-fade-window");
        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-rotation-fade"));
            window.set_layer(Layer::Overlay);
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
        }
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("rotation-fade-root");
        root.set_hexpand(true);
        root.set_vexpand(true);
        window.set_child(Some(&root));
        Rc::new(Self {
            window,
            generation: Cell::new(0),
        })
    }

    pub fn play(self: &Rc<Self>) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        resize_to_monitor(&self.window);
        self.window.set_opacity(0.92);
        self.window.present();
        schedule_step(Rc::downgrade(self), generation, 20);
    }
}

fn schedule_step(weak: std::rc::Weak<RotationFade>, generation: u64, step: u32) {
    let _ = gtk::glib::timeout_add_local_once(Duration::from_millis(16), move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if ui.generation.get() != generation {
            return;
        }
        if step == 0 {
            ui.window.set_visible(false);
            ui.window.set_opacity(1.0);
            return;
        }
        let opacity = 0.92 * f64::from(step) / 20.0;
        ui.window.set_opacity(opacity);
        schedule_step(std::rc::Rc::downgrade(&ui), generation, step - 1);
    });
}

fn resize_to_monitor(window: &gtk::ApplicationWindow) {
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
}

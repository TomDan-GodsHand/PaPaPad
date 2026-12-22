//! 关机/重启过渡画面（应用内全屏 Overlay）：
//! 桌面点击关机/重启后立刻平滑淡入纯黑背景，并以 10fps 播放与 Plymouth 同款的
//! 「怪诞定格」手绘 PaPaPad 动画，待 niri 退出后由 Plymouth 关机动画无缝接管。

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tracing::{info, warn};

const FALLBACK_LOGO_PNG: &[u8] = include_bytes!("../../assets/logo.png");
const FRAME_COUNT: usize = 16;
const FRAME_INTERVAL_MS: u64 = 100; // 10fps 怪诞定格，与 Plymouth 主题一致

pub struct ShutdownSplashUi {
    window: gtk::ApplicationWindow,
    picture: gtk::Picture,
    frames: Rc<RefCell<Vec<gdk::Texture>>>,
    frame_idx: Rc<Cell<usize>>,
    shown: Rc<Cell<bool>>,
    animating: Rc<Cell<bool>>,
}

impl ShutdownSplashUi {
    pub fn new(app: &gtk::Application, theme_class: &str) -> Self {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad 关机过渡"));
        window.set_decorated(false);
        window.add_css_class("papapad-surface");
        window.add_css_class("shutdown-splash-window");
        window.add_css_class(theme_class);
        window.set_visible(false);
        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-shutdown-splash"));
            window.set_layer(Layer::Overlay);
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
        }

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("shutdown-splash-root");
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.set_halign(gtk::Align::Fill);
        root.set_valign(gtk::Align::Fill);

        let picture = gtk::Picture::new();
        picture.add_css_class("shutdown-splash-picture");
        picture.set_halign(gtk::Align::Center);
        picture.set_valign(gtk::Align::Center);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        picture.set_can_shrink(true);
        picture.set_content_fit(gtk::ContentFit::Contain);

        root.append(&picture);
        window.set_child(Some(&root));

        Self {
            window,
            picture,
            frames: Rc::new(RefCell::new(Vec::new())),
            frame_idx: Rc::new(Cell::new(0)),
            shown: Rc::new(Cell::new(false)),
            animating: Rc::new(Cell::new(false)),
        }
    }

    pub fn show(&self, action: &str) {
        self.ensure_frames_loaded();
        let (mon_w, mon_h) = monitor_geometry_size();
        if mon_w > 0 && mon_h > 0 {
            self.window.set_default_size(mon_w, mon_h);
            // 与 Plymouth 主题保持一致的视觉占比（屏幕宽度的 ~46%）
            let target_w = ((mon_w as f64) * 0.46).clamp(360.0, (mon_w - 80).max(360) as f64) as i32;
            let target_h = (target_w as f64 * 380.0 / 920.0) as i32;
            self.picture.set_size_request(target_w, target_h);
        } else {
            self.picture.set_size_request(620, 256);
        }

        if let Some(first) = self.frames.borrow().first() {
            self.picture.set_paintable(Some(first));
        }

        // 平滑淡入纯黑画面（220ms）
        self.window.set_opacity(0.0);
        self.window.present();
        let win_fade = self.window.clone();
        let fade_step = Rc::new(Cell::new(0u32));
        glib::timeout_add_local(Duration::from_millis(16), move || {
            let s = fade_step.get() + 1;
            fade_step.set(s);
            let alpha = (s as f64 / 12.0).min(1.0);
            win_fade.set_opacity(alpha);
            if alpha >= 1.0 {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });

        // 10fps 怪诞定格循环播放
        if !self.animating.replace(true) && self.frames.borrow().len() > 1 {
            let frames = Rc::clone(&self.frames);
            let idx = Rc::clone(&self.frame_idx);
            let picture = self.picture.clone();
            let animating = Rc::clone(&self.animating);
            glib::timeout_add_local(Duration::from_millis(FRAME_INTERVAL_MS), move || {
                if !animating.get() {
                    return glib::ControlFlow::Break;
                }
                let list = frames.borrow();
                if list.is_empty() {
                    return glib::ControlFlow::Break;
                }
                let next = (idx.get() + 1) % list.len();
                idx.set(next);
                picture.set_paintable(Some(&list[next]));
                glib::ControlFlow::Continue
            });
        }

        if !self.shown.replace(true) {
            info!(
                action,
                frames = self.frames.borrow().len(),
                "关机过渡动画已显示（怪诞定格 10fps）"
            );
        }
    }

    pub fn set_theme_class(&self, class: &str) {
        self.window.remove_css_class("theme-light");
        self.window.remove_css_class("theme-dark");
        self.window.add_css_class(class);
    }

    fn ensure_frames_loaded(&self) {
        if !self.frames.borrow().is_empty() {
            return;
        }
        let mut loaded = Vec::with_capacity(FRAME_COUNT);
        if let Some(dir) = find_frames_dir() {
            for i in 0..FRAME_COUNT {
                let path = dir.join(format!("loop-{i:02}.png"));
                match gdk::Texture::from_filename(&path) {
                    Ok(tex) => loaded.push(tex),
                    Err(err) => {
                        warn!(path = %path.display(), %err, "加载关机过渡帧失败");
                        break;
                    }
                }
            }
        }
        if loaded.is_empty() {
            let bytes = glib::Bytes::from_static(FALLBACK_LOGO_PNG);
            if let Ok(tex) = gdk::Texture::from_bytes(&bytes) {
                loaded.push(tex);
            }
        }
        *self.frames.borrow_mut() = loaded;
    }
}

fn find_frames_dir() -> Option<PathBuf> {
    let mut candidates = vec![PathBuf::from("/usr/share/plymouth/themes/papapad/frames")];
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(4) {
            candidates.push(ancestor.join("plymouth/papapad/frames"));
        }
    }
    candidates.push(PathBuf::from("plymouth/papapad/frames"));
    candidates
        .into_iter()
        .find(|dir| Path::new(&dir.join("loop-00.png")).exists())
}

fn monitor_geometry_size() -> (i32, i32) {
    let Some(display) = gdk::Display::default() else {
        return (0, 0);
    };
    let Some(monitor) = display
        .monitors()
        .item(0)
        .and_downcast::<gdk::Monitor>()
    else {
        return (0, 0);
    };
    let g = monitor.geometry();
    (g.width(), g.height())
}

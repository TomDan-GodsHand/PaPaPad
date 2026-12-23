//! PaPaPad 自研内置壁纸引擎（`Layer::Background`，`namespace = "papapad-wallpaper"`）。
//!
//! 替代外部 `awww-daemon`：
//! - 后台线程解码 PNG / JPEG / WebP，零阻塞 GTK 主线程；
//! - 支持 `crop`（填充裁剪）/ `fit`（适应居中）/ `stretch`（拉伸铺满）/ `no`（居中原尺寸）/ `tile`（平铺）；
//! - 切换壁纸时带 ~320ms 平滑淡入过渡（Cubic Ease-Out）；
//! - 加载完成后直接计算顶部条带亮度并回调更新顶栏文字对比度。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::cairo;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tracing::{info, warn};

use crate::backend::wallpaper::compute_top_band_light_text;
use crate::core::config::Config;
use crate::core::state::ThemeScheme;

const FADE_DURATION_MS: f64 = 320.0;
const FADE_TICK_MS: u64 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WallpaperResizeMode {
    #[default]
    Crop,
    Fit,
    Stretch,
    No,
    Tile,
}

impl WallpaperResizeMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fit" => Self::Fit,
            "stretch" => Self::Stretch,
            "no" | "center" => Self::No,
            "tile" => Self::Tile,
            _ => Self::Crop,
        }
    }
}

struct DecodedWallpaper {
    width: i32,
    height: i32,
    bgra: Vec<u8>,
    light_text: bool,
    path: String,
}

pub struct WallpaperUi {
    _window: gtk::ApplicationWindow,
    area: gtk::DrawingArea,
    current: RefCell<Option<cairo::ImageSurface>>,
    previous: RefCell<Option<cairo::ImageSurface>>,
    fade_alpha: Cell<f64>,
    fade_gen: Cell<u64>,
    load_gen: Cell<u64>,
    resize_mode: Cell<WallpaperResizeMode>,
    last_path: RefCell<String>,
    dark_theme: Cell<bool>,
    on_contrast: Box<dyn Fn(bool)>,
}

impl WallpaperUi {
    pub fn new(
        app: &gtk::Application,
        initial_dark: bool,
        on_contrast: impl Fn(bool) + 'static,
    ) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad Wallpaper"));
        window.set_decorated(false);
        window.add_css_class("papapad-wallpaper-window");

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-wallpaper"));
            window.set_layer(Layer::Background);
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
            info!("内置壁纸引擎 Layer::Background 已启用（namespace=papapad-wallpaper）");
        } else {
            warn!("当前合成器不支持 layer-shell，内置壁纸引擎回退为普通窗口");
        }

        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_vexpand(true);
        window.set_child(Some(&area));

        let ui = Rc::new(Self {
            _window: window.clone(),
            area: area.clone(),
            current: RefCell::new(None),
            previous: RefCell::new(None),
            fade_alpha: Cell::new(1.0),
            fade_gen: Cell::new(0),
            load_gen: Cell::new(0),
            resize_mode: Cell::new(WallpaperResizeMode::Crop),
            last_path: RefCell::new(String::new()),
            dark_theme: Cell::new(initial_dark),
            on_contrast: Box::new(on_contrast),
        });

        let weak = Rc::downgrade(&ui);
        area.set_draw_func(move |_, cr, width, height| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            ui.draw(cr, width as f64, height as f64);
        });

        if let Some(display) = gtk::gdk::Display::default() {
            if let Some(monitor) = display
                .monitors()
                .item(0)
                .and_downcast::<gtk::gdk::Monitor>()
            {
                let g = monitor.geometry();
                window.set_default_size(g.width(), g.height());
            }
        }

        window.present();
        ui
    }

    pub fn apply_config(self: &Rc<Self>, cfg: &Config, effective_dark: bool) {
        let mode = WallpaperResizeMode::parse(&cfg.wallpaper.resize);
        self.resize_mode.set(mode);
        self.dark_theme.set(effective_dark);

        if !cfg.wallpaper.enabled {
            self.load_gen.set(self.load_gen.get().wrapping_add(1));
            self.fade_gen.set(self.fade_gen.get().wrapping_add(1));
            *self.last_path.borrow_mut() = String::new();
            *self.current.borrow_mut() = None;
            *self.previous.borrow_mut() = None;
            self.fade_alpha.set(1.0);
            self.area.queue_draw();
            (self.on_contrast)(effective_dark);
            return;
        }

        let target_path = resolve_wallpaper_path(cfg, effective_dark);
        if target_path.is_empty() {
            self.area.queue_draw();
            (self.on_contrast)(effective_dark);
            return;
        }

        // 若路径未变且已加载过当前表面，仅刷新填充模式，无需重新解码图片。
        if *self.last_path.borrow() == target_path && self.current.borrow().is_some() {
            info!(?mode, path = %target_path, "壁纸填充模式已即时更新");
            self.area.queue_draw();
            return;
        }

        let token = self.load_gen.get().wrapping_add(1);
        self.load_gen.set(token);

        let (tx, rx) = async_channel::bounded::<Result<DecodedWallpaper, String>>(1);
        let path_for_thread = target_path.clone();
        std::thread::spawn(move || {
            let result = decode_wallpaper(&path_for_thread);
            let _ = tx.send_blocking(result);
        });

        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(result) = rx.recv().await else {
                return;
            };
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if ui.load_gen.get() != token {
                return;
            }
            match result {
                Ok(decoded) => ui.install_surface(decoded),
                Err(error) => {
                    warn!(%error, path = %target_path, "内置壁纸引擎加载失败");
                }
            }
        });
    }

    fn install_surface(self: &Rc<Self>, decoded: DecodedWallpaper) {
        let stride = cairo::Format::ARgb32
            .stride_for_width(decoded.width as u32)
            .unwrap_or(decoded.width * 4);
        let surface = match cairo::ImageSurface::create_for_data(
            decoded.bgra,
            cairo::Format::ARgb32,
            decoded.width,
            decoded.height,
            stride,
        ) {
            Ok(s) => s,
            Err(error) => {
                warn!(%error, "创建 Cairo 壁纸表面失败");
                return;
            }
        };

        let had_previous = self.current.borrow().is_some();
        let old = self.current.borrow_mut().replace(surface);
        *self.previous.borrow_mut() = old;
        *self.last_path.borrow_mut() = decoded.path.clone();

        info!(
            path = %decoded.path,
            width = decoded.width,
            height = decoded.height,
            light_text = decoded.light_text,
            "内置壁纸引擎已加载壁纸"
        );
        (self.on_contrast)(decoded.light_text);

        if !had_previous {
            self.fade_alpha.set(1.0);
            self.area.queue_draw();
            return;
        }

        // 平滑淡入过渡（~320ms, cubic ease-out）
        let token = self.fade_gen.get().wrapping_add(1);
        self.fade_gen.set(token);
        self.fade_alpha.set(0.0);
        self.area.queue_draw();

        let started = std::time::Instant::now();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(FADE_TICK_MS), move || {
            let Some(ui) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if ui.fade_gen.get() != token {
                return glib::ControlFlow::Break;
            }
            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
            let t = (elapsed_ms / FADE_DURATION_MS).clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - t).powi(3);
            ui.fade_alpha.set(eased);
            ui.area.queue_draw();
            if t >= 1.0 {
                *ui.previous.borrow_mut() = None;
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn draw(&self, cr: &cairo::Context, width: f64, height: f64) {
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        // Fluent 2 默认底色（图片未满屏或加载前兜底）
        if self.dark_theme.get() {
            cr.set_source_rgb(0.086, 0.106, 0.141); // #161B24
        } else {
            cr.set_source_rgb(0.910, 0.933, 0.961); // #E8EEF5
        }
        let _ = cr.paint();

        let mode = self.resize_mode.get();
        let alpha = self.fade_alpha.get();
        if alpha < 1.0 {
            if let Some(prev) = self.previous.borrow().as_ref() {
                draw_surface(cr, prev, width, height, mode, 1.0);
            }
        }
        if let Some(curr) = self.current.borrow().as_ref() {
            draw_surface(cr, curr, width, height, mode, alpha);
        }
    }
}

fn draw_surface(
    cr: &cairo::Context,
    surface: &cairo::ImageSurface,
    width: f64,
    height: f64,
    mode: WallpaperResizeMode,
    alpha: f64,
) {
    let sw = surface.width() as f64;
    let sh = surface.height() as f64;
    if sw <= 0.0 || sh <= 0.0 {
        return;
    }

    let _ = cr.save();
    match mode {
        WallpaperResizeMode::Tile => {
            let pattern = cairo::SurfacePattern::create(surface);
            pattern.set_extend(cairo::Extend::Repeat);
            pattern.set_filter(cairo::Filter::Good);
            let _ = cr.set_source(&pattern);
            if alpha >= 0.999 {
                let _ = cr.paint();
            } else {
                let _ = cr.paint_with_alpha(alpha);
            }
        }
        WallpaperResizeMode::Stretch => {
            cr.scale(width / sw, height / sh);
            let _ = cr.set_source_surface(surface, 0.0, 0.0);
            if alpha >= 0.999 {
                let _ = cr.paint();
            } else {
                let _ = cr.paint_with_alpha(alpha);
            }
        }
        WallpaperResizeMode::Fit => {
            let scale = (width / sw).min(height / sh);
            let tx = (width - sw * scale) * 0.5;
            let ty = (height - sh * scale) * 0.5;
            cr.translate(tx, ty);
            cr.scale(scale, scale);
            let _ = cr.set_source_surface(surface, 0.0, 0.0);
            if alpha >= 0.999 {
                let _ = cr.paint();
            } else {
                let _ = cr.paint_with_alpha(alpha);
            }
        }
        WallpaperResizeMode::No => {
            let tx = (width - sw) * 0.5;
            let ty = (height - sh) * 0.5;
            cr.translate(tx, ty);
            let _ = cr.set_source_surface(surface, 0.0, 0.0);
            if alpha >= 0.999 {
                let _ = cr.paint();
            } else {
                let _ = cr.paint_with_alpha(alpha);
            }
        }
        WallpaperResizeMode::Crop => {
            let scale = (width / sw).max(height / sh);
            let tx = (width - sw * scale) * 0.5;
            let ty = (height - sh * scale) * 0.5;
            cr.translate(tx, ty);
            cr.scale(scale, scale);
            let _ = cr.set_source_surface(surface, 0.0, 0.0);
            if alpha >= 0.999 {
                let _ = cr.paint();
            } else {
                let _ = cr.paint_with_alpha(alpha);
            }
        }
    }
    let _ = cr.restore();
}

fn resolve_wallpaper_path(cfg: &Config, effective_dark: bool) -> String {
    let dark = cfg.wallpaper.dark.trim();
    let light = cfg.wallpaper.light.trim();
    match (cfg.theme.scheme, effective_dark) {
        (ThemeScheme::Dark, _) | (ThemeScheme::Auto, true) => {
            if !dark.is_empty() {
                dark.to_string()
            } else {
                light.to_string()
            }
        }
        _ => {
            if !light.is_empty() {
                light.to_string()
            } else {
                dark.to_string()
            }
        }
    }
}

fn decode_wallpaper(path: &str) -> Result<DecodedWallpaper, String> {
    let img = image::open(path).map_err(|e| format!("打开壁纸失败：{e}"))?;
    let rgba = img.to_rgba8();
    let width = rgba.width();
    let height = rgba.height();
    if width == 0 || height == 0 {
        return Err("壁纸尺寸无效".into());
    }
    let light_text = compute_top_band_light_text(rgba.as_raw(), width, height);
    let bgra = rgba_to_cairo_argb32(rgba.as_raw());
    Ok(DecodedWallpaper {
        width: width as i32,
        height: height as i32,
        bgra,
        light_text,
        path: path.to_string(),
    })
}

/// 将 RGBA8 转换为 Cairo `Format::ARgb32`（小端序预乘 BGRA）。
pub fn rgba_to_cairo_argb32(rgba: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; rgba.len()];
    for (src, dst) in rgba.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        let r = u16::from(src[0]);
        let g = u16::from(src[1]);
        let b = u16::from(src[2]);
        let a = u16::from(src[3]);
        if a == 255 {
            dst[0] = b as u8;
            dst[1] = g as u8;
            dst[2] = r as u8;
            dst[3] = 255;
        } else if a == 0 {
            dst[0] = 0;
            dst[1] = 0;
            dst[2] = 0;
            dst[3] = 0;
        } else {
            dst[0] = ((b * a + 127) / 255) as u8;
            dst[1] = ((g * a + 127) / 255) as u8;
            dst[2] = ((r * a + 127) / 255) as u8;
            dst[3] = a as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_resize_modes() {
        assert_eq!(WallpaperResizeMode::parse("crop"), WallpaperResizeMode::Crop);
        assert_eq!(WallpaperResizeMode::parse("fit"), WallpaperResizeMode::Fit);
        assert_eq!(
            WallpaperResizeMode::parse("stretch"),
            WallpaperResizeMode::Stretch
        );
        assert_eq!(WallpaperResizeMode::parse("no"), WallpaperResizeMode::No);
        assert_eq!(WallpaperResizeMode::parse("tile"), WallpaperResizeMode::Tile);
        assert_eq!(
            WallpaperResizeMode::parse("unknown"),
            WallpaperResizeMode::Crop
        );
    }

    #[test]
    fn converts_rgba_to_premultiplied_bgra() {
        let rgba = [200u8, 100, 50, 255, 255, 0, 128, 0];
        let bgra = rgba_to_cairo_argb32(&rgba);
        assert_eq!(bgra, vec![50, 100, 200, 255, 0, 0, 0, 0]);
    }
}

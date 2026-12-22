//! PaPaPad 设置应用（独立进程）：`papapad --settings`。
//!
//! 读写 `~/.config/papapad/config.toml`，并在保存后通过本地控制 socket 通知运行中的
//! PaPaPad：主题与模式策略即时应用；Dock/顶栏/VKBD/空闲/壁纸等结构项在重启 PaPaPad 后生效。

use std::cell::Cell;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::prelude::*;
use tracing::warn;

use crate::core::config::{
    CLOCK_FORMAT_PRESETS, Config, DEFAULT_CLOCK_FORMAT, DockPosition, StartMenuLayout,
    SurfaceMaterial, WindowScope, config_path, format_clock, style_path,
};
use crate::core::state::{ModePolicy, ThemeScheme};
use crate::core::theme::{build_accent_css, resolve_theme_class};

pub fn run() {
    let app = gtk::Application::builder()
        .application_id("io.github.tomdan.papapad.settings")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(build_ui);
    let _ = app.run_with_args(&["papapad-settings"]);
}

struct Form {
    theme: gtk::DropDown,
    material: gtk::DropDown,
    accent: gtk::Entry,
    mode: gtk::DropDown,
    topbar_desktop: gtk::SpinButton,
    topbar_tablet: gtk::SpinButton,
    dynamic_island: gtk::Switch,
    island_idle_hidden: gtk::Switch,
    show_battery_percentage: gtk::Switch,
    clock_preset: gtk::DropDown,
    clock_format: gtk::Entry,
    clock_preview: gtk::Label,
    restore_landscape: gtk::Switch,
    dock_position: gtk::DropDown,
    dock_scope: gtk::DropDown,
    start_menu_layout: gtk::DropDown,
    tablet_edge_threshold: gtk::SpinButton,
    pinned_apps: gtk::Entry,
    vkbd_auto: gtk::Switch,
    vkbd_landscape: gtk::SpinButton,
    vkbd_portrait: gtk::SpinButton,
    idle_lock: gtk::SpinButton,
    idle_off: gtk::SpinButton,
    idle_sleep: gtk::SpinButton,
    idle_hibernate: gtk::SpinButton,
    wallpaper_enabled: gtk::Switch,
    wallpaper_light: gtk::Entry,
    wallpaper_dark: gtk::Entry,
    status: gtk::Label,
}

impl Form {
    fn new() -> Self {
        Self {
            theme: gtk::DropDown::from_strings(&["跟随系统", "亮色", "暗色"]),
            material: gtk::DropDown::from_strings(&["液态玻璃 (Liquid Glass)", "云母 (Mica)"]),
            accent: gtk::Entry::new(),
            mode: gtk::DropDown::from_strings(&["自动", "锁定桌面", "锁定平板"]),
            topbar_desktop: spin(20.0, 80.0),
            topbar_tablet: spin(20.0, 80.0),
            dynamic_island: gtk::Switch::new(),
            island_idle_hidden: gtk::Switch::new(),
            show_battery_percentage: gtk::Switch::new(),
            clock_preset: {
                let mut labels: Vec<&str> = CLOCK_FORMAT_PRESETS
                    .iter()
                    .map(|(label, _)| *label)
                    .collect();
                labels.push("自定义");
                gtk::DropDown::from_strings(&labels)
            },
            clock_format: gtk::Entry::new(),
            clock_preview: gtk::Label::new(Some("")),
            restore_landscape: gtk::Switch::new(),
            dock_position: gtk::DropDown::from_strings(&["底部", "左侧", "右侧", "顶部"]),
            dock_scope: gtk::DropDown::from_strings(&["当前工作区", "全部工作区"]),
            start_menu_layout: gtk::DropDown::from_strings(&["无框居中单列 (A–Z)", "全屏铺满 (A–Z)"]),
            tablet_edge_threshold: spin(4.0, 120.0),
            pinned_apps: gtk::Entry::new(),
            vkbd_auto: gtk::Switch::new(),
            vkbd_landscape: spin(120.0, 700.0),
            vkbd_portrait: spin(120.0, 700.0),
            idle_lock: spin(10.0, 3600.0),
            idle_off: spin(10.0, 7200.0),
            idle_sleep: spin(0.0, 86400.0),
            idle_hibernate: spin(0.0, 86400.0),
            wallpaper_enabled: gtk::Switch::new(),
            wallpaper_light: gtk::Entry::new(),
            wallpaper_dark: gtk::Entry::new(),
            status: gtk::Label::new(Some("")),
        }
    }

    fn load(&self, config: &Config) {
        self.theme.set_selected(match config.theme.scheme {
            ThemeScheme::Auto => 0,
            ThemeScheme::Light => 1,
            ThemeScheme::Dark => 2,
        });
        self.material.set_selected(match config.theme.material {
            SurfaceMaterial::LiquidGlass => 0,
            SurfaceMaterial::Mica => 1,
        });
        self.accent.set_text(&config.theme.accent);
        self.mode.set_selected(match config.mode.policy {
            ModePolicy::Auto => 0,
            ModePolicy::ForceDesktop => 1,
            ModePolicy::ForceTablet => 2,
        });
        self.restore_landscape
            .set_active(config.mode.desktop_restore_landscape);
        self.topbar_desktop
            .set_value(f64::from(config.topbar.desktop_height));
        self.topbar_tablet
            .set_value(f64::from(config.topbar.tablet_height));
        self.dynamic_island.set_active(config.topbar.dynamic_island);
        self.island_idle_hidden
            .set_active(config.topbar.island_idle_hidden);
        self.show_battery_percentage
            .set_active(config.topbar.show_battery_percentage);
        let fmt = if config.topbar.clock_format.trim().is_empty() {
            DEFAULT_CLOCK_FORMAT
        } else {
            config.topbar.clock_format.trim()
        };
        self.clock_format.set_text(fmt);
        let preset_idx = CLOCK_FORMAT_PRESETS
            .iter()
            .position(|(_, pat)| *pat == fmt)
            .unwrap_or(CLOCK_FORMAT_PRESETS.len()) as u32;
        self.clock_preset.set_selected(preset_idx);
        self.clock_preview
            .set_text(&format!("预览：{}", format_clock(fmt, &chrono::Local::now())));
        self.dock_position.set_selected(match config.dock.position {
            DockPosition::Bottom => 0,
            DockPosition::Left => 1,
            DockPosition::Right => 2,
            DockPosition::Top => 3,
        });
        self.dock_scope
            .set_selected(match config.dock.window_scope {
                WindowScope::CurrentWorkspace => 0,
                WindowScope::AllWorkspaces => 1,
            });
        self.start_menu_layout
            .set_selected(match config.dock.start_menu_layout {
                StartMenuLayout::Column => 0,
                StartMenuLayout::Fullscreen => 1,
            });
        self.tablet_edge_threshold
            .set_value(f64::from(config.dock.tablet_edge_threshold_px));
        self.pinned_apps
            .set_text(&config.dock.pinned_apps.join(","));
        self.vkbd_auto.set_active(config.vkbd.auto_popup_in_tablet);
        self.vkbd_landscape
            .set_value(f64::from(config.vkbd.landscape_height));
        self.vkbd_portrait
            .set_value(f64::from(config.vkbd.portrait_height));
        self.idle_lock.set_value(config.idle.lock_after_secs as f64);
        self.idle_off
            .set_value(config.idle.display_off_after_secs as f64);
        self.idle_sleep
            .set_value(config.idle.sleep_after_secs as f64);
        self.idle_hibernate
            .set_value(config.idle.hibernate_after_secs as f64);
        self.wallpaper_enabled.set_active(config.wallpaper.enabled);
        self.wallpaper_light.set_text(&config.wallpaper.light);
        self.wallpaper_dark.set_text(&config.wallpaper.dark);
    }

    fn collect(&self) -> Result<Config, String> {
        let lock_secs = self.idle_lock.value().round() as u64;
        let off_secs = self.idle_off.value().round() as u64;
        if off_secs < lock_secs {
            return Err("关闭显示器时间必须 ≥ 空闲锁定时间".to_string());
        }
        let sleep_secs = self.idle_sleep.value().round() as u64;
        if sleep_secs > 0 && sleep_secs < off_secs {
            return Err("睡眠（Modern Standby）时间必须 ≥ 息屏时间（或设为 0 关闭）".to_string());
        }
        let hibernate_secs = self.idle_hibernate.value().round() as u64;
        if hibernate_secs > 0 && sleep_secs == 0 {
            return Err("开启“睡眠后转休眠”前，请先启用睡眠（Modern Standby）".to_string());
        }
        let mut config = Config::load_from(&config_path()).unwrap_or_default();
        config.theme.scheme = match self.theme.selected() {
            1 => ThemeScheme::Light,
            2 => ThemeScheme::Dark,
            _ => ThemeScheme::Auto,
        };
        config.theme.material = match self.material.selected() {
            1 => SurfaceMaterial::Mica,
            _ => SurfaceMaterial::LiquidGlass,
        };
        let accent_text = self.accent.text().trim().to_string();
        config.theme.accent = if accent_text.is_empty() {
            "#EB762A".into()
        } else {
            accent_text
        };
        config.mode.policy = match self.mode.selected() {
            1 => ModePolicy::ForceDesktop,
            2 => ModePolicy::ForceTablet,
            _ => ModePolicy::Auto,
        };
        config.mode.desktop_restore_landscape = self.restore_landscape.is_active();
        config.topbar.desktop_height = self.topbar_desktop.value().round() as u32;
        config.topbar.tablet_height = self.topbar_tablet.value().round() as u32;
        config.topbar.dynamic_island = self.dynamic_island.is_active();
        config.topbar.island_idle_hidden = self.island_idle_hidden.is_active();
        config.topbar.show_battery_percentage = self.show_battery_percentage.is_active();
        let clock_fmt = self.clock_format.text().trim().to_string();
        config.topbar.clock_format = if clock_fmt.is_empty() {
            DEFAULT_CLOCK_FORMAT.into()
        } else {
            clock_fmt
        };
        config.dock.position = match self.dock_position.selected() {
            1 => DockPosition::Left,
            2 => DockPosition::Right,
            3 => DockPosition::Top,
            _ => DockPosition::Bottom,
        };
        config.dock.window_scope = match self.dock_scope.selected() {
            1 => WindowScope::AllWorkspaces,
            _ => WindowScope::CurrentWorkspace,
        };
        config.dock.start_menu_layout = match self.start_menu_layout.selected() {
            1 => StartMenuLayout::Fullscreen,
            _ => StartMenuLayout::Column,
        };
        config.dock.tablet_edge_threshold_px = self.tablet_edge_threshold.value().round() as u32;
        config.dock.pinned_apps = self
            .pinned_apps
            .text()
            .to_string()
            .split(',')
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .collect();
        config.vkbd.auto_popup_in_tablet = self.vkbd_auto.is_active();
        config.vkbd.landscape_height = self.vkbd_landscape.value().round() as u32;
        config.vkbd.portrait_height = self.vkbd_portrait.value().round() as u32;
        config.idle.lock_after_secs = lock_secs;
        config.idle.display_off_after_secs = off_secs;
        config.idle.sleep_after_secs = sleep_secs;
        config.idle.hibernate_after_secs = hibernate_secs;
        config.wallpaper.enabled = self.wallpaper_enabled.is_active();
        config.wallpaper.light = self.wallpaper_light.text().to_string();
        config.wallpaper.dark = self.wallpaper_dark.text().to_string();
        Ok(config)
    }
}

fn spin(min: f64, max: f64) -> gtk::SpinButton {
    let spin = gtk::SpinButton::with_range(min, max, 1.0);
    spin.set_numeric(true);
    spin.set_width_chars(6);
    spin
}

fn row(label: &str, widget: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("settings-row");
    let name = gtk::Label::new(Some(label));
    name.add_css_class("settings-row-label");
    name.set_xalign(0.0);
    name.set_hexpand(true);
    row.append(&name);
    row.append(widget);
    row
}

fn section(parent: &gtk::Box, title: &str) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    card.add_css_class("settings-card");
    let heading = gtk::Label::new(Some(title));
    heading.add_css_class("settings-section-title");
    heading.set_xalign(0.0);
    card.append(&heading);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    card.append(&body);
    parent.append(&card);
    body
}

fn build_ui(app: &gtk::Application) {
    let config = Config::load_from(&config_path()).unwrap_or_else(|error| {
        warn!(%error, "读取配置失败，使用默认配置");
        Config::default()
    });
    let accent_provider = gtk::CssProvider::new();
    if let Some(display) = gtk::gdk::Display::default() {
        let style_provider = gtk::CssProvider::new();
        let path = style_path();
        if path.exists() {
            style_provider.load_from_path(&path);
            gtk::style_context_add_provider_for_display(
                &display,
                &style_provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        }
        accent_provider.load_from_string(&build_accent_css(&config.theme.accent));
        gtk::style_context_add_provider_for_display(
            &display,
            &accent_provider,
            gtk::STYLE_PROVIDER_PRIORITY_USER,
        );
    }

    let window = gtk::ApplicationWindow::new(app);
    window.set_title(Some("PaPaPad 设置"));
    window.set_default_size(720, 820);
    window.add_css_class("papapad-surface");
    window.add_css_class("settings-window");
    window.add_css_class(resolve_theme_class(config.theme.scheme));
    window.add_css_class(config.theme.material.css_class());

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_hexpand(true);
    scroll.set_vexpand(true);
    window.set_child(Some(&scroll));

    let root = gtk::Box::new(gtk::Orientation::Vertical, 14);
    root.set_margin_top(22);
    root.set_margin_bottom(22);
    root.set_margin_start(24);
    root.set_margin_end(24);
    scroll.set_child(Some(&root));

    let title = gtk::Label::new(Some("PaPaPad 设置"));
    title.add_css_class("settings-title");
    title.set_xalign(0.0);
    root.append(&title);
    let hint = gtk::Label::new(Some(
        "修改会写入 ~/.config/papapad/config.toml。保存后主题/材质/强调色/模式立即生效；Dock、顶栏、VKBD、空闲/息屏/Modern Standby/休眠、壁纸在重启 PaPaPad 后生效。休眠延迟改变后还需重新运行 sudo bash scripts/install-hibernate.sh 同步 HibernateDelaySec。",
    ));
    hint.add_css_class("settings-hint");
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    root.append(&hint);

    let form = Rc::new(Form::new());
    form.load(&config);

    let appearance = section(&root, "外观与模式");
    appearance.append(&row("主题", &form.theme));
    appearance.append(&row("表面材质", &form.material));
    let accent_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    accent_row.set_hexpand(true);
    form.accent.set_hexpand(true);
    form.accent.set_placeholder_text(Some("#EB762A"));
    accent_row.append(&form.accent);
    for (name, swatch_class, hex) in [
        ("暖橙", "swatch-orange", "#EB762A"),
        ("晴空蓝", "swatch-blue", "#3B82F6"),
        ("翡翠绿", "swatch-green", "#10B981"),
        ("暮光紫", "swatch-purple", "#8B5CF6"),
        ("玫瑰粉", "swatch-rose", "#F43F5E"),
    ] {
        let preset_btn = gtk::Button::new();
        preset_btn.add_css_class("settings-accent-swatch");
        preset_btn.add_css_class(swatch_class);
        preset_btn.set_valign(gtk::Align::Center);
        preset_btn.set_tooltip_text(Some(&format!("{name} {hex}")));
        let entry_ref = form.accent.clone();
        preset_btn.connect_clicked(move |_| {
            entry_ref.set_text(hex);
        });
        accent_row.append(&preset_btn);
    }
    appearance.append(&row("主题强调色", &accent_row));
    appearance.append(&row("模式策略", &form.mode));

    let topbar = section(&root, "顶栏");
    topbar.append(&row("桌面高度 (px)", &form.topbar_desktop));
    topbar.append(&row("平板高度 (px)", &form.topbar_tablet));
    topbar.append(&row("动态岛", &form.dynamic_island));
    topbar.append(&row("空闲时隐藏灵动岛", &form.island_idle_hidden));
    topbar.append(&row("电量图标内显示数字", &form.show_battery_percentage));
    topbar.append(&row("时间格式预设", &form.clock_preset));
    form.clock_format
        .set_placeholder_text(Some("M月d日 EEE HH:mm / yyMMdd HH:mm"));
    topbar.append(&row("自定义时间格式", &form.clock_format));
    form.clock_preview.add_css_class("settings-hint");
    form.clock_preview.set_xalign(0.0);
    topbar.append(&form.clock_preview);
    let clock_tokens = gtk::Label::new(Some(
        "占位符：yyyy/yy 年 · MM/M 月 · dd/d 日 · EEE 周几 · HH/hh 时 · mm 分 · ss 秒 · a 上/下午（保存后立即生效）",
    ));
    clock_tokens.add_css_class("settings-hint");
    clock_tokens.set_xalign(0.0);
    clock_tokens.set_wrap(true);
    topbar.append(&clock_tokens);
    {
        let syncing = Rc::new(Cell::new(false));
        let entry = form.clock_format.clone();
        let preview = form.clock_preview.clone();
        let syncing_preset = Rc::clone(&syncing);
        form.clock_preset.connect_selected_notify(move |dd| {
            if syncing_preset.get() {
                return;
            }
            let idx = dd.selected() as usize;
            if let Some((_, pat)) = CLOCK_FORMAT_PRESETS.get(idx) {
                syncing_preset.set(true);
                entry.set_text(pat);
                preview.set_text(&format!("预览：{}", format_clock(pat, &chrono::Local::now())));
                syncing_preset.set(false);
            }
        });
        let dd = form.clock_preset.clone();
        let preview = form.clock_preview.clone();
        let syncing_entry = Rc::clone(&syncing);
        form.clock_format.connect_changed(move |entry| {
            if syncing_entry.get() {
                return;
            }
            let text = entry.text().trim().to_string();
            let effective = if text.is_empty() {
                DEFAULT_CLOCK_FORMAT
            } else {
                text.as_str()
            };
            preview.set_text(&format!(
                "预览：{}",
                format_clock(effective, &chrono::Local::now())
            ));
            let matched = CLOCK_FORMAT_PRESETS
                .iter()
                .position(|(_, pat)| *pat == effective)
                .unwrap_or(CLOCK_FORMAT_PRESETS.len()) as u32;
            syncing_entry.set(true);
            dd.set_selected(matched);
            syncing_entry.set(false);
        });
    }
    topbar.append(&row("桌面恢复横屏", &form.restore_landscape));

    let dock = section(&root, "Dock");
    dock.append(&row("位置", &form.dock_position));
    dock.append(&row("窗口范围", &form.dock_scope));
    dock.append(&row("开始菜单布局", &form.start_menu_layout));
    dock.append(&row("平板边缘阈值 (px)", &form.tablet_edge_threshold));
    dock.append(&row("固定应用 (逗号分隔 .desktop)", &form.pinned_apps));

    let vkbd = section(&root, "虚拟键盘");
    vkbd.append(&row("平板自动弹出", &form.vkbd_auto));
    vkbd.append(&row("横屏高度 (px)", &form.vkbd_landscape));
    vkbd.append(&row("竖屏高度 (px)", &form.vkbd_portrait));

    let idle = section(&root, "空闲与锁屏");
    idle.append(&row("空闲锁定 (秒)", &form.idle_lock));
    idle.append(&row("关闭显示器 (秒)", &form.idle_off));
    idle.append(&row("睡眠 Modern Standby (0=关闭，秒)", &form.idle_sleep));
    idle.append(&row("睡眠后转休眠 (0=不转，秒)", &form.idle_hibernate));

    let wallpaper = section(&root, "壁纸");
    wallpaper.append(&row("启用", &form.wallpaper_enabled));
    wallpaper.append(&row("亮色路径", &form.wallpaper_light));
    wallpaper.append(&row("暗色路径", &form.wallpaper_dark));

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    buttons.set_halign(gtk::Align::End);
    let reload = gtk::Button::with_label("重新载入");
    reload.add_css_class("btn-secondary");
    let save = gtk::Button::with_label("保存并应用");
    save.add_css_class("btn-primary");
    let close = gtk::Button::with_label("关闭");
    close.add_css_class("btn-ghost");
    buttons.append(&reload);
    buttons.append(&save);
    buttons.append(&close);
    root.append(&buttons);

    let status = form.status.clone();
    status.add_css_class("settings-status");
    status.set_xalign(0.0);
    status.set_wrap(true);
    root.append(&status);

    {
        let form = Rc::clone(&form);
        reload.connect_clicked(move |_| match Config::load_from(&config_path()) {
            Ok(config) => {
                form.load(&config);
                form.status.set_text("已从 config.toml 重新载入。");
            }
            Err(error) => {
                form.status.set_text(&format!("读取配置失败：{error}"));
            }
        });
    }
    {
        let form = Rc::clone(&form);
        let window_preview = window.clone();
        let accent_preview = accent_provider.clone();
        save.connect_clicked(move |_| {
            let config = match form.collect() {
                Ok(config) => config,
                Err(error) => {
                    form.status.set_text(&error);
                    return;
                }
            };
            let path = config_path();
            if let Some(parent) = path.parent() {
                if let Err(error) = std::fs::create_dir_all(parent) {
                    form.status.set_text(&format!("创建配置目录失败：{error}"));
                    return;
                }
            }
            let text = match toml::to_string_pretty(&config) {
                Ok(text) => text,
                Err(error) => {
                    form.status.set_text(&format!("序列化配置失败：{error}"));
                    return;
                }
            };
            if let Err(error) = std::fs::write(&path, text) {
                form.status.set_text(&format!("写入配置失败：{error}"));
                return;
            }
            window_preview.remove_css_class("theme-light");
            window_preview.remove_css_class("theme-dark");
            window_preview.add_css_class(resolve_theme_class(config.theme.scheme));
            window_preview.remove_css_class("material-glass");
            window_preview.remove_css_class("material-mica");
            window_preview.add_css_class(config.theme.material.css_class());
            accent_preview.load_from_string(&build_accent_css(&config.theme.accent));
            match notify_reload() {
                Ok(reply) if reply.starts_with("ok") => {
                    form.status.set_text(
                        "已保存。PaPaPad 已收到通知：主题/材质/强调色/模式即时生效；其余设置重启 PaPaPad 后生效。",
                    );
                }
                _ => {
                    form.status.set_text(
                        "已保存。未检测到运行中的 PaPaPad 控制通道：主题/模式及其他设置会在启动/重启 PaPaPad 后生效。",
                    );
                }
            }
        });
    }
    {
        let window = window.clone();
        close.connect_clicked(move |_| window.close());
    }

    window.present();
}

fn notify_reload() -> Result<String, String> {
    let path = crate::backend::control::socket_path();
    let mut stream =
        UnixStream::connect(&path).map_err(|error| format!("连接控制通道失败：{error}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
    stream
        .write_all(b"reload-config\n")
        .map_err(|error| format!("写入控制通道失败：{error}"))?;
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    Ok(reply)
}

//! PaPaPad 设置应用（独立进程）：`papapad --settings`。
//!
//! 读写 `~/.config/papapad/config.toml`，并在保存后通过本地控制 socket 通知运行中的
//! PaPaPad：主题与模式策略即时应用；Dock/顶栏/VKBD/空闲/壁纸等结构项在重启 PaPaPad 后生效。

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::prelude::*;
use tracing::warn;

use crate::core::config::{Config, DockPosition, WindowScope, config_path};
use crate::core::state::{ModePolicy, ThemeScheme};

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
    mode: gtk::DropDown,
    topbar_desktop: gtk::SpinButton,
    topbar_tablet: gtk::SpinButton,
    dynamic_island: gtk::Switch,
    island_idle_hidden: gtk::Switch,
    restore_landscape: gtk::Switch,
    dock_position: gtk::DropDown,
    dock_scope: gtk::DropDown,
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
            mode: gtk::DropDown::from_strings(&["自动", "锁定桌面", "锁定平板"]),
            topbar_desktop: spin(20.0, 80.0),
            topbar_tablet: spin(20.0, 80.0),
            dynamic_island: gtk::Switch::new(),
            island_idle_hidden: gtk::Switch::new(),
            restore_landscape: gtk::Switch::new(),
            dock_position: gtk::DropDown::from_strings(&["底部", "左侧", "右侧", "顶部"]),
            dock_scope: gtk::DropDown::from_strings(&["当前工作区", "全部工作区"]),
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
    let name = gtk::Label::new(Some(label));
    name.set_xalign(0.0);
    name.set_hexpand(true);
    row.append(&name);
    row.append(widget);
    row
}

fn section(parent: &gtk::Box, title: &str) -> gtk::Box {
    let frame = gtk::Frame::new(Some(title));
    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    body.set_margin_top(12);
    body.set_margin_bottom(12);
    body.set_margin_start(14);
    body.set_margin_end(14);
    frame.set_child(Some(&body));
    parent.append(&frame);
    body
}

fn build_ui(app: &gtk::Application) {
    let config = Config::load_from(&config_path()).unwrap_or_else(|error| {
        warn!(%error, "读取配置失败，使用默认配置");
        Config::default()
    });
    let window = gtk::ApplicationWindow::new(app);
    window.set_title(Some("PaPaPad 设置"));
    window.set_default_size(720, 820);

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_hexpand(true);
    scroll.set_vexpand(true);
    window.set_child(Some(&scroll));

    let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
    root.set_margin_top(20);
    root.set_margin_bottom(20);
    root.set_margin_start(22);
    root.set_margin_end(22);
    scroll.set_child(Some(&root));

    let title = gtk::Label::new(Some("PaPaPad 设置"));
    title.set_xalign(0.0);
    title.set_markup("<span size='x-large' weight='bold'>PaPaPad 设置</span>");
    root.append(&title);
    let hint = gtk::Label::new(Some(
        "修改会写入 ~/.config/papapad/config.toml。保存后主题/模式立即生效；Dock、顶栏、VKBD、空闲/息屏/Modern Standby/休眠、壁纸在重启 PaPaPad 后生效。休眠延迟改变后还需重新运行 sudo bash scripts/install-hibernate.sh 同步 HibernateDelaySec。",
    ));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.set_opacity(0.7);
    root.append(&hint);

    let form = Rc::new(Form::new());
    form.load(&config);

    let appearance = section(&root, "外观与模式");
    appearance.append(&row("主题", &form.theme));
    appearance.append(&row("模式策略", &form.mode));

    let topbar = section(&root, "顶栏");
    topbar.append(&row("桌面高度 (px)", &form.topbar_desktop));
    topbar.append(&row("平板高度 (px)", &form.topbar_tablet));
    topbar.append(&row("动态岛", &form.dynamic_island));
    topbar.append(&row("空闲时隐藏灵动岛", &form.island_idle_hidden));
    topbar.append(&row("桌面恢复横屏", &form.restore_landscape));

    let dock = section(&root, "Dock");
    dock.append(&row("位置", &form.dock_position));
    dock.append(&row("窗口范围", &form.dock_scope));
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

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let reload = gtk::Button::with_label("重新载入");
    let save = gtk::Button::with_label("保存并应用");
    let close = gtk::Button::with_label("关闭");
    buttons.append(&reload);
    buttons.append(&save);
    buttons.append(&close);
    root.append(&buttons);

    let status = form.status.clone();
    status.set_xalign(0.0);
    status.set_wrap(true);
    status.set_opacity(0.8);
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
            match notify_reload() {
                Ok(reply) if reply.starts_with("ok") => {
                    form.status.set_text(
                        "已保存。PaPaPad 已收到通知：主题/模式即时生效；其余设置重启 PaPaPad 后生效。",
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

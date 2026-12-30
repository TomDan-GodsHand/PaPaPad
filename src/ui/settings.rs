//! PaPaPad 设置应用（独立进程）：`papapad --settings`。
//!
//! 采用 Windows 11（Fluent 2 / WinUI 3）方案 A 标准布局 + 方案 C Dock 四边可视化切换器：
//! - 左侧 NavigationView（设备头像卡 + 搜索框 + 9 大分组导航）
//! - 右侧 Mica Alt 画布 + SettingsCard / 可折叠 SettingsExpander
//! - 修改暂存在内存中，点击右上角「应用」按钮写入 `~/.config/papapad/config.toml`
//!   并通过 `papapad-control.sock` 下发 `reload-config` 热重载（无需重启 PaPaPad）。

use std::cell::{Cell, RefCell};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use tracing::warn;

use crate::core::config::{
    CLOCK_FORMAT_PRESETS, Config, DEFAULT_CLOCK_FORMAT, DockPosition, IdleProfile, StartMenuLayout,
    SurfaceMaterial, WindowScope, config_path, format_clock, style_path,
};
use crate::core::state::{ModePolicy, ThemeScheme};
use crate::core::theme::{build_accent_css, resolve_theme_class};

pub fn run(initial_page: Option<String>) {
    let app = gtk::Application::builder()
        .application_id("io.github.tomdan.papapad.settings")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| build_ui(app, initial_page.clone()));
    let _ = app.run_with_args(&["papapad-settings"]);
}

const NAV_ITEMS: &[(&str, &str, &str)] = &[
    ("home", "主页", "go-home-symbolic"),
    ("system", "系统", "computer-symbolic"),
    ("power", "电源与锁屏", "battery-good-symbolic"),
    ("network", "网络和 Internet", "network-wireless-symbolic"),
    ("devices", "蓝牙和设备", "bluetooth-active-symbolic"),
    ("personalize", "个性化", "preferences-desktop-theme-symbolic"),
    ("taskbar", "任务栏与顶栏", "preferences-desktop-display-symbolic"),
    ("input", "输入与手势", "input-keyboard-symbolic"),
    ("keyring", "密码与密钥", "dialog-password-symbolic"),
    ("face", "人脸识别", "avatar-default-symbolic"),
    ("about", "关于", "dialog-information-symbolic"),
];

const ACCENT_PRESETS: &[(&str, &str, &str)] = &[
    ("Fluent 蓝", "swatch-fluent", "#0078D4"),
    ("暖橙", "swatch-orange", "#EB762A"),
    ("翡翠绿", "swatch-green", "#10B981"),
    ("暮光紫", "swatch-purple", "#8B5CF6"),
    ("玫瑰粉", "swatch-rose", "#F43F5E"),
];

struct SettingsCtx {
    window: gtk::ApplicationWindow,
    accent_provider: gtk::CssProvider,
    config: RefCell<Config>,
    dirty: Cell<bool>,
    applied_gen: Cell<u64>,
    applied_pill: gtk::Box,
    applied_label: gtk::Label,
    apply_btn: gtk::Button,
    page_title: gtk::Label,
    stack: gtk::Stack,
    nav_buttons: RefCell<Vec<(String, gtk::Button)>>,
    active_page: RefCell<String>,
    search_list: gtk::Box,
    search_count: gtk::Label,
    dock_buttons: RefCell<Vec<(DockPosition, gtk::Button)>>,
    power_buttons: RefCell<Vec<(String, gtk::Button)>>,
    wifi_list: gtk::Box,
    wifi_summary: gtk::Label,
    wifi_scan_btn: gtk::Button,
    saved_conns_list: gtk::Box,
    active_conn_name: RefCell<Option<String>>,
    ip_conn_label: gtk::Label,
    ip_method_dd: gtk::DropDown,
    ip_addr_entry: gtk::Entry,
    ip_gw_entry: gtk::Entry,
    ip_dns_entry: gtk::Entry,
    bt_list: gtk::Box,
    bt_discovered_list: gtk::Box,
    bt_scan_btn: gtk::Button,
    devices_typecover_sub: gtk::Label,
    devices_pen_sub: gtk::Label,
    printers_box: gtk::Box,
    power_status_label: gtk::Label,
    paned: gtk::Paned,
    last_expanded_width: Cell<i32>,
    sidebar_collapsed: Cell<bool>,
    sidebar: gtk::Box,
    profile_text: gtk::Box,
    search_entry: gtk::SearchEntry,
    nav_labels: RefCell<Vec<gtk::Label>>,
    keyring_page: RefCell<Option<Rc<crate::ui::keyring_page::KeyringPageUi>>>,
    face_page: RefCell<Option<Rc<crate::ui::face_page::FacePageUi>>>,
}

impl SettingsCtx {
    fn toggle_sidebar(&self) {
        if self.sidebar_collapsed.get() {
            let w = self.last_expanded_width.get().clamp(180, 360);
            self.apply_sidebar_collapsed(false);
            self.paned.set_position(w);
        } else {
            let cur = self.paned.position();
            if cur >= 120 {
                self.last_expanded_width.set(cur.clamp(180, 360));
            }
            self.apply_sidebar_collapsed(true);
            self.paned.set_position(56);
        }
    }

    fn apply_sidebar_collapsed(&self, collapsed: bool) {
        if self.sidebar_collapsed.replace(collapsed) == collapsed {
            return;
        }
        if collapsed {
            self.sidebar.add_css_class("is-collapsed");
            self.profile_text.set_visible(false);
            self.search_entry.set_visible(false);
            for lbl in self.nav_labels.borrow().iter() {
                lbl.set_visible(false);
            }
        } else {
            self.sidebar.remove_css_class("is-collapsed");
            self.profile_text.set_visible(true);
            self.search_entry.set_visible(true);
            for lbl in self.nav_labels.borrow().iter() {
                lbl.set_visible(true);
            }
        }
    }
    fn switch_page(self: &Rc<Self>, page_id: &str) {
        *self.active_page.borrow_mut() = page_id.to_string();
        self.stack.set_visible_child_name(page_id);
        let title = NAV_ITEMS
            .iter()
            .find(|(id, _, _)| *id == page_id)
            .map(|(_, label, _)| *label)
            .unwrap_or("设置");
        self.page_title.set_text(title);
        for (id, btn) in self.nav_buttons.borrow().iter() {
            if id == page_id {
                btn.add_css_class("is-active");
            } else {
                btn.remove_css_class("is-active");
            }
        }
        if page_id != "face" {
            if let Some(fp) = self.face_page.borrow().as_ref() {
                fp.stop_active_session();
            }
        }
        if page_id == "network" {
            self.refresh_network_info();
        } else if page_id == "devices" {
            self.refresh_devices_info();
        } else if page_id == "power" {
            self.refresh_power_info();
        } else if page_id == "keyring" {
            if let Some(kp) = self.keyring_page.borrow().as_ref() {
                kp.refresh();
            }
        } else if page_id == "face" {
            if let Some(fp) = self.face_page.borrow().as_ref() {
                fp.refresh();
            }
        }
    }

    fn apply_self_theme(&self, cfg: &Config) {
        self.window.remove_css_class("theme-light");
        self.window.remove_css_class("theme-dark");
        self.window.add_css_class(resolve_theme_class(cfg.theme.scheme));
        self.window.remove_css_class("material-glass");
        self.window.remove_css_class("material-mica");
        self.window.add_css_class(cfg.theme.material.css_class());
        self.accent_provider
            .load_from_string(&build_accent_css(&cfg.theme.accent));
    }

    fn mark_dirty(&self) {
        self.dirty.set(true);
        self.apply_btn.set_sensitive(true);
        // 使之前的“已应用”自动隐藏定时器失效，持续提示有未应用的更改
        self.applied_gen.set(self.applied_gen.get() + 1);
        self.applied_label.set_text("有未应用的更改");
        self.applied_pill.set_visible(true);
    }

    fn apply_now(self: &Rc<Self>) {
        if !self.dirty.get() {
            return;
        }
        let cfg = self.config.borrow().clone();
        match write_and_reload(&cfg) {
            Ok(()) => {
                self.dirty.set(false);
                self.apply_btn.set_sensitive(false);
                self.apply_self_theme(&cfg);
                self.show_applied("已热重载应用");
            }
            Err(err) => {
                warn!(%err, "保存设置失败");
                self.show_applied("保存失败");
            }
        }
    }

    fn show_applied(self: &Rc<Self>, label: &str) {
        self.applied_label.set_text(label);
        self.applied_pill.set_visible(true);
        let token = self.applied_gen.get() + 1;
        self.applied_gen.set(token);
        let weak = Rc::downgrade(self);
        let _ = gtk::glib::timeout_add_local_once(Duration::from_millis(2000), move || {
            if let Some(ctx) = weak.upgrade() {
                if ctx.applied_gen.get() == token && !ctx.dirty.get() {
                    ctx.applied_pill.set_visible(false);
                }
            }
        });
    }

    fn refresh_power_info(self: &Rc<Self>) {
        let pct = read_battery_pct().unwrap_or(0);
        let status = read_battery_status().unwrap_or_else(|| "未知".into());
        let profile = run_cmd("powerprofilesctl", &["get"]).unwrap_or_else(|| "balanced".into());
        let source = if crate::backend::battery::external_power_online() {
            "已接通电源 · 应用「通电时」策略"
        } else {
            "使用电池 · 应用「不通电（电池）时」策略"
        };
        self.power_status_label
            .set_text(&format!("当前电量：{pct}% · 状态：{status} · {source}"));
        for (p, btn) in self.power_buttons.borrow().iter() {
            if p == profile.trim() {
                btn.add_css_class("is-active");
            } else {
                btn.remove_css_class("is-active");
            }
        }
    }

    fn refresh_network_info(self: &Rc<Self>) {
        // 活动连接详情（设备 / IPv4 / 网关 / DNS / MAC）
        let mut active_conn: Option<String> = None;
        let mut active_dev: Option<String> = None;
        if let Some(dev_status) =
            run_cmd("nmcli", &["-t", "-f", "DEVICE,TYPE,STATE,CONNECTION", "device", "status"])
        {
            for line in dev_status.lines() {
                let mut parts = line.splitn(4, ':');
                let dev = parts.next().unwrap_or("").trim();
                let kind = parts.next().unwrap_or("").trim();
                let st = parts.next().unwrap_or("").trim();
                let conn = parts.next().unwrap_or("").trim();
                if st.starts_with("connected") && !conn.is_empty() && (kind == "wifi" || kind == "ethernet") {
                    active_dev = Some(dev.to_string());
                    active_conn = Some(conn.to_string());
                    break;
                }
            }
        }
        *self.active_conn_name.borrow_mut() = active_conn.clone();

        if let Some(conn) = active_conn.as_deref() {
            let mut summary_lines = vec![format!("活动连接：{conn}（{}）", active_dev.as_deref().unwrap_or("—"))];
            let mut ip_method_is_manual = false;
            let mut ip_addr_val = String::new();
            let mut ip_gw_val = String::new();
            let mut ip_dns_val = String::new();

            if let Some(info) = run_cmd(
                "nmcli",
                &[
                    "-t",
                    "-f",
                    "ipv4.method,IP4.ADDRESS,IP4.GATEWAY,IP4.DNS,ipv4.addresses,ipv4.gateway,ipv4.dns",
                    "connection",
                    "show",
                    conn,
                ],
            ) {
                for line in info.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        let val = v.trim();
                        match k.trim() {
                            "ipv4.method" => ip_method_is_manual = val == "manual",
                            "IP4.ADDRESS[1]" | "IP4.ADDRESS" if ip_addr_val.is_empty() => {
                                ip_addr_val = val.to_string();
                            }
                            "IP4.GATEWAY" if ip_gw_val.is_empty() => {
                                ip_gw_val = val.to_string();
                            }
                            "IP4.DNS[1]" | "IP4.DNS" if !val.is_empty() => {
                                if !ip_dns_val.is_empty() {
                                    ip_dns_val.push(' ');
                                }
                                ip_dns_val.push_str(val);
                            }
                            _ => {}
                        }
                    }
                }
            }
            if !ip_addr_val.is_empty() {
                summary_lines.push(format!("IPv4：{ip_addr_val}"));
            }
            if !ip_gw_val.is_empty() {
                summary_lines.push(format!("网关：{ip_gw_val}"));
            }
            if !ip_dns_val.is_empty() {
                summary_lines.push(format!("DNS：{ip_dns_val}"));
            }
            self.wifi_summary.set_text(&summary_lines.join("  ·  "));
            self.ip_conn_label.set_text(&format!("当前配置对象：{conn}"));
            self.ip_method_dd.set_selected(if ip_method_is_manual { 1 } else { 0 });
            self.ip_addr_entry.set_text(&ip_addr_val);
            self.ip_gw_entry.set_text(&ip_gw_val);
            self.ip_dns_entry.set_text(&ip_dns_val);
        } else {
            self.wifi_summary.set_text("当前未连接到任何网络");
            self.ip_conn_label.set_text("当前无活动连接（连接 Wi‑Fi 或有线网后可编辑）");
        }

        // 已保存的网络连接
        clear_box(&self.saved_conns_list);
        if let Some(raw) = run_cmd("nmcli", &["-t", "-f", "NAME,TYPE", "connection", "show"]) {
            let mut saved_names = std::collections::HashSet::new();
            for line in raw.lines() {
                let Some((name, kind)) = line.rsplit_once(':') else {
                    continue;
                };
                if name.is_empty() || kind == "loopback" {
                    continue;
                }
                saved_names.insert(name.to_string());
                let is_cur = active_conn.as_deref() == Some(name);
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                row.add_css_class("settings-list-row");
                let texts = gtk::Box::new(gtk::Orientation::Vertical, 1);
                texts.set_hexpand(true);
                let t = gtk::Label::new(Some(&if is_cur {
                    format!("{name}（当前）")
                } else {
                    name.to_string()
                }));
                t.add_css_class("settings-row-title");
                t.set_xalign(0.0);
                let d = gtk::Label::new(Some(kind));
                d.add_css_class("settings-row-desc");
                d.set_xalign(0.0);
                texts.append(&t);
                texts.append(&d);
                let del_btn = gtk::Button::with_label("忘记");
                del_btn.add_css_class("store-btn-danger");
                let name_owned = name.to_string();
                let weak = Rc::downgrade(self);
                del_btn.connect_clicked(move |_| {
                    let n = name_owned.clone();
                    let w = weak.clone();
                    run_bg_action(
                        move || {
                            let _ = Command::new("nmcli")
                                .args(["connection", "delete", "id", &n])
                                .status();
                        },
                        move || {
                            if let Some(ctx) = w.upgrade() {
                                ctx.show_applied("已忘记连接");
                                ctx.refresh_network_info();
                            }
                        },
                    );
                });
                row.append(&texts);
                row.append(&del_btn);
                self.saved_conns_list.append(&row);
            }
        }

        // 附近 Wi‑Fi 列表
        let saved_wifi_set: std::collections::HashSet<String> = run_cmd(
            "nmcli",
            &["-t", "-f", "NAME,TYPE", "connection", "show"],
        )
        .map(|s| {
            s.lines()
                .filter_map(|l| l.rsplit_once(':'))
                .filter(|(_, t)| *t == "802-11-wireless")
                .map(|(n, _)| n.to_string())
                .collect()
        })
        .unwrap_or_default();

        clear_box(&self.wifi_list);
        let Some(raw) = run_cmd(
            "nmcli",
            &["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "device", "wifi", "list", "--rescan", "no"],
        ) else {
            let lbl = gtk::Label::new(Some("无法读取附近 Wi‑Fi 列表"));
            lbl.add_css_class("settings-row-desc");
            lbl.set_xalign(0.0);
            self.wifi_list.append(&lbl);
            return;
        };

        let mut seen = Vec::<String>::new();
        for line in raw.lines() {
            let parts: Vec<&str> = line.split(':').collect();
            if parts.len() < 4 {
                continue;
            }
            let in_use = parts[0].trim() == "*";
            let ssid = parts[1].trim();
            if ssid.is_empty() || seen.contains(&ssid.to_string()) {
                continue;
            }
            seen.push(ssid.to_string());
            let signal = parts[2].trim();
            let security = parts[3].trim();
            let is_saved = saved_wifi_set.contains(ssid);

            let row = gtk::Box::new(gtk::Orientation::Vertical, 6);
            row.add_css_class("settings-list-row");
            let top = gtk::Box::new(gtk::Orientation::Horizontal, 10);

            let icon = gtk::Image::from_icon_name(if signal.parse::<u8>().unwrap_or(0) >= 60 {
                "network-wireless-signal-excellent-symbolic"
            } else {
                "network-wireless-signal-good-symbolic"
            });
            icon.set_pixel_size(16);

            let texts = gtk::Box::new(gtk::Orientation::Vertical, 1);
            texts.set_hexpand(true);
            let title = gtk::Label::new(Some(&if in_use {
                format!("{ssid}（已连接）")
            } else if is_saved {
                format!("{ssid}（已保存）")
            } else {
                ssid.to_string()
            }));
            title.add_css_class("settings-row-title");
            title.set_xalign(0.0);
            let desc = gtk::Label::new(Some(&format!(
                "信号 {signal}% · {}",
                if security.is_empty() || security == "--" {
                    "开放网络"
                } else {
                    security
                }
            )));
            desc.add_css_class("settings-row-desc");
            desc.set_xalign(0.0);
            texts.append(&title);
            texts.append(&desc);

            let action_btn = gtk::Button::with_label(if in_use { "断开" } else { "连接" });
            action_btn.add_css_class(if in_use { "w11-btn-std" } else { "w11-btn-accent" });

            let pw_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            pw_box.set_visible(false);
            let pw_entry = gtk::PasswordEntry::new();
            pw_entry.set_hexpand(true);
            pw_entry.set_show_peek_icon(true);
            let pw_confirm = gtk::Button::with_label("确定连接");
            pw_confirm.add_css_class("w11-btn-accent");
            pw_box.append(&pw_entry);
            pw_box.append(&pw_confirm);

            let is_secured = !security.is_empty() && security != "--";
            let ssid_owned = ssid.to_string();
            {
                let weak = Rc::downgrade(self);
                let pw_box_c = pw_box.clone();
                let ssid_c = ssid_owned.clone();
                action_btn.connect_clicked(move |_| {
                    if in_use {
                        let s = ssid_c.clone();
                        let w = weak.clone();
                        run_bg_action(
                            move || {
                                let _ = Command::new("nmcli")
                                    .args(["connection", "down", "id", &s])
                                    .status();
                            },
                            move || {
                                if let Some(ctx) = w.upgrade() {
                                    ctx.show_applied("已断开 Wi‑Fi");
                                    ctx.refresh_network_info();
                                }
                            },
                        );
                    } else if is_secured && !is_saved {
                        pw_box_c.set_visible(!pw_box_c.is_visible());
                    } else {
                        let s = ssid_c.clone();
                        let w = weak.clone();
                        run_bg_action(
                            move || {
                                let _ = Command::new("nmcli")
                                    .args(["device", "wifi", "connect", &s])
                                    .status();
                            },
                            move || {
                                if let Some(ctx) = w.upgrade() {
                                    ctx.show_applied("已发起 Wi‑Fi 连接");
                                    ctx.refresh_network_info();
                                }
                            },
                        );
                    }
                });
            }
            {
                let weak = Rc::downgrade(self);
                let pw_entry_c = pw_entry.clone();
                let ssid_c = ssid_owned.clone();
                pw_confirm.connect_clicked(move |_| {
                    let password = pw_entry_c.text().to_string();
                    let s = ssid_c.clone();
                    let w = weak.clone();
                    run_bg_action(
                        move || {
                            let _ = Command::new("nmcli")
                                .args(["device", "wifi", "connect", &s, "password", &password])
                                .status();
                        },
                        move || {
                            if let Some(ctx) = w.upgrade() {
                                ctx.show_applied("已发起 Wi‑Fi 连接");
                                ctx.refresh_network_info();
                            }
                        },
                    );
                });
            }

            top.append(&icon);
            top.append(&texts);
            if is_saved && !in_use {
                let forget_btn = gtk::Button::with_label("忘记");
                forget_btn.add_css_class("store-btn-danger");
                let s = ssid_owned;
                let w = Rc::downgrade(self);
                forget_btn.connect_clicked(move |_| {
                    let s2 = s.clone();
                    let w2 = w.clone();
                    run_bg_action(
                        move || {
                            let _ = Command::new("nmcli")
                                .args(["connection", "delete", "id", &s2])
                                .status();
                        },
                        move || {
                            if let Some(ctx) = w2.upgrade() {
                                ctx.show_applied("已忘记 Wi‑Fi");
                                ctx.refresh_network_info();
                            }
                        },
                    );
                });
                top.append(&forget_btn);
            }
            top.append(&action_btn);
            row.append(&top);
            row.append(&pw_box);
            self.wifi_list.append(&row);
        }
        if seen.is_empty() {
            let lbl = gtk::Label::new(Some("未扫描到可用 Wi‑Fi 热点"));
            lbl.add_css_class("settings-row-desc");
            lbl.set_xalign(0.0);
            self.wifi_list.append(&lbl);
        }
    }

    fn refresh_devices_info(self: &Rc<Self>) {
        // 蓝牙已配对设备
        clear_box(&self.bt_list);
        let mut paired_macs = std::collections::HashSet::new();
        if let Some(raw) = run_cmd("bluetoothctl", &["devices", "Paired"]) {
            let mut count = 0usize;
            for line in raw.lines() {
                let mut parts = line.splitn(3, ' ');
                if parts.next() != Some("Device") {
                    continue;
                }
                let Some(mac) = parts.next() else { continue };
                paired_macs.insert(mac.to_string());
                let name = parts.next().unwrap_or(mac);
                let info = run_cmd("bluetoothctl", &["info", mac]).unwrap_or_default();
                let connected = info.contains("Connected: yes");
                let trusted = info.contains("Trusted: yes");
                let battery_str = info
                    .lines()
                    .find(|l| l.contains("Battery Percentage:"))
                    .and_then(|l| l.split('(').nth(1))
                    .and_then(|s| s.strip_suffix(')'))
                    .map(|p| format!(" · 电量 {p}%"))
                    .unwrap_or_default();
                count += 1;

                let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                row.add_css_class("settings-list-row");
                let icon = gtk::Image::from_icon_name("bluetooth-active-symbolic");
                icon.set_pixel_size(16);
                let texts = gtk::Box::new(gtk::Orientation::Vertical, 1);
                texts.set_hexpand(true);
                let t = gtk::Label::new(Some(name));
                t.add_css_class("settings-row-title");
                t.set_xalign(0.0);
                let d = gtk::Label::new(Some(&format!(
                    "{mac} · {}{battery_str}",
                    if connected { "已连接" } else { "已配对 · 未连接" }
                )));
                d.add_css_class("settings-row-desc");
                d.set_xalign(0.0);
                texts.append(&t);
                texts.append(&d);

                let trust_btn = gtk::Button::with_label(if trusted { "已信任" } else { "信任" });
                trust_btn.add_css_class("w11-btn-std");
                {
                    let m = mac.to_string();
                    let w = Rc::downgrade(self);
                    trust_btn.connect_clicked(move |_| {
                        let m2 = m.clone();
                        let w2 = w.clone();
                        run_bg_action(
                            move || {
                                let verb = if trusted { "untrust" } else { "trust" };
                                let _ = Command::new("bluetoothctl").args([verb, &m2]).status();
                            },
                            move || {
                                if let Some(ctx) = w2.upgrade() {
                                    ctx.show_applied(if trusted { "已取消信任" } else { "已设为信任" });
                                    ctx.refresh_devices_info();
                                }
                            },
                        );
                    });
                }

                let unpair_btn = gtk::Button::with_label("取消配对");
                unpair_btn.add_css_class("store-btn-danger");
                {
                    let m = mac.to_string();
                    let w = Rc::downgrade(self);
                    unpair_btn.connect_clicked(move |_| {
                        let m2 = m.clone();
                        let w2 = w.clone();
                        run_bg_action(
                            move || {
                                let _ = Command::new("bluetoothctl").args(["remove", &m2]).status();
                            },
                            move || {
                                if let Some(ctx) = w2.upgrade() {
                                    ctx.show_applied("已取消配对");
                                    ctx.refresh_devices_info();
                                }
                            },
                        );
                    });
                }

                let btn = gtk::Button::with_label(if connected { "断开" } else { "连接" });
                btn.add_css_class(if connected { "w11-btn-std" } else { "w11-btn-accent" });
                let mac_owned = mac.to_string();
                let weak = Rc::downgrade(self);
                btn.connect_clicked(move |_| {
                    let m2 = mac_owned.clone();
                    let w2 = weak.clone();
                    run_bg_action(
                        move || {
                            let verb = if connected { "disconnect" } else { "connect" };
                            let _ = Command::new("bluetoothctl").args([verb, &m2]).status();
                        },
                        move || {
                            if let Some(ctx) = w2.upgrade() {
                                ctx.show_applied(if connected { "蓝牙已断开" } else { "已发起蓝牙连接" });
                                ctx.refresh_devices_info();
                            }
                        },
                    );
                });
                row.append(&icon);
                row.append(&texts);
                row.append(&trust_btn);
                row.append(&unpair_btn);
                row.append(&btn);
                self.bt_list.append(&row);
            }
            if count == 0 {
                let lbl = gtk::Label::new(Some("暂无已配对蓝牙设备"));
                lbl.add_css_class("settings-row-desc");
                lbl.set_xalign(0.0);
                self.bt_list.append(&lbl);
            }
        } else {
            let lbl = gtk::Label::new(Some("bluetoothctl 不可用"));
            lbl.add_css_class("settings-row-desc");
            lbl.set_xalign(0.0);
            self.bt_list.append(&lbl);
        }

        // 发现的附近未配对设备
        clear_box(&self.bt_discovered_list);
        if let Some(raw) = run_cmd("bluetoothctl", &["devices"]) {
            let mut found = 0usize;
            for line in raw.lines() {
                let mut parts = line.splitn(3, ' ');
                if parts.next() != Some("Device") {
                    continue;
                }
                let Some(mac) = parts.next() else { continue };
                if paired_macs.contains(mac) {
                    continue;
                }
                let name = parts.next().unwrap_or(mac);
                found += 1;
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                row.add_css_class("settings-list-row");
                let texts = gtk::Box::new(gtk::Orientation::Vertical, 1);
                texts.set_hexpand(true);
                let t = gtk::Label::new(Some(name));
                t.add_css_class("settings-row-title");
                t.set_xalign(0.0);
                let d = gtk::Label::new(Some(mac));
                d.add_css_class("settings-row-desc");
                d.set_xalign(0.0);
                texts.append(&t);
                texts.append(&d);
                let pair_btn = gtk::Button::with_label("配对并连接");
                pair_btn.add_css_class("w11-btn-accent");
                let m = mac.to_string();
                let w = Rc::downgrade(self);
                pair_btn.connect_clicked(move |_| {
                    let m2 = m.clone();
                    let w2 = w.clone();
                    run_bg_action(
                        move || {
                            let _ = Command::new("bluetoothctl").args(["pair", &m2]).status();
                            let _ = Command::new("bluetoothctl").args(["trust", &m2]).status();
                            let _ = Command::new("bluetoothctl").args(["connect", &m2]).status();
                        },
                        move || {
                            if let Some(ctx) = w2.upgrade() {
                                ctx.show_applied("已完成配对尝试");
                                ctx.refresh_devices_info();
                            }
                        },
                    );
                });
                row.append(&texts);
                row.append(&pair_btn);
                self.bt_discovered_list.append(&row);
            }
            if found == 0 {
                let lbl = gtk::Label::new(Some("点击右上角「扫描设备 (6秒)」搜索附近蓝牙设备"));
                lbl.add_css_class("settings-row-desc");
                lbl.set_xalign(0.0);
                self.bt_discovered_list.append(&lbl);
            }
        }

        // Type Cover 检测
        let tc_present = std::fs::read_to_string("/proc/bus/input/devices")
            .map(|text| text.to_lowercase().contains("type cover"))
            .unwrap_or(false);
        self.devices_typecover_sub.set_text(if tc_present {
            "Microsoft Surface Type Cover 已连接（桌面模式）"
        } else {
            "当前未连接 Type Cover（平板模式）"
        });

        // Surface 触摸笔与 iptsd
        let iptsd_conf = std::fs::read_to_string("/etc/iptsd.conf").unwrap_or_default();
        let palm = iptsd_conf.lines().any(|l| l.trim() == "DisableOnPalm = true");
        let stylus = iptsd_conf.lines().any(|l| l.trim() == "DisableOnStylus = true");
        let iptsd_active = run_cmd("systemctl", &["is-active", "iptsd@dev-hidraw1.service"])
            .map(|s| s.trim() == "active")
            .unwrap_or(false);
        self.devices_pen_sub.set_text(&format!(
            "iptsd：{} · 笔防误触：{} · 掌压防误触：{}",
            if iptsd_active { "运行中" } else { "未运行/其他设备" },
            if stylus { "已开启" } else { "未开启" },
            if palm { "已开启" } else { "未开启" },
        ));

        // 打印机
        clear_box(&self.printers_box);
        if let Some(lp) = run_cmd("lpstat", &["-p"]) {
            let lines: Vec<&str> = lp.lines().filter(|l| !l.trim().is_empty()).collect();
            if lines.is_empty() {
                let lbl = gtk::Label::new(Some("未检测到已配置的打印机"));
                lbl.add_css_class("settings-row-desc");
                lbl.set_xalign(0.0);
                self.printers_box.append(&lbl);
            } else {
                for line in lines {
                    let lbl = gtk::Label::new(Some(line));
                    lbl.add_css_class("settings-row-title");
                    lbl.set_xalign(0.0);
                    lbl.set_wrap(true);
                    self.printers_box.append(&lbl);
                }
            }
        } else {
            let lbl = gtk::Label::new(Some("当前未安装或未启用打印服务（CUPS）"));
            lbl.add_css_class("settings-row-desc");
            lbl.set_xalign(0.0);
            self.printers_box.append(&lbl);
        }
    }

    fn update_search(self: &Rc<Self>, query: &str) {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            let cur = self.active_page.borrow().clone();
            self.switch_page(&cur);
            return;
        }
        self.stack.set_visible_child_name("search");
        self.page_title.set_text("搜索结果");
        clear_box(&self.search_list);

        let entries: &[(&str, &str, &str)] = &[
            ("system", "双态形态策略", "自动感知 / 锁定桌面 / 锁定平板"),
            ("system", "切回桌面恢复横屏", "接回键盘时自动恢复横屏"),
            ("system", "自动亮度", "环境光传感器自动调节屏幕亮度与范围"),
            ("power", "电源档位", "性能 / 均衡 / 省电 · 通电自动性能"),
            ("power", "空闲锁屏与电源超时", "锁屏 / 息屏 / Modern Standby / 休眠"),
            ("network", "Wi‑Fi 与网络", "开关 Wi‑Fi、扫描、连接热点、有线网状态"),
            ("network", "IPv4 与 DNS 设置", "配置 DHCP、静态 IP 地址、默认网关、DNS 服务器"),
            ("devices", "蓝牙设备", "开关蓝牙、连接、信任、取消配对设备"),
            ("devices", "扫描蓝牙设备", "发现并配对附近的蓝牙设备"),
            ("devices", "Type Cover 与鼠标", "键盘连接状态"),
            ("devices", "Surface 触摸笔与触屏", "iptsd 与防误触状态"),
            ("devices", "打印机", "查看系统打印机列表"),
            ("personalize", "桌面背景图片", "亮色/暗色壁纸预览与选择"),
            ("personalize", "壁纸填充方式", "填充裁剪、适应居中、拉伸铺满、居中原尺寸、平铺"),
            ("personalize", "主题模式", "跟随系统 / 亮色 / 暗色"),
            ("personalize", "表面材质", "Acrylic 亚克力 / Mica 云母"),
            ("personalize", "主题强调色", "全局 Accent 高亮颜色"),
            ("taskbar", "Dock 停靠位置", "顶部 / 底部 / 左侧 / 右侧"),
            ("taskbar", "顶栏高度与时间格式", "桌面/平板高度、电量百分比、时间预览"),
            ("taskbar", "开始菜单布局", "居中单列 / 全屏"),
            ("input", "平板边缘呼出阈值", "从停靠边向内滑动呼出 Dock"),
            ("input", "虚拟键盘", "自动弹出与横竖屏高度"),
            ("input", "触屏手势", "五指捏合、底边横滑切窗与边缘滑出开关"),
            ("keyring", "密码与密钥", "管理 gnome-keyring 密钥环、查看/复制/新建/删除凭据与锁定解锁"),
            ("face", "人脸识别", "Windows Hello 红外刷脸、录入人脸、测试识别与开机密钥环自动解锁"),
        ];

        let mut matched = 0usize;
        for (page, title, desc) in entries {
            if title.to_lowercase().contains(&q) || desc.to_lowercase().contains(&q) {
                matched += 1;
                let btn = gtk::Button::with_label("前往");
                btn.add_css_class("w11-btn-std");
                let weak = Rc::downgrade(self);
                let target = (*page).to_string();
                btn.connect_clicked(move |_| {
                    if let Some(ctx) = weak.upgrade() {
                        ctx.switch_page(&target);
                    }
                });
                self.search_list
                    .append(&settings_card(title, desc, &btn));
            }
        }
        self.search_count
            .set_text(&format!("查找 “{}” · 找到 {matched} 项", query.trim()));
    }
}

fn build_ui(app: &gtk::Application, initial_page: Option<String>) {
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
    window.set_title(Some("设置"));
    window.set_default_size(980, 700);
    window.add_css_class("papapad-surface");
    window.add_css_class("settings-window");
    window.add_css_class(resolve_theme_class(config.theme.scheme));
    window.add_css_class(config.theme.material.css_class());

    let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
    paned.add_css_class("settings-paned");
    paned.set_hexpand(true);
    paned.set_vexpand(true);
    paned.set_wide_handle(false);
    window.set_child(Some(&paned));

    // ── 左侧导航栏（Win11 NavigationView · 可拖拽调宽 & 收缩图标模式） ─
    let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 10);
    sidebar.add_css_class("settings-sidebar");
    sidebar.set_size_request(56, -1);

    let sidebar_toggle_btn = gtk::Button::from_icon_name("open-menu-symbolic");
    sidebar_toggle_btn.add_css_class("f2-btn-subtle");
    sidebar_toggle_btn.set_halign(gtk::Align::Start);
    sidebar_toggle_btn.set_tooltip_text(Some("展开 / 收起导航栏"));
    sidebar.append(&sidebar_toggle_btn);

    let profile = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    profile.add_css_class("settings-profile");
    let avatar = gtk::Label::new(Some("TD"));
    avatar.add_css_class("settings-avatar");
    avatar.set_halign(gtk::Align::Center);
    avatar.set_valign(gtk::Align::Center);
    let profile_text = gtk::Box::new(gtk::Orientation::Vertical, 1);
    let user_name = gtk::Label::new(Some(&std::env::var("USER").unwrap_or_else(|_| "tomdan".into())));
    user_name.add_css_class("settings-user-name");
    user_name.set_xalign(0.0);
    let device_sub = gtk::Label::new(Some("Surface Pro 7+"));
    device_sub.add_css_class("settings-row-desc");
    device_sub.set_xalign(0.0);
    profile_text.append(&user_name);
    profile_text.append(&device_sub);
    profile.append(&avatar);
    profile.append(&profile_text);
    sidebar.append(&profile);

    let search = gtk::SearchEntry::new();
    search.add_css_class("settings-search");
    search.set_placeholder_text(Some("查找设置"));
    sidebar.append(&search);

    let nav_list = gtk::Box::new(gtk::Orientation::Vertical, 2);
    nav_list.set_vexpand(true);
    sidebar.append(&nav_list);

    // ── 右侧内容区 ─────────────────────────────────────────────────────
    let content_col = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content_col.add_css_class("settings-content-col");
    content_col.set_hexpand(true);
    content_col.set_vexpand(true);

    let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    header.add_css_class("settings-header");
    let page_title = gtk::Label::new(Some("主页"));
    page_title.add_css_class("settings-page-title");
    page_title.set_xalign(0.0);
    page_title.set_hexpand(true);

    let applied_pill = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    applied_pill.add_css_class("settings-applied-pill");
    applied_pill.set_valign(gtk::Align::Center);
    applied_pill.set_visible(false);
    let applied_icon = gtk::Image::from_icon_name("emblem-ok-symbolic");
    applied_icon.set_pixel_size(13);
    let applied_label = gtk::Label::new(Some("已热重载应用"));
    applied_pill.append(&applied_icon);
    applied_pill.append(&applied_label);

    let apply_btn = gtk::Button::with_label("应用");
    apply_btn.add_css_class("w11-btn-accent");
    apply_btn.set_valign(gtk::Align::Center);
    apply_btn.set_sensitive(false);

    header.append(&page_title);
    header.append(&applied_pill);
    header.append(&apply_btn);
    content_col.append(&header);

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_hexpand(true);
    scroll.set_vexpand(true);
    content_col.append(&scroll);

    let stack = gtk::Stack::new();
    stack.add_css_class("settings-stack");
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_transition_duration(120);
    stack.set_hhomogeneous(false);
    stack.set_vhomogeneous(false);
    scroll.set_child(Some(&stack));

    paned.set_start_child(Some(&sidebar));
    paned.set_end_child(Some(&content_col));
    paned.set_resize_start_child(false);
    paned.set_shrink_start_child(true);
    paned.set_resize_end_child(true);
    paned.set_shrink_end_child(false);
    paned.set_position(244);

    // 预建动态引用控件
    let search_count = gtk::Label::new(Some(""));
    search_count.add_css_class("settings-row-desc");
    search_count.set_xalign(0.0);
    let search_list = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let wifi_summary = gtk::Label::new(Some("读取中…"));
    wifi_summary.add_css_class("settings-row-desc");
    wifi_summary.set_xalign(0.0);
    let wifi_list = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let wifi_scan_btn = gtk::Button::with_label("扫描 Wi‑Fi");
    wifi_scan_btn.add_css_class("w11-btn-accent");
    let saved_conns_list = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let ip_conn_label = gtk::Label::new(Some("读取中…"));
    ip_conn_label.add_css_class("settings-row-desc");
    ip_conn_label.set_xalign(0.0);
    let ip_method_dd = gtk::DropDown::from_strings(&["自动 (DHCP)", "手动 (静态 IP)"]);
    let ip_addr_entry = gtk::Entry::new();
    ip_addr_entry.set_placeholder_text(Some("例如 192.168.1.100/24"));
    let ip_gw_entry = gtk::Entry::new();
    ip_gw_entry.set_placeholder_text(Some("例如 192.168.1.1"));
    let ip_dns_entry = gtk::Entry::new();
    ip_dns_entry.set_placeholder_text(Some("例如 223.5.5.5 119.29.29.29"));
    let bt_list = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let bt_discovered_list = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let bt_scan_btn = gtk::Button::with_label("扫描设备 (6秒)");
    bt_scan_btn.add_css_class("w11-btn-accent");
    let devices_typecover_sub = gtk::Label::new(Some("检测中…"));
    devices_typecover_sub.add_css_class("settings-row-desc");
    devices_typecover_sub.set_xalign(0.0);
    let devices_pen_sub = gtk::Label::new(Some("检测中…"));
    devices_pen_sub.add_css_class("settings-row-desc");
    devices_pen_sub.set_xalign(0.0);
    let printers_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let power_status_label = gtk::Label::new(Some("读取中…"));
    power_status_label.add_css_class("settings-row-desc");
    power_status_label.set_xalign(0.0);

    let ctx = Rc::new(SettingsCtx {
        window: window.clone(),
        accent_provider,
        config: RefCell::new(config.clone()),
        dirty: Cell::new(false),
        applied_gen: Cell::new(0),
        applied_pill,
        applied_label,
        apply_btn: apply_btn.clone(),
        page_title,
        stack: stack.clone(),
        nav_buttons: RefCell::new(Vec::new()),
        active_page: RefCell::new("home".into()),
        search_list: search_list.clone(),
        search_count: search_count.clone(),
        dock_buttons: RefCell::new(Vec::new()),
        power_buttons: RefCell::new(Vec::new()),
        wifi_list: wifi_list.clone(),
        wifi_summary: wifi_summary.clone(),
        wifi_scan_btn: wifi_scan_btn.clone(),
        saved_conns_list: saved_conns_list.clone(),
        active_conn_name: RefCell::new(None),
        ip_conn_label: ip_conn_label.clone(),
        ip_method_dd: ip_method_dd.clone(),
        ip_addr_entry: ip_addr_entry.clone(),
        ip_gw_entry: ip_gw_entry.clone(),
        ip_dns_entry: ip_dns_entry.clone(),
        bt_list: bt_list.clone(),
        bt_discovered_list: bt_discovered_list.clone(),
        bt_scan_btn: bt_scan_btn.clone(),
        devices_typecover_sub: devices_typecover_sub.clone(),
        devices_pen_sub: devices_pen_sub.clone(),
        printers_box: printers_box.clone(),
        power_status_label: power_status_label.clone(),
        paned: paned.clone(),
        last_expanded_width: Cell::new(244),
        sidebar_collapsed: Cell::new(false),
        sidebar: sidebar.clone(),
        profile_text: profile_text.clone(),
        search_entry: search.clone(),
        nav_labels: RefCell::new(Vec::new()),
        keyring_page: RefCell::new(None),
        face_page: RefCell::new(None),
    });

    {
        let weak = Rc::downgrade(&ctx);
        sidebar_toggle_btn.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.toggle_sidebar();
            }
        });
    }

    {
        let weak = Rc::downgrade(&ctx);
        paned.connect_position_notify(move |p| {
            let pos = p.position();
            if let Some(ctx) = weak.upgrade() {
                if pos < 120 {
                    ctx.apply_sidebar_collapsed(true);
                } else {
                    ctx.last_expanded_width.set(pos.clamp(180, 360));
                    ctx.apply_sidebar_collapsed(false);
                }
            }
        });
    }

    {
        let weak = Rc::downgrade(&ctx);
        apply_btn.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.apply_now();
            }
        });
    }

    // 构建导航按钮
    for (id, label, icon_name) in NAV_ITEMS {
        let btn = gtk::Button::new();
        btn.add_css_class("settings-nav-btn");
        btn.set_tooltip_text(Some(label));
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let indicator = gtk::Box::new(gtk::Orientation::Vertical, 0);
        indicator.add_css_class("settings-nav-indicator");
        let icon = gtk::Image::from_icon_name(icon_name);
        icon.set_pixel_size(16);
        let lbl = gtk::Label::new(Some(label));
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        row.append(&indicator);
        row.append(&icon);
        row.append(&lbl);
        btn.set_child(Some(&row));

        let weak = Rc::downgrade(&ctx);
        let target = (*id).to_string();
        let search_c = search.clone();
        btn.connect_clicked(move |_| {
            search_c.set_text("");
            if let Some(ctx) = weak.upgrade() {
                ctx.switch_page(&target);
            }
        });
        nav_list.append(&btn);
        ctx.nav_buttons.borrow_mut().push(((*id).to_string(), btn));
        ctx.nav_labels.borrow_mut().push(lbl);
    }

    // 搜索框监听
    {
        let weak = Rc::downgrade(&ctx);
        search.connect_search_changed(move |entry| {
            if let Some(ctx) = weak.upgrade() {
                ctx.update_search(&entry.text());
            }
        });
    }

    // ── 页面 1：主页 ──────────────────────────────────────────────────
    let home = page_box();
    let hero = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    hero.add_css_class("settings-card");
    hero.add_css_class("settings-hero-card");
    let hero_badge = gtk::Label::new(Some("SP7+"));
    hero_badge.add_css_class("settings-hero-badge");
    hero_badge.set_valign(gtk::Align::Center);
    let hero_text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    hero_text.set_hexpand(true);
    let hero_name = gtk::Label::new(Some("Surface Pro 7+"));
    hero_name.add_css_class("settings-hero-title");
    hero_name.set_xalign(0.0);
    let hero_sub = gtk::Label::new(Some("Arch Linux · linux-surface · niri Wayland · 配置即改即生效"));
    hero_sub.add_css_class("settings-row-desc");
    hero_sub.set_xalign(0.0);
    hero_text.append(&hero_name);
    hero_text.append(&hero_sub);
    hero.append(&hero_badge);
    hero.append(&hero_text);
    home.append(&hero);

    let rec_title = gtk::Label::new(Some("常用设置"));
    rec_title.add_css_class("settings-group-label");
    rec_title.set_xalign(0.0);
    home.append(&rec_title);

    for (page, title, desc) in [
        ("personalize", "个性化", "桌面壁纸图片、亮/暗主题、Acrylic/Mica 与强调色"),
        ("taskbar", "任务栏与顶栏", "Dock 四边可视化切换、顶栏高度与时间格式"),
        ("power", "电源与锁屏", "电源档位切换、空闲锁屏/息屏/睡眠/休眠超时"),
        ("devices", "蓝牙和设备", "蓝牙设备、Type Cover、触摸笔与打印机"),
        ("keyring", "密码与密钥", "管理 gnome-keyring 密钥环、查看/复制/新建与锁定解锁"),
        ("face", "人脸识别", "红外摄像头人脸录入、识别测试与开机刷脸解锁状态"),
    ] {
        let btn = gtk::Button::with_label("打开");
        btn.add_css_class("w11-btn-std");
        let weak = Rc::downgrade(&ctx);
        let target = page.to_string();
        btn.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.switch_page(&target);
            }
        });
        home.append(&settings_card(title, desc, &btn));
    }
    stack.add_named(&home, Some("home"));

    // ── 页面 2：系统（仅保留双态与屏幕方向策略） ──────────────────────
    let system = page_box();
    let mode_dd = gtk::DropDown::from_strings(&["自动感知", "锁定桌面", "锁定平板"]);
    mode_dd.set_selected(match config.mode.policy {
        ModePolicy::Auto => 0,
        ModePolicy::ForceDesktop => 1,
        ModePolicy::ForceTablet => 2,
    });
    {
        let weak = Rc::downgrade(&ctx);
        mode_dd.connect_selected_notify(move |dd| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().mode.policy = match dd.selected() {
                    1 => ModePolicy::ForceDesktop,
                    2 => ModePolicy::ForceTablet,
                    _ => ModePolicy::Auto,
                };
                ctx.mark_dirty();
            }
        });
    }
    system.append(&settings_card(
        "双态形态策略",
        "自动感知 Type Cover 插拔与平板开关，或手动锁定模式",
        &mode_dd,
    ));

    let restore_sw = gtk::Switch::new();
    restore_sw.set_active(config.mode.desktop_restore_landscape);
    {
        let weak = Rc::downgrade(&ctx);
        restore_sw.connect_state_set(move |_, active| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().mode.desktop_restore_landscape = active;
                ctx.mark_dirty();
            }
            gtk::glib::Propagation::Proceed
        });
    }
    system.append(&settings_card(
        "切回桌面恢复横屏",
        "接回键盘时自动将屏幕旋转回 Normal 横屏",
        &restore_sw,
    ));

    let als_group = gtk::Label::new(Some("显示与自动亮度"));
    als_group.add_css_class("settings-group-label");
    als_group.set_xalign(0.0);
    system.append(&als_group);

    let als_desc = probe_ambient_light_status();
    let auto_bright_sw = gtk::Switch::new();
    auto_bright_sw.set_active(config.brightness.auto_enabled);
    {
        let weak = Rc::downgrade(&ctx);
        auto_bright_sw.connect_state_set(move |_, active| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().brightness.auto_enabled = active;
                ctx.mark_dirty();
            }
            gtk::glib::Propagation::Proceed
        });
    }
    system.append(&settings_card("自动调整亮度", &als_desc, &auto_bright_sw));

    let min_b = spin(1.0, 80.0, config.brightness.min_pct as f64);
    let max_b = spin(20.0, 100.0, config.brightness.max_pct as f64);
    let hyst_b = spin(1.0, 15.0, config.brightness.hysteresis_pct as f64);
    let b_summary = format!(
        "范围 {}% – {}% · 灵敏度死区 {}%",
        config.brightness.min_pct, config.brightness.max_pct, config.brightness.hysteresis_pct
    );
    let (b_exp, b_body, b_sub_label) = settings_expander("自动亮度参数", &b_summary);
    b_body.append(&inline_row("最低自动亮度（%）", "全黑环境下的下限亮度", &min_b));
    b_body.append(&inline_row("最高自动亮度（%）", "强光环境下的上限亮度", &max_b));
    b_body.append(&inline_row("灵敏度死区（%）", "变化超过该阈值才平滑调光", &hyst_b));
    {
        let bind_b = |sp: &gtk::SpinButton,
                      ctx_w: std::rc::Weak<SettingsCtx>,
                      min_s: gtk::SpinButton,
                      max_s: gtk::SpinButton,
                      hyst_s: gtk::SpinButton,
                      sub_lbl: gtk::Label| {
            sp.connect_value_changed(move |_| {
                let lo = min_s.value().round().clamp(1.0, 80.0) as u8;
                let hi = (max_s.value().round().clamp(20.0, 100.0) as u8).max(lo);
                let hy = hyst_s.value().round().clamp(1.0, 15.0) as u8;
                sub_lbl.set_text(&format!("范围 {lo}% – {hi}% · 灵敏度死区 {hy}%"));
                if let Some(ctx) = ctx_w.upgrade() {
                    let mut cfg = ctx.config.borrow_mut();
                    cfg.brightness.min_pct = lo;
                    cfg.brightness.max_pct = hi;
                    cfg.brightness.hysteresis_pct = hy;
                    drop(cfg);
                    ctx.mark_dirty();
                }
            });
        };
        bind_b(
            &min_b,
            Rc::downgrade(&ctx),
            min_b.clone(),
            max_b.clone(),
            hyst_b.clone(),
            b_sub_label.clone(),
        );
        bind_b(
            &max_b,
            Rc::downgrade(&ctx),
            min_b.clone(),
            max_b.clone(),
            hyst_b.clone(),
            b_sub_label.clone(),
        );
        bind_b(
            &hyst_b,
            Rc::downgrade(&ctx),
            min_b.clone(),
            max_b.clone(),
            hyst_b.clone(),
            b_sub_label.clone(),
        );
    }
    system.append(&b_exp);
    stack.add_named(&system, Some("system"));

    // ── 页面 3：电源与锁屏（独立栏） ──────────────────────────────────
    let power = page_box();
    let power_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    power_card.add_css_class("settings-card");
    power_card.add_css_class("settings-card-pad");
    let power_top = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let power_title = gtk::Label::new(Some("电源档位（PPD）"));
    power_title.add_css_class("settings-row-title");
    power_title.set_xalign(0.0);
    power_title.set_hexpand(true);
    power_top.append(&power_title);
    power_top.append(&power_status_label);
    power_card.append(&power_top);

    let power_btn_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    power_btn_row.set_homogeneous(true);
    for (profile_id, label) in [
        ("power-saver", "省电"),
        ("balanced", "均衡"),
        ("performance", "性能"),
    ] {
        let btn = gtk::Button::with_label(label);
        btn.add_css_class("settings-seg-btn");
        let pid = profile_id.to_string();
        let weak = Rc::downgrade(&ctx);
        btn.connect_clicked(move |_| {
            let _ = Command::new("powerprofilesctl").args(["set", &pid]).status();
            if let Some(ctx) = weak.upgrade() {
                ctx.show_applied("电源档位");
                ctx.refresh_power_info();
            }
        });
        power_btn_row.append(&btn);
        ctx.power_buttons
            .borrow_mut()
            .push((profile_id.to_string(), btn));
    }
    power_card.append(&power_btn_row);
    let auto_hint = gtk::Label::new(Some(
        "自动切换规则：通电 → 性能 · 拔电 ≥ 20% → 均衡 · 拔电 < 20% → 省电（手动切换会保持到下次电源状态变化）",
    ));
    auto_hint.add_css_class("settings-row-desc");
    auto_hint.set_xalign(0.0);
    auto_hint.set_wrap(true);
    power_card.append(&auto_hint);
    power.append(&power_card);

    // 可折叠 SettingsExpander：通电与不通电（电池）各一套空闲与锁屏超时
    let idle_hint = gtk::Label::new(Some(
        "两套策略按当前供电状态自动切换：通电可设为只锁屏息屏、不睡眠不休眠（适合长时间任务）；不通电时用更短的超时保续航。修改后点击右上角「应用」生效。",
    ));
    idle_hint.add_css_class("settings-row-desc");
    idle_hint.set_xalign(0.0);
    idle_hint.set_wrap(true);
    power.append(&idle_hint);
    power.append(&build_idle_profile_expander(&ctx, false));
    power.append(&build_idle_profile_expander(&ctx, true));
    stack.add_named(&power, Some("power"));

    // ── 页面 4：网络和 Internet ────────────────────────────────────────
    let network = page_box();
    let wifi_sw = gtk::Switch::new();
    let wifi_on = run_cmd("nmcli", &["-t", "radio", "wifi"])
        .map(|s| s.trim() == "enabled")
        .unwrap_or(true);
    wifi_sw.set_active(wifi_on);
    {
        let weak = Rc::downgrade(&ctx);
        wifi_sw.connect_state_set(move |_, active| {
            let _ = Command::new("nmcli")
                .args(["radio", "wifi", if active { "on" } else { "off" }])
                .status();
            if let Some(ctx) = weak.upgrade() {
                ctx.show_applied(if active { "Wi‑Fi 已开启" } else { "Wi‑Fi 已关闭" });
                ctx.refresh_network_info();
            }
            gtk::glib::Propagation::Proceed
        });
    }
    network.append(&settings_card("Wi‑Fi 开关", "启用或关闭无线网络", &wifi_sw));

    let net_status_card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    net_status_card.add_css_class("settings-card");
    net_status_card.add_css_class("settings-card-pad");
    let net_head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let net_head_title = gtk::Label::new(Some("当前连接状态"));
    net_head_title.add_css_class("settings-row-title");
    net_head_title.set_xalign(0.0);
    net_head_title.set_hexpand(true);
    let refresh_net_btn = gtk::Button::with_label("刷新");
    refresh_net_btn.add_css_class("w11-btn-std");
    {
        let weak = Rc::downgrade(&ctx);
        refresh_net_btn.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.refresh_network_info();
            }
        });
    }
    net_head.append(&net_head_title);
    net_head.append(&refresh_net_btn);
    net_status_card.append(&net_head);
    net_status_card.append(&wifi_summary);
    network.append(&net_status_card);

    let (ip_exp, ip_body, _) = settings_expander("IPv4 与 DNS 设置", "配置 DHCP / 静态 IP、默认网关与 DNS 服务器");
    ip_body.append(&inline_row("目标连接", "", &ip_conn_label));
    ip_body.append(&inline_row("IP 分配方式", "选择自动 DHCP 或手动静态 IP", &ip_method_dd));
    ip_body.append(&inline_row("IP 地址 / 前缀", "手动模式必填，如 192.168.1.100/24", &ip_addr_entry));
    ip_body.append(&inline_row("默认网关", "如 192.168.1.1", &ip_gw_entry));
    ip_body.append(&inline_row("DNS 服务器", "多个用空格分隔，如 223.5.5.5 119.29.29.29", &ip_dns_entry));
    let ip_btn_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    ip_btn_row.set_halign(gtk::Align::End);
    let ip_dhcp_btn = gtk::Button::with_label("恢复自动 DHCP");
    ip_dhcp_btn.add_css_class("w11-btn-std");
    let ip_save_btn = gtk::Button::with_label("保存并应用");
    ip_save_btn.add_css_class("w11-btn-accent");
    ip_btn_row.append(&ip_dhcp_btn);
    ip_btn_row.append(&ip_save_btn);
    let ip_btn_wrap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    ip_btn_wrap.add_css_class("settings-exp-row");
    ip_btn_wrap.set_halign(gtk::Align::End);
    ip_btn_wrap.append(&ip_btn_row);
    ip_body.append(&ip_btn_wrap);
    {
        let weak = Rc::downgrade(&ctx);
        ip_dhcp_btn.connect_clicked(move |_| {
            let Some(ctx) = weak.upgrade() else { return };
            let Some(conn) = ctx.active_conn_name.borrow().clone() else {
                ctx.show_applied("无活动连接");
                return;
            };
            let w = Rc::downgrade(&ctx);
            run_bg_action(
                move || {
                    let _ = Command::new("nmcli")
                        .args([
                            "connection", "modify", &conn,
                            "ipv4.method", "auto",
                            "ipv4.addresses", "",
                            "ipv4.gateway", "",
                            "ipv4.dns", "",
                        ])
                        .status();
                    let _ = Command::new("nmcli")
                        .args(["connection", "up", &conn])
                        .status();
                },
                move || {
                    if let Some(c) = w.upgrade() {
                        c.show_applied("已恢复 DHCP");
                        c.refresh_network_info();
                    }
                },
            );
        });
    }
    {
        let weak = Rc::downgrade(&ctx);
        ip_save_btn.connect_clicked(move |_| {
            let Some(ctx) = weak.upgrade() else { return };
            let Some(conn) = ctx.active_conn_name.borrow().clone() else {
                ctx.show_applied("无活动连接");
                return;
            };
            let is_manual = ctx.ip_method_dd.selected() == 1;
            let addr = ctx.ip_addr_entry.text().trim().to_string();
            let gw = ctx.ip_gw_entry.text().trim().to_string();
            let dns = ctx.ip_dns_entry.text().trim().to_string();
            if is_manual && addr.is_empty() {
                ctx.show_applied("请填写 IP 地址/前缀");
                return;
            }
            let w = Rc::downgrade(&ctx);
            run_bg_action(
                move || {
                    if is_manual {
                        let mut args = vec![
                            "connection".to_string(), "modify".into(), conn.clone(),
                            "ipv4.method".into(), "manual".into(),
                            "ipv4.addresses".into(), addr,
                            "ipv4.gateway".into(), gw,
                            "ipv4.dns".into(), dns,
                        ];
                        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                        let _ = Command::new("nmcli").args(&arg_refs).status();
                        args.clear();
                    } else {
                        let _ = Command::new("nmcli")
                            .args([
                                "connection", "modify", &conn,
                                "ipv4.method", "auto",
                                "ipv4.dns", &dns,
                                "ipv4.ignore-auto-dns", if dns.is_empty() { "no" } else { "yes" },
                            ])
                            .status();
                    }
                    let _ = Command::new("nmcli")
                        .args(["connection", "up", &conn])
                        .status();
                },
                move || {
                    if let Some(c) = w.upgrade() {
                        c.show_applied("IP/DNS 已应用");
                        c.refresh_network_info();
                    }
                },
            );
        });
    }
    network.append(&ip_exp);

    let wifi_list_card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    wifi_list_card.add_css_class("settings-card");
    wifi_list_card.add_css_class("settings-card-pad");
    let wifi_list_head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let wifi_list_title = gtk::Label::new(Some("附近 Wi‑Fi 网络"));
    wifi_list_title.add_css_class("settings-row-title");
    wifi_list_title.set_xalign(0.0);
    wifi_list_title.set_hexpand(true);
    {
        let weak = Rc::downgrade(&ctx);
        wifi_scan_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            btn.set_label("扫描中…");
            let w = weak.clone();
            run_bg_action(
                move || {
                    let _ = Command::new("nmcli")
                        .args(["device", "wifi", "rescan"])
                        .status();
                },
                move || {
                    if let Some(c) = w.upgrade() {
                        c.wifi_scan_btn.set_sensitive(true);
                        c.wifi_scan_btn.set_label("扫描 Wi‑Fi");
                        c.refresh_network_info();
                    }
                },
            );
        });
    }
    wifi_list_head.append(&wifi_list_title);
    wifi_list_head.append(&wifi_scan_btn);
    wifi_list_card.append(&wifi_list_head);
    wifi_list_card.append(&wifi_list);
    network.append(&wifi_list_card);

    let (saved_exp, saved_body, _) = settings_expander("已保存的网络连接", "管理并忘记历史连接配置");
    let saved_pad = gtk::Box::new(gtk::Orientation::Vertical, 6);
    saved_pad.add_css_class("settings-card-pad");
    saved_pad.append(&saved_conns_list);
    saved_body.append(&saved_pad);
    network.append(&saved_exp);
    stack.add_named(&network, Some("network"));

    // ── 页面 5：蓝牙和设备 ─────────────────────────────────────────────
    let devices = page_box();
    let bt_sw = gtk::Switch::new();
    let bt_on = run_cmd("bluetoothctl", &["show"])
        .map(|s| s.contains("Powered: yes"))
        .unwrap_or(false);
    bt_sw.set_active(bt_on);
    {
        let weak = Rc::downgrade(&ctx);
        bt_sw.connect_state_set(move |_, active| {
            let _ = Command::new("bluetoothctl")
                .args(["power", if active { "on" } else { "off" }])
                .status();
            if let Some(ctx) = weak.upgrade() {
                ctx.show_applied(if active { "蓝牙已开启" } else { "蓝牙已关闭" });
                ctx.refresh_devices_info();
            }
            gtk::glib::Propagation::Proceed
        });
    }
    devices.append(&settings_card("蓝牙", "管理蓝牙适配器开关与已配对设备", &bt_sw));

    let bt_card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    bt_card.add_css_class("settings-card");
    bt_card.add_css_class("settings-card-pad");
    let bt_head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let bt_title = gtk::Label::new(Some("已配对蓝牙设备"));
    bt_title.add_css_class("settings-row-title");
    bt_title.set_xalign(0.0);
    bt_title.set_hexpand(true);
    let bt_refresh = gtk::Button::with_label("刷新");
    bt_refresh.add_css_class("w11-btn-std");
    {
        let weak = Rc::downgrade(&ctx);
        bt_refresh.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.refresh_devices_info();
            }
        });
    }
    bt_head.append(&bt_title);
    bt_head.append(&bt_refresh);
    bt_card.append(&bt_head);
    bt_card.append(&bt_list);
    devices.append(&bt_card);

    let bt_disc_card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    bt_disc_card.add_css_class("settings-card");
    bt_disc_card.add_css_class("settings-card-pad");
    let bt_disc_head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let bt_disc_title = gtk::Label::new(Some("发现附近的蓝牙设备"));
    bt_disc_title.add_css_class("settings-row-title");
    bt_disc_title.set_xalign(0.0);
    bt_disc_title.set_hexpand(true);
    {
        let weak = Rc::downgrade(&ctx);
        bt_scan_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            btn.set_label("扫描中…");
            let w = weak.clone();
            run_bg_action(
                move || {
                    let _ = Command::new("bluetoothctl")
                        .args(["--timeout", "6", "scan", "on"])
                        .status();
                },
                move || {
                    if let Some(c) = w.upgrade() {
                        c.bt_scan_btn.set_sensitive(true);
                        c.bt_scan_btn.set_label("扫描设备 (6秒)");
                        c.refresh_devices_info();
                    }
                },
            );
        });
    }
    bt_disc_head.append(&bt_disc_title);
    bt_disc_head.append(&bt_scan_btn);
    bt_disc_card.append(&bt_disc_head);
    bt_disc_card.append(&bt_discovered_list);
    devices.append(&bt_disc_card);

    let tc_card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    tc_card.add_css_class("settings-card");
    tc_card.add_css_class("settings-card-pad");
    let tc_title = gtk::Label::new(Some("鼠标、触控板与 Type Cover"));
    tc_title.add_css_class("settings-row-title");
    tc_title.set_xalign(0.0);
    tc_card.append(&tc_title);
    tc_card.append(&devices_typecover_sub);
    devices.append(&tc_card);

    let pen_card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    pen_card.add_css_class("settings-card");
    pen_card.add_css_class("settings-card-pad");
    let pen_title = gtk::Label::new(Some("Surface 触摸笔与触屏"));
    pen_title.add_css_class("settings-row-title");
    pen_title.set_xalign(0.0);
    pen_card.append(&pen_title);
    pen_card.append(&devices_pen_sub);
    devices.append(&pen_card);

    let printer_card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    printer_card.add_css_class("settings-card");
    printer_card.add_css_class("settings-card-pad");
    let printer_title = gtk::Label::new(Some("打印机"));
    printer_title.add_css_class("settings-row-title");
    printer_title.set_xalign(0.0);
    printer_card.append(&printer_title);
    printer_card.append(&printers_box);
    devices.append(&printer_card);
    stack.add_named(&devices, Some("devices"));

    // ── 页面 6：个性化（桌面背景图片 + 主题 + 材质 + 强调色） ─────────
    let personalize = page_box();

    let scheme_dd = gtk::DropDown::from_strings(&["跟随系统", "亮色", "暗色"]);
    scheme_dd.set_selected(match config.theme.scheme {
        ThemeScheme::Auto => 0,
        ThemeScheme::Light => 1,
        ThemeScheme::Dark => 2,
    });
    {
        let weak = Rc::downgrade(&ctx);
        scheme_dd.connect_selected_notify(move |dd| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().theme.scheme = match dd.selected() {
                    1 => ThemeScheme::Light,
                    2 => ThemeScheme::Dark,
                    _ => ThemeScheme::Auto,
                };
                ctx.mark_dirty();
            }
        });
    }
    personalize.append(&settings_card("主题模式", "切换亮色、暗色或跟随系统", &scheme_dd));

    let mat_dd = gtk::DropDown::from_strings(&["Acrylic（亚克力）", "Mica（云母）"]);
    mat_dd.set_selected(match config.theme.material {
        SurfaceMaterial::LiquidGlass => 0,
        SurfaceMaterial::Mica => 1,
    });
    {
        let weak = Rc::downgrade(&ctx);
        mat_dd.connect_selected_notify(move |dd| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().theme.material = match dd.selected() {
                    1 => SurfaceMaterial::Mica,
                    _ => SurfaceMaterial::LiquidGlass,
                };
                ctx.mark_dirty();
            }
        });
    }
    personalize.append(&settings_card("表面材质", "瞬态浮层 Acrylic / 应用底层 Mica", &mat_dd));

    let accent_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let accent_entry = gtk::Entry::new();
    accent_entry.set_width_chars(9);
    accent_entry.set_text(&config.theme.accent);
    for (name, swatch_class, hex) in ACCENT_PRESETS {
        let btn = gtk::Button::new();
        btn.add_css_class("settings-accent-swatch");
        btn.add_css_class(swatch_class);
        btn.set_valign(gtk::Align::Center);
        btn.set_tooltip_text(Some(&format!("{name} {hex}")));
        let entry_ref = accent_entry.clone();
        btn.connect_clicked(move |_| {
            entry_ref.set_text(hex);
        });
        accent_row.append(&btn);
    }
    accent_row.append(&accent_entry);
    {
        let weak = Rc::downgrade(&ctx);
        accent_entry.connect_changed(move |entry| {
            let txt = entry.text().trim().to_string();
            if txt.len() == 7 && txt.starts_with('#') {
                if let Some(ctx) = weak.upgrade() {
                    ctx.config.borrow_mut().theme.accent = txt;
                    ctx.mark_dirty();
                }
            }
        });
    }
    personalize.append(&settings_card("主题强调色", "点击色块或输入 #RRGGBB 实时热更新", &accent_row));

    let wp_sw = gtk::Switch::new();
    wp_sw.set_active(config.wallpaper.enabled);
    {
        let weak = Rc::downgrade(&ctx);
        wp_sw.connect_state_set(move |_, active| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().wallpaper.enabled = active;
                ctx.mark_dirty();
            }
            gtk::glib::Propagation::Proceed
        });
    }
    personalize.append(&settings_card(
        "桌面背景图片联动",
        "由 PaPaPad 内置壁纸引擎实时渲染（支持填充/拉伸/平铺与淡入切换）",
        &wp_sw,
    ));

    personalize.append(&wallpaper_picker_card(
        "亮色主题背景图片",
        &config.wallpaper.light,
        false,
        &window,
        &ctx,
    ));
    personalize.append(&wallpaper_picker_card(
        "暗色主题背景图片",
        &config.wallpaper.dark,
        true,
        &window,
        &ctx,
    ));

    let resize_dd = gtk::DropDown::from_strings(&[
        "填充裁剪（默认）",
        "适应居中",
        "拉伸铺满",
        "居中原尺寸",
        "平铺",
    ]);
    resize_dd.set_selected(match config.wallpaper.resize.trim() {
        "fit" => 1,
        "stretch" => 2,
        "no" => 3,
        "tile" => 4,
        _ => 0,
    });
    {
        let weak = Rc::downgrade(&ctx);
        resize_dd.connect_selected_notify(move |dd| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().wallpaper.resize = match dd.selected() {
                    1 => "fit",
                    2 => "stretch",
                    3 => "no",
                    4 => "tile",
                    _ => "crop",
                }
                .to_string();
                ctx.mark_dirty();
            }
        });
    }
    personalize.append(&settings_card(
        "壁纸填充方式",
        "控制桌面壁纸缩放与铺满方式（点击右上角「应用」后立即生效）",
        &resize_dd,
    ));
    stack.add_named(&personalize, Some("personalize"));

    // ── 页面 7：任务栏与顶栏（方案 C Dock 四边可视化；不含固定应用与边缘阈值） ──
    let taskbar = page_box();

    let dock_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    dock_card.add_css_class("settings-card");
    dock_card.add_css_class("settings-card-pad");
    let dock_card_title = gtk::Label::new(Some("Dock 停靠位置（点击即刻切换）"));
    dock_card_title.add_css_class("settings-row-title");
    dock_card_title.set_xalign(0.0);
    dock_card.append(&dock_card_title);

    let dock_grid = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    dock_grid.set_homogeneous(true);
    for (pos, label, css_pos) in [
        (DockPosition::Top, "顶部", "dock-prev-top"),
        (DockPosition::Bottom, "底部", "dock-prev-bottom"),
        (DockPosition::Left, "左侧", "dock-prev-left"),
        (DockPosition::Right, "右侧", "dock-prev-right"),
    ] {
        let btn = gtk::Button::new();
        btn.add_css_class("settings-dock-pick");
        btn.set_valign(gtk::Align::Center);
        if config.dock.position == pos {
            btn.add_css_class("is-active");
        }
        let inner = gtk::Box::new(gtk::Orientation::Vertical, 6);
        inner.set_halign(gtk::Align::Center);
        inner.set_valign(gtk::Align::Center);
        inner.set_vexpand(false);
        let screen = gtk::Box::new(gtk::Orientation::Vertical, 0);
        screen.add_css_class("settings-dock-screen");
        screen.set_size_request(76, 48);
        screen.set_vexpand(false);
        screen.set_valign(gtk::Align::Center);
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        bar.add_css_class("settings-dock-bar");
        bar.add_css_class(css_pos);
        match pos {
            DockPosition::Top => {
                bar.set_halign(gtk::Align::Fill);
                bar.set_valign(gtk::Align::Start);
            }
            DockPosition::Bottom => {
                bar.set_halign(gtk::Align::Fill);
                bar.set_valign(gtk::Align::End);
                bar.set_vexpand(true);
            }
            DockPosition::Left => {
                bar.set_halign(gtk::Align::Start);
                bar.set_valign(gtk::Align::Fill);
                bar.set_vexpand(true);
            }
            DockPosition::Right => {
                bar.set_halign(gtk::Align::End);
                bar.set_valign(gtk::Align::Fill);
                bar.set_vexpand(true);
            }
        }
        screen.append(&bar);
        let lbl = gtk::Label::new(Some(label));
        lbl.add_css_class("settings-row-desc");
        inner.append(&screen);
        inner.append(&lbl);
        btn.set_child(Some(&inner));

        let weak = Rc::downgrade(&ctx);
        btn.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().dock.position = pos;
                for (p, b) in ctx.dock_buttons.borrow().iter() {
                    if *p == pos {
                        b.add_css_class("is-active");
                    } else {
                        b.remove_css_class("is-active");
                    }
                }
                ctx.mark_dirty();
            }
        });
        dock_grid.append(&btn);
        ctx.dock_buttons.borrow_mut().push((pos, btn));
    }
    dock_card.append(&dock_grid);
    taskbar.append(&dock_card);

    let scope_dd = gtk::DropDown::from_strings(&["当前工作区", "全部工作区"]);
    scope_dd.set_selected(match config.dock.window_scope {
        WindowScope::CurrentWorkspace => 0,
        WindowScope::AllWorkspaces => 1,
    });
    {
        let weak = Rc::downgrade(&ctx);
        scope_dd.connect_selected_notify(move |dd| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().dock.window_scope = match dd.selected() {
                    1 => WindowScope::AllWorkspaces,
                    _ => WindowScope::CurrentWorkspace,
                };
                ctx.mark_dirty();
            }
        });
    }
    taskbar.append(&settings_card(
        "窗口显示范围",
        "固定应用请直接在开始菜单或 Dock 图标右键编辑",
        &scope_dd,
    ));

    let sm_dd = gtk::DropDown::from_strings(&["无框居中单列 (A–Z)", "全屏铺满 (A–Z)"]);
    sm_dd.set_selected(match config.dock.start_menu_layout {
        StartMenuLayout::Column => 0,
        StartMenuLayout::Fullscreen => 1,
    });
    {
        let weak = Rc::downgrade(&ctx);
        sm_dd.connect_selected_notify(move |dd| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().dock.start_menu_layout = match dd.selected() {
                    1 => StartMenuLayout::Fullscreen,
                    _ => StartMenuLayout::Column,
                };
                ctx.mark_dirty();
            }
        });
    }
    taskbar.append(&settings_card("开始菜单布局", "点击开始图标时使用的菜单形态", &sm_dd));

    let bat_pct_sw = gtk::Switch::new();
    bat_pct_sw.set_active(config.topbar.show_battery_percentage);
    {
        let weak = Rc::downgrade(&ctx);
        bat_pct_sw.connect_state_set(move |_, active| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().topbar.show_battery_percentage = active;
                ctx.mark_dirty();
            }
            gtk::glib::Propagation::Proceed
        });
    }
    taskbar.append(&settings_card("电量图标内显示数字", "在电池图标内部绘制当前百分比", &bat_pct_sw));

    let tb_heights = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let tb_desktop = spin(20.0, 80.0, f64::from(config.topbar.desktop_height));
    let tb_tablet = spin(20.0, 80.0, f64::from(config.topbar.tablet_height));
    tb_heights.append(&gtk::Label::new(Some("桌面")));
    tb_heights.append(&tb_desktop);
    tb_heights.append(&gtk::Label::new(Some("平板")));
    tb_heights.append(&tb_tablet);
    {
        let weak = Rc::downgrade(&ctx);
        tb_desktop.connect_value_changed(move |s| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().topbar.desktop_height = s.value().round() as u32;
                ctx.mark_dirty();
            }
        });
        let weak = Rc::downgrade(&ctx);
        tb_tablet.connect_value_changed(move |s| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().topbar.tablet_height = s.value().round() as u32;
                ctx.mark_dirty();
            }
        });
    }
    taskbar.append(&settings_card("顶栏高度（px）", "实时更新顶栏尺寸与安全区", &tb_heights));

    let cur_fmt = if config.topbar.clock_format.trim().is_empty() {
        DEFAULT_CLOCK_FORMAT
    } else {
        config.topbar.clock_format.trim()
    };
    let (clock_exp, clock_body, clock_sub) =
        settings_expander("时间格式", &format!("预览：{}", format_clock(cur_fmt, &chrono::Local::now())));
    let mut preset_labels: Vec<&str> = CLOCK_FORMAT_PRESETS.iter().map(|(l, _)| *l).collect();
    preset_labels.push("自定义");
    let clock_preset = gtk::DropDown::from_strings(&preset_labels);
    clock_preset.set_selected(
        CLOCK_FORMAT_PRESETS
            .iter()
            .position(|(_, p)| *p == cur_fmt)
            .unwrap_or(CLOCK_FORMAT_PRESETS.len()) as u32,
    );
    let clock_entry = gtk::Entry::new();
    clock_entry.set_text(cur_fmt);
    clock_entry.set_width_chars(22);
    clock_body.append(&inline_row("预设格式", "选择常用时间样式", &clock_preset));
    clock_body.append(&inline_row(
        "自定义模板",
        "占位符：yyyy/MM/dd EEE HH:mm:ss a",
        &clock_entry,
    ));
    {
        let syncing = Rc::new(Cell::new(false));
        let entry_c = clock_entry.clone();
        let sub_c = clock_sub.clone();
        let sync_p = Rc::clone(&syncing);
        let weak = Rc::downgrade(&ctx);
        clock_preset.connect_selected_notify(move |dd| {
            if sync_p.get() {
                return;
            }
            if let Some((_, pat)) = CLOCK_FORMAT_PRESETS.get(dd.selected() as usize) {
                sync_p.set(true);
                entry_c.set_text(pat);
                sub_c.set_text(&format!("预览：{}", format_clock(pat, &chrono::Local::now())));
                sync_p.set(false);
                if let Some(ctx) = weak.upgrade() {
                    ctx.config.borrow_mut().topbar.clock_format = (*pat).to_string();
                    ctx.mark_dirty();
                }
            }
        });
        let dd_c = clock_preset.clone();
        let sub_c = clock_sub.clone();
        let sync_e = Rc::clone(&syncing);
        let weak = Rc::downgrade(&ctx);
        clock_entry.connect_changed(move |entry| {
            if sync_e.get() {
                return;
            }
            let text = entry.text().trim().to_string();
            let eff = if text.is_empty() {
                DEFAULT_CLOCK_FORMAT
            } else {
                text.as_str()
            };
            sub_c.set_text(&format!("预览：{}", format_clock(eff, &chrono::Local::now())));
            let matched = CLOCK_FORMAT_PRESETS
                .iter()
                .position(|(_, p)| *p == eff)
                .unwrap_or(CLOCK_FORMAT_PRESETS.len()) as u32;
            sync_e.set(true);
            dd_c.set_selected(matched);
            sync_e.set(false);
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().topbar.clock_format = eff.to_string();
                ctx.mark_dirty();
            }
        });
    }
    taskbar.append(&clock_exp);
    stack.add_named(&taskbar, Some("taskbar"));

    // ── 页面 8：输入与手势（含平板边缘呼出阈值） ──────────────────────
    let input = page_box();
    let vkbd_sw = gtk::Switch::new();
    vkbd_sw.set_active(config.vkbd.auto_popup_in_tablet);
    {
        let weak = Rc::downgrade(&ctx);
        vkbd_sw.connect_state_set(move |_, active| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().vkbd.auto_popup_in_tablet = active;
                ctx.mark_dirty();
            }
            gtk::glib::Propagation::Proceed
        });
    }
    input.append(&settings_card(
        "平板自动弹出虚拟键盘",
        "输入框获焦自动弹出 wvkbd-mobintl（桌面模式不自动弹出）",
        &vkbd_sw,
    ));

    let vkbd_heights = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let vkbd_l = spin(120.0, 700.0, f64::from(config.vkbd.landscape_height));
    let vkbd_p = spin(120.0, 700.0, f64::from(config.vkbd.portrait_height));
    vkbd_heights.append(&gtk::Label::new(Some("横屏")));
    vkbd_heights.append(&vkbd_l);
    vkbd_heights.append(&gtk::Label::new(Some("竖屏")));
    vkbd_heights.append(&vkbd_p);
    {
        let weak = Rc::downgrade(&ctx);
        vkbd_l.connect_value_changed(move |s| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().vkbd.landscape_height = s.value().round() as u32;
                ctx.mark_dirty();
            }
        });
        let weak = Rc::downgrade(&ctx);
        vkbd_p.connect_value_changed(move |s| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().vkbd.portrait_height = s.value().round() as u32;
                ctx.mark_dirty();
            }
        });
    }
    input.append(&settings_card("虚拟键盘高度（px）", "修改后自动重启预热生效", &vkbd_heights));

    let edge_spin = spin(4.0, 120.0, f64::from(config.dock.tablet_edge_threshold_px));
    {
        let weak = Rc::downgrade(&ctx);
        edge_spin.connect_value_changed(move |s| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().dock.tablet_edge_threshold_px = s.value().round() as u32;
                ctx.mark_dirty();
            }
        });
    }
    input.append(&settings_card(
        "平板边缘呼出阈值（px）",
        "从 Dock 停靠边向内滑动触发唤出的热区厚度",
        &edge_spin,
    ));

    let pinch_sw = gtk::Switch::new();
    pinch_sw.set_active(config.gestures.enable_five_finger_overview);
    {
        let weak = Rc::downgrade(&ctx);
        pinch_sw.connect_state_set(move |_, active| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().gestures.enable_five_finger_overview = active;
                ctx.mark_dirty();
            }
            gtk::glib::Propagation::Proceed
        });
    }
    input.append(&settings_card("五指捏合多任务总览", "触摸屏五指向内捏合触发 Overview", &pinch_sw));

    let edge_sw = gtk::Switch::new();
    edge_sw.set_active(config.gestures.enable_edge_swipe_dock);
    {
        let weak = Rc::downgrade(&ctx);
        edge_sw.connect_state_set(move |_, active| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().gestures.enable_edge_swipe_dock = active;
                ctx.mark_dirty();
            }
            gtk::glib::Propagation::Proceed
        });
    }
    input.append(&settings_card("边缘向内滑出 Dock", "平板模式下从停靠边向内滑动呼出 Dock", &edge_sw));

    let bottom_swipe_sw = gtk::Switch::new();
    bottom_swipe_sw.set_active(config.gestures.enable_bottom_edge_window_swipe);
    {
        let weak = Rc::downgrade(&ctx);
        bottom_swipe_sw.connect_state_set(move |_, active| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config
                    .borrow_mut()
                    .gestures
                    .enable_bottom_edge_window_swipe = active;
                ctx.mark_dirty();
            }
            gtk::glib::Propagation::Proceed
        });
    }
    input.append(&settings_card(
        "底边横滑切换窗口",
        "平板模式下单指在屏幕底边左右滑动切换窗口",
        &bottom_swipe_sw,
    ));

    let natural_dir_sw = gtk::Switch::new();
    natural_dir_sw.set_active(config.gestures.natural_direction);
    {
        let weak = Rc::downgrade(&ctx);
        natural_dir_sw.connect_state_set(move |_, active| {
            if let Some(ctx) = weak.upgrade() {
                ctx.config.borrow_mut().gestures.natural_direction = active;
                ctx.mark_dirty();
            }
            gtk::glib::Propagation::Proceed
        });
    }
    input.append(&settings_card(
        "自然滑动方向",
        "跟随手指内容方向（左滑切右侧窗口、右滑切左侧窗口）",
        &natural_dir_sw,
    ));
    stack.add_named(&input, Some("input"));

    // ── 页面 9：密码与密钥（gnome-keyring · 方案 A 可展开卡片） ────────
    let toast_weak = Rc::downgrade(&ctx);
    let keyring_page = crate::ui::keyring_page::KeyringPageUi::new(
        &window,
        Rc::new(move |msg: &str| {
            if let Some(ctx) = toast_weak.upgrade() {
                ctx.show_applied(msg);
            }
        }),
    );
    stack.add_named(keyring_page.widget(), Some("keyring"));
    *ctx.keyring_page.borrow_mut() = Some(keyring_page);

    // ── 页面 9b：人脸识别（Gaze IR-only · 实时预览与录入） ─────────────
    let toast_weak_face = Rc::downgrade(&ctx);
    let face_page = crate::ui::face_page::FacePageUi::new(
        &window,
        Rc::new(move |msg: &str| {
            if let Some(ctx) = toast_weak_face.upgrade() {
                ctx.show_applied(msg);
            }
        }),
    );
    stack.add_named(face_page.widget(), Some("face"));
    *ctx.face_page.borrow_mut() = Some(face_page);

    // ── 页面 10：关于 ─────────────────────────────────────────────────
    let about = page_box();
    let ver_lbl = gtk::Label::new(Some(env!("CARGO_PKG_VERSION")));
    ver_lbl.add_css_class("settings-row-desc");
    about.append(&settings_card("PaPaPad 桌面外壳", "Rust + gtk4-rs + gtk4-layer-shell + niri", &ver_lbl));
    let dev_lbl = gtk::Label::new(Some("2736 × 1824 (3:2)"));
    dev_lbl.add_css_class("settings-row-desc");
    about.append(&settings_card("设备型号", "Microsoft Surface Pro 7+ · Arch Linux", &dev_lbl));
    let cfg_lbl = gtk::Label::new(Some("已启用实时热重载"));
    cfg_lbl.add_css_class("settings-row-desc");
    about.append(&settings_card("配置文件", "~/.config/papapad/config.toml", &cfg_lbl));
    stack.add_named(&about, Some("about"));

    // ── 搜索结果页 ────────────────────────────────────────────────────
    let search_page = page_box();
    search_page.append(&search_count);
    search_page.append(&search_list);
    stack.add_named(&search_page, Some("search"));

    let start_page = initial_page
        .as_deref()
        .filter(|id| NAV_ITEMS.iter().any(|(known, _, _)| known == id))
        .unwrap_or("home");
    ctx.switch_page(start_page);
    // 持有 SettingsCtx 强引用直到窗口销毁，避免所有 Weak 回调失效。
    let ctx_close = Rc::downgrade(&ctx);
    window.connect_close_request(move |_| {
        if let Some(ctx) = ctx_close.upgrade() {
            if let Some(fp) = ctx.face_page.borrow().as_ref() {
                fp.stop_active_session();
            }
        }
        gtk::glib::Propagation::Proceed
    });
    let ctx_holder = RefCell::new(Some(Rc::clone(&ctx)));
    window.connect_destroy(move |_| {
        ctx_holder.borrow_mut().take();
    });
    window.present();
}

fn wallpaper_picker_card(
    title: &str,
    initial_path: &str,
    is_dark: bool,
    window: &gtk::ApplicationWindow,
    ctx: &Rc<SettingsCtx>,
) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    card.add_css_class("settings-card");
    card.add_css_class("settings-card-pad");

    let head = gtk::Label::new(Some(title));
    head.add_css_class("settings-row-title");
    head.set_xalign(0.0);
    card.append(&head);

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let preview = gtk::Picture::new();
    preview.add_css_class("settings-wp-preview");
    preview.set_content_fit(gtk::ContentFit::Cover);
    preview.set_size_request(112, 68);
    if !initial_path.trim().is_empty() && PathBuf::from(initial_path.trim()).is_file() {
        preview.set_filename(Some(initial_path.trim()));
    }

    let right = gtk::Box::new(gtk::Orientation::Vertical, 8);
    right.set_hexpand(true);
    let entry = gtk::Entry::new();
    entry.set_text(initial_path);
    entry.set_placeholder_text(Some("/home/tomdan/Pictures/wallpaper.png"));

    let browse = gtk::Button::with_label("浏览图片…");
    browse.add_css_class("w11-btn-std");
    browse.set_halign(gtk::Align::Start);

    right.append(&entry);
    right.append(&browse);
    row.append(&preview);
    row.append(&right);
    card.append(&row);

    {
        let weak = Rc::downgrade(ctx);
        let prev_c = preview.clone();
        entry.connect_changed(move |e| {
            let p = e.text().trim().to_string();
            if PathBuf::from(&p).is_file() {
                prev_c.set_filename(Some(&p));
            }
            if let Some(ctx) = weak.upgrade() {
                if is_dark {
                    ctx.config.borrow_mut().wallpaper.dark = p;
                } else {
                    ctx.config.borrow_mut().wallpaper.light = p;
                }
                ctx.mark_dirty();
            }
        });
    }

    {
        let win = window.clone();
        let entry_c = entry.clone();
        browse.connect_clicked(move |_| {
            let dialog = gtk::FileDialog::new();
            dialog.set_title("选择桌面背景图片");
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("图片文件"));
            filter.add_mime_type("image/png");
            filter.add_mime_type("image/jpeg");
            filter.add_mime_type("image/webp");
            let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            dialog.set_filters(Some(&filters));
            let entry_done = entry_c.clone();
            dialog.open(Some(&win), gtk::gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res {
                    if let Some(path) = file.path() {
                        entry_done.set_text(&path.to_string_lossy());
                    }
                }
            });
        });
    }

    card
}

fn page_box() -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
    b.add_css_class("settings-page");
    b
}

fn settings_card(title: &str, desc: &str, control: &impl IsA<gtk::Widget>) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    card.add_css_class("settings-card");
    card.add_css_class("settings-card-pad");
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
    texts.set_hexpand(true);
    let t = gtk::Label::new(Some(title));
    t.add_css_class("settings-row-title");
    t.set_xalign(0.0);
    texts.append(&t);
    if !desc.is_empty() {
        let d = gtk::Label::new(Some(desc));
        d.add_css_class("settings-row-desc");
        d.set_xalign(0.0);
        d.set_wrap(true);
        texts.append(&d);
    }
    control.set_valign(gtk::Align::Center);
    card.append(&texts);
    card.append(control);
    card
}

fn inline_row(title: &str, desc: &str, control: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("settings-exp-row");
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 1);
    texts.set_hexpand(true);
    let t = gtk::Label::new(Some(title));
    t.add_css_class("settings-row-title");
    t.set_xalign(0.0);
    texts.append(&t);
    if !desc.is_empty() {
        let d = gtk::Label::new(Some(desc));
        d.add_css_class("settings-row-desc");
        d.set_xalign(0.0);
        texts.append(&d);
    }
    control.set_valign(gtk::Align::Center);
    row.append(&texts);
    row.append(control);
    row
}

fn settings_expander(title: &str, subtitle: &str) -> (gtk::Box, gtk::Box, gtk::Label) {
    let wrap = gtk::Box::new(gtk::Orientation::Vertical, 0);
    wrap.add_css_class("settings-card");
    wrap.set_overflow(gtk::Overflow::Hidden);

    let head = gtk::Button::new();
    head.add_css_class("settings-expander-head");
    let head_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
    texts.set_hexpand(true);
    let t = gtk::Label::new(Some(title));
    t.add_css_class("settings-row-title");
    t.set_xalign(0.0);
    let sub = gtk::Label::new(Some(subtitle));
    sub.add_css_class("settings-row-desc");
    sub.set_xalign(0.0);
    texts.append(&t);
    texts.append(&sub);
    let arrow = gtk::Image::from_icon_name("pan-down-symbolic");
    arrow.set_pixel_size(14);
    head_row.append(&texts);
    head_row.append(&arrow);
    head.set_child(Some(&head_row));

    let revealer = gtk::Revealer::new();
    revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
    revealer.set_transition_duration(150);
    revealer.set_reveal_child(true);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("settings-expander-body");
    revealer.set_child(Some(&body));

    {
        let rev = revealer.clone();
        head.connect_clicked(move |_| {
            rev.set_reveal_child(!rev.reveals_child());
        });
    }

    wrap.append(&head);
    wrap.append(&revealer);
    (wrap, body, sub)
}

fn spin(min: f64, max: f64, val: f64) -> gtk::SpinButton {
    let s = gtk::SpinButton::with_range(min, max, 1.0);
    s.set_numeric(true);
    s.set_width_chars(6);
    s.set_value(val);
    s
}

fn idle_profile_summary(profile: &IdleProfile) -> String {
    let off_text = |secs: u64| {
        if secs == 0 {
            "关闭".to_string()
        } else {
            format!("{secs}s")
        }
    };
    format!(
        "锁屏 {}s · 息屏 {}s · 睡眠 {} · 休眠 {}",
        profile.lock_after_secs,
        profile.display_off_after_secs,
        off_text(profile.sleep_after_secs),
        off_text(profile.hibernate_after_secs)
    )
}

/// 构建一套空闲超时展开器：`battery == false` 对应 [idle.ac]，`true` 对应 [idle.battery]。
fn build_idle_profile_expander(ctx: &Rc<SettingsCtx>, battery: bool) -> gtk::Box {
    let (title, profile) = {
        let cfg = ctx.config.borrow();
        if battery {
            ("不通电（电池）时", cfg.idle.battery.clone())
        } else {
            ("通电时", cfg.idle.ac.clone())
        }
    };
    let lock_s = spin(10.0, 3600.0, profile.lock_after_secs as f64);
    let off_s = spin(10.0, 7200.0, profile.display_off_after_secs as f64);
    let sleep_s = spin(0.0, 86400.0, profile.sleep_after_secs as f64);
    let hib_s = spin(0.0, 86400.0, profile.hibernate_after_secs as f64);
    let (expander, body, sub_label) = settings_expander(title, &idle_profile_summary(&profile));
    body.append(&inline_row("空闲锁定（秒）", "超时启动自研锁屏", &lock_s));
    body.append(&inline_row("关闭显示器（秒）", "不早于锁定时间", &off_s));
    body.append(&inline_row(
        "睡眠 Modern Standby（秒）",
        "0 = 不自动睡眠，适合长时间运行任务",
        &sleep_s,
    ));
    body.append(&inline_row(
        "睡眠后转休眠（秒）",
        "0 = 不转休眠；仅在启用睡眠时生效",
        &hib_s,
    ));

    let bind = |sp: &gtk::SpinButton| {
        let weak = Rc::downgrade(ctx);
        let lock = lock_s.clone();
        let off = off_s.clone();
        let sleep = sleep_s.clone();
        let hib = hib_s.clone();
        let sub = sub_label.clone();
        sp.connect_value_changed(move |_| {
            let profile = IdleProfile {
                lock_after_secs: lock.value().round() as u64,
                display_off_after_secs: off.value().round() as u64,
                sleep_after_secs: sleep.value().round() as u64,
                hibernate_after_secs: hib.value().round() as u64,
            }
            .normalized();
            // 把约束修正写回控件（如息屏不得早于锁定），让界面与生效值一致。
            for (widget, value) in [
                (&lock, profile.lock_after_secs),
                (&off, profile.display_off_after_secs),
                (&sleep, profile.sleep_after_secs),
                (&hib, profile.hibernate_after_secs),
            ] {
                if widget.value().round() as u64 != value {
                    widget.set_value(value as f64);
                }
            }
            sub.set_text(&idle_profile_summary(&profile));
            if let Some(ctx) = weak.upgrade() {
                let mut cfg = ctx.config.borrow_mut();
                if battery {
                    cfg.idle.battery = profile;
                } else {
                    cfg.idle.ac = profile;
                }
                drop(cfg);
                ctx.mark_dirty();
            }
        });
    };
    bind(&lock_s);
    bind(&off_s);
    bind(&sleep_s);
    bind(&hib_s);
    expander
}

fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn run_bg_action<F, D>(work: F, on_done: D)
where
    F: FnOnce() + Send + 'static,
    D: FnOnce() + 'static,
{
    let (tx, rx) = async_channel::bounded::<()>(1);
    std::thread::spawn(move || {
        work();
        let _ = tx.send_blocking(());
    });
    glib::spawn_future_local(async move {
        let _ = rx.recv().await;
        on_done();
    });
}

fn run_cmd(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        None
    }
}

fn probe_ambient_light_status() -> String {
    let Some(out) = run_cmd(
        "busctl",
        &[
            "get-property",
            "net.hadess.SensorProxy",
            "/net/hadess/SensorProxy",
            "net.hadess.SensorProxy",
            "HasAmbientLight",
            "LightLevel",
        ],
    ) else {
        return "无法连接 iio-sensor-proxy 服务".into();
    };
    let mut lines = out.lines();
    let has_line = lines.next().unwrap_or("");
    let level_line = lines.next().unwrap_or("");
    if has_line.trim() == "b true" {
        let lux_str = level_line
            .trim()
            .strip_prefix("d ")
            .and_then(|v| v.parse::<f64>().ok())
            .map(|v| format!("{v:.1} lux"))
            .unwrap_or_else(|| "未知".into());
        format!("环境光传感器已就绪 · 当前 {lux_str}")
    } else {
        "未检测到环境光传感器".into()
    }
}

fn read_battery_pct() -> Option<u8> {
    let dir = std::fs::read_dir("/sys/class/power_supply").ok()?;
    for entry in dir.flatten() {
        if entry.file_name().to_string_lossy().starts_with("BAT") {
            let text = std::fs::read_to_string(entry.path().join("capacity")).ok()?;
            return text.trim().parse().ok();
        }
    }
    None
}

fn read_battery_status() -> Option<String> {
    let dir = std::fs::read_dir("/sys/class/power_supply").ok()?;
    for entry in dir.flatten() {
        if entry.file_name().to_string_lossy().starts_with("BAT") {
            let text = std::fs::read_to_string(entry.path().join("status")).ok()?;
            return Some(text.trim().to_string());
        }
    }
    None
}

fn write_and_reload(config: &Config) -> Result<(), String> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;
    }
    let text = toml::to_string_pretty(config).map_err(|e| format!("序列化配置失败：{e}"))?;
    std::fs::write(&path, text).map_err(|e| format!("写入配置失败：{e}"))?;

    let sock = crate::backend::control::socket_path();
    if let Ok(mut stream) = UnixStream::connect(&sock) {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
        let _ = stream.write_all(b"reload-config\n");
        let _ = stream.flush();
        let mut reply = String::new();
        let _ = stream.read_to_string(&mut reply);
    }
    Ok(())
}

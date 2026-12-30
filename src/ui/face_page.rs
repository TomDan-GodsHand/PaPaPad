//! 设置 · 人脸识别页（Fluent 2 · 对接 `com.gundulabs.Gaze` 系统 D-Bus）。
//!
//! - 实时红外摄像头预览（后台 tokio 解码 JPEG，GLib 主线程只创建 `MemoryTexture`）；
//! - 引导式人脸录入、补充采样、重命名、行内二次确认删除、胁迫锁定解除；
//! - 页内「测试刷脸」验证识别速度与结果；
//! - 展示 `gazed` / `/dev/video81`、TPM 密钥环自动解锁与 PAM 接入状态并提供一键复制命令；
//! - 切换页面或关闭窗口时强制取消会话并调用 `release()`，保证红外补光灯及时熄灭。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::backend::face::{self, FaceProfile, FaceSnapshot, PreviewImage, SessionEvent, SessionHandle};

const KEYRING_CMD: &str = "gaze keyring";
const ENABLE_PAM_CMD: &str = "sudo bash /home/tomdan/PaPaPad/scripts/setup-gaze-face.sh enable-pam";

pub struct FacePageUi {
    root: gtk::Box,
    window: gtk::ApplicationWindow,
    on_toast: Rc<dyn Fn(&str)>,
    summary_title: gtk::Label,
    summary_desc: gtk::Label,
    refresh_btn: gtk::Button,
    test_btn: gtk::Button,
    enroll_btn: gtk::Button,
    duress_banner: gtk::Box,
    faces_box: gtk::Box,
    status_box: gtk::Box,
    snapshot: RefCell<Option<FaceSnapshot>>,
    loading: Cell<bool>,
    active_session: RefCell<Option<SessionHandle>>,
    active_dialog: RefCell<Option<gtk::Window>>,
}

impl FacePageUi {
    pub fn new(window: &gtk::ApplicationWindow, on_toast: Rc<dyn Fn(&str)>) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
        root.add_css_class("settings-page");

        // ── 顶部摘要与主操作卡 ──────────────────────────────────────────
        let summary_card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        summary_card.add_css_class("settings-card");
        summary_card.add_css_class("settings-card-pad");

        let summary_text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        summary_text.set_hexpand(true);
        let summary_title = gtk::Label::new(Some("人脸识别"));
        summary_title.add_css_class("settings-row-title");
        summary_title.set_xalign(0.0);
        let summary_desc = gtk::Label::new(Some("正在连接 Gaze 红外人脸服务…"));
        summary_desc.add_css_class("settings-row-desc");
        summary_desc.set_xalign(0.0);
        summary_desc.set_wrap(true);
        summary_text.append(&summary_title);
        summary_text.append(&summary_desc);

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        actions.set_valign(gtk::Align::Center);
        let refresh_btn = gtk::Button::with_label("刷新");
        refresh_btn.add_css_class("w11-btn-std");
        let test_btn = gtk::Button::with_label("测试刷脸");
        test_btn.add_css_class("w11-btn-std");
        test_btn.set_sensitive(false);
        let enroll_btn = gtk::Button::with_label("录入人脸");
        enroll_btn.add_css_class("w11-btn-accent");
        enroll_btn.set_sensitive(false);

        actions.append(&refresh_btn);
        actions.append(&test_btn);
        actions.append(&enroll_btn);
        summary_card.append(&summary_text);
        summary_card.append(&actions);
        root.append(&summary_card);

        // ── 胁迫锁定警告横幅（默认隐藏） ────────────────────────────────
        let duress_banner = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        duress_banner.add_css_class("settings-card");
        duress_banner.add_css_class("settings-card-pad");
        duress_banner.add_css_class("face-warn-card");
        duress_banner.set_visible(false);
        root.append(&duress_banner);

        // ── 已录入的人脸列表 ────────────────────────────────────────────
        let faces_hdr = gtk::Label::new(Some("已录入的人脸"));
        faces_hdr.add_css_class("settings-group-label");
        faces_hdr.set_xalign(0.0);
        root.append(&faces_hdr);

        let faces_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.append(&faces_box);

        // ── 系统集成与密钥环状态 ────────────────────────────────────────
        let status_hdr = gtk::Label::new(Some("系统集成状态"));
        status_hdr.add_css_class("settings-group-label");
        status_hdr.set_xalign(0.0);
        root.append(&status_hdr);

        let status_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.append(&status_box);

        let ui = Rc::new(Self {
            root,
            window: window.clone(),
            on_toast,
            summary_title,
            summary_desc,
            refresh_btn,
            test_btn,
            enroll_btn,
            duress_banner,
            faces_box,
            status_box,
            snapshot: RefCell::new(None),
            loading: Cell::new(false),
            active_session: RefCell::new(None),
            active_dialog: RefCell::new(None),
        });

        {
            let weak = Rc::downgrade(&ui);
            ui.refresh_btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.refresh();
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            ui.test_btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.open_verify_dialog();
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            ui.enroll_btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    let suggested = ui.next_default_face_name();
                    ui.open_enroll_dialog(suggested, false);
                }
            });
        }

        ui
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    /// 停止当前预览/录入/测试会话并关闭对话框，保证红外灯熄灭。
    pub fn stop_active_session(&self) {
        if let Some(handle) = self.active_session.borrow_mut().take() {
            handle.cancel();
        }
        if let Some(dialog) = self.active_dialog.borrow_mut().take() {
            dialog.close();
        }
    }

    pub fn refresh(self: &Rc<Self>) {
        if self.loading.get() {
            return;
        }
        self.loading.set(true);
        self.refresh_btn.set_sensitive(false);
        self.summary_desc.set_text("正在读取 Gaze 状态…");

        let weak = Rc::downgrade(self);
        face::spawn_op(face::fetch_snapshot(), move |snap| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            ui.loading.set(false);
            ui.refresh_btn.set_sensitive(true);
            *ui.snapshot.borrow_mut() = Some(snap);
            ui.render();
        });
    }

    fn next_default_face_name(&self) -> String {
        let Some(snap) = self.snapshot.borrow().clone() else {
            return "default".into();
        };
        if !snap.faces.iter().any(|f| f.name == "default") {
            return "default".into();
        }
        for i in 2..=99 {
            let candidate = format!("face-{i}");
            if !snap.faces.iter().any(|f| f.name == candidate) {
                return candidate;
            }
        }
        "face".into()
    }

    fn render(self: &Rc<Self>) {
        let Some(snap) = self.snapshot.borrow().clone() else {
            return;
        };

        // 顶部摘要与按钮可用性
        let can_enroll = snap.daemon_available && snap.camera_available;
        let can_test = can_enroll && !snap.faces.is_empty();
        self.enroll_btn.set_sensitive(can_enroll);
        self.test_btn.set_sensitive(can_test);

        if !snap.daemon_available {
            self.summary_title.set_text("人脸识别（服务未连接）");
            self.summary_desc.set_text(
                snap.daemon_error
                    .as_deref()
                    .unwrap_or("无法连接 com.gundulabs.Gaze"),
            );
        } else if !snap.camera_available {
            self.summary_title.set_text("人脸识别（摄像头不可用）");
            self.summary_desc
                .set_text("gazed 已运行，但未检测到可用的红外摄像头 /dev/video81");
        } else if snap.faces.is_empty() {
            self.summary_title.set_text("人脸识别（未录入）");
            self.summary_desc
                .set_text("纯红外摄像头就绪 · 尚未录入人脸，点击右侧「录入人脸」开始");
        } else {
            self.summary_title
                .set_text(&format!("人脸识别（已录入 {} 组）", snap.faces.len()));
            self.summary_desc
                .set_text("纯红外摄像头就绪 · 支持暗光识别与活体检测");
        }

        // 胁迫锁定横幅
        clear_box(&self.duress_banner);
        if snap.duress_locked {
            let text_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
            text_box.set_hexpand(true);
            let t = gtk::Label::new(Some("人脸识别已因胁迫保护锁定"));
            t.add_css_class("settings-row-title");
            t.set_xalign(0.0);
            let d = gtk::Label::new(Some("可通过密码登录后执行「解除锁定」，或直接点击右侧按钮授权解除。"));
            d.add_css_class("settings-row-desc");
            d.set_xalign(0.0);
            d.set_wrap(true);
            text_box.append(&t);
            text_box.append(&d);
            let clear_btn = gtk::Button::with_label("解除锁定");
            clear_btn.add_css_class("w11-btn-std");
            clear_btn.set_valign(gtk::Align::Center);
            let weak = Rc::downgrade(self);
            clear_btn.connect_clicked(move |btn| {
                btn.set_sensitive(false);
                let btn_c = btn.clone();
                let weak_c = weak.clone();
                face::spawn_op(face::clear_duress(), move |res| {
                    btn_c.set_sensitive(true);
                    let Some(ui) = weak_c.upgrade() else {
                        return;
                    };
                    match res {
                        Ok(true) => {
                            (ui.on_toast)("已解除胁迫锁定");
                            ui.refresh();
                        }
                        Ok(false) => {
                            (ui.on_toast)("当前未处于锁定状态");
                            ui.refresh();
                        }
                        Err(err) => (ui.on_toast)(&format!("解除失败：{err}")),
                    }
                });
            });
            self.duress_banner.append(&text_box);
            self.duress_banner.append(&clear_btn);
            self.duress_banner.set_visible(true);
        } else {
            self.duress_banner.set_visible(false);
        }

        // 已录入列表
        clear_box(&self.faces_box);
        if !snap.daemon_available {
            self.faces_box.append(&empty_card(
                "dialog-warning-symbolic",
                "gazed 服务未运行",
                "请先执行 sudo systemctl start gazed，或检查 /etc/gaze/config.toml 与 /run/surface_ir_bridge_dev。",
            ));
        } else if let Some(err) = snap.daemon_error.as_deref() {
            self.faces_box.append(&empty_card(
                "dialog-error-symbolic",
                "读取人脸档案失败",
                err,
            ));
        } else if snap.faces.is_empty() {
            self.faces_box.append(&empty_card(
                "avatar-default-symbolic",
                "尚未录入人脸",
                "点击右上角「录入人脸」启动红外摄像头采集。录入前会弹出系统权限确认框（请输入你的登录密码）。",
            ));
        } else {
            for profile in &snap.faces {
                self.faces_box.append(&self.build_face_row(profile, snap.camera_available));
            }
        }

        // 系统集成状态卡片
        clear_box(&self.status_box);
        self.status_box.append(&self.build_daemon_status_card(&snap));
        self.status_box.append(&self.build_keyring_status_card(&snap));
        self.status_box.append(&self.build_pam_status_card(&snap));
    }

    fn build_face_row(self: &Rc<Self>, profile: &FaceProfile, camera_ok: bool) -> gtk::Box {
        let card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        card.add_css_class("settings-card");
        card.add_css_class("settings-card-pad");

        let icon = gtk::Image::from_icon_name("avatar-default-symbolic");
        icon.set_pixel_size(24);
        icon.add_css_class("face-row-icon");
        card.append(&icon);

        let info = gtk::Box::new(gtk::Orientation::Vertical, 4);
        info.set_hexpand(true);
        let title_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let name_lbl = gtk::Label::new(Some(&profile.name));
        name_lbl.add_css_class("settings-row-title");
        name_lbl.set_xalign(0.0);
        title_row.append(&name_lbl);
        if profile.has_ir {
            title_row.append(&status_pill("IR 红外", "is-ir"));
        }
        if profile.has_rgb {
            title_row.append(&status_pill("RGB", "is-ok"));
        }
        let desc_lbl = gtk::Label::new(Some(&format!("{} 组特征样本", profile.templates)));
        desc_lbl.add_css_class("settings-row-desc");
        desc_lbl.set_xalign(0.0);
        info.append(&title_row);
        info.append(&desc_lbl);
        card.append(&info);

        // 操作按钮 + 行内二次确认删除
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        actions.set_valign(gtk::Align::Center);

        let refine_btn = gtk::Button::with_label("补充采样");
        refine_btn.add_css_class("w11-btn-std");
        refine_btn.set_sensitive(camera_ok);

        let rename_btn = gtk::Button::with_label("重命名");
        rename_btn.add_css_class("w11-btn-std");

        let del_btn = gtk::Button::with_label("删除");
        del_btn.add_css_class("w11-btn-std");
        del_btn.add_css_class("keyring-danger-btn");

        let confirm_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        confirm_box.set_visible(false);
        let confirm_del_btn = gtk::Button::with_label("确认删除");
        confirm_del_btn.add_css_class("keyring-danger-solid");
        let cancel_del_btn = gtk::Button::with_label("取消");
        cancel_del_btn.add_css_class("w11-btn-std");
        confirm_box.append(&confirm_del_btn);
        confirm_box.append(&cancel_del_btn);

        actions.append(&refine_btn);
        actions.append(&rename_btn);
        actions.append(&del_btn);
        actions.append(&confirm_box);
        card.append(&actions);

        {
            let weak = Rc::downgrade(self);
            let name = profile.name.clone();
            refine_btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.open_enroll_dialog(name.clone(), true);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            let name = profile.name.clone();
            rename_btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.open_rename_dialog(&name);
                }
            });
        }
        {
            let del_c = del_btn.clone();
            let ren_c = rename_btn.clone();
            let ref_c = refine_btn.clone();
            let box_c = confirm_box.clone();
            del_btn.connect_clicked(move |_| {
                del_c.set_visible(false);
                ren_c.set_visible(false);
                ref_c.set_visible(false);
                box_c.set_visible(true);
            });
        }
        {
            let del_c = del_btn.clone();
            let ren_c = rename_btn.clone();
            let ref_c = refine_btn.clone();
            let box_c = confirm_box.clone();
            cancel_del_btn.connect_clicked(move |_| {
                box_c.set_visible(false);
                del_c.set_visible(true);
                ren_c.set_visible(true);
                ref_c.set_visible(true);
            });
        }
        {
            let weak = Rc::downgrade(self);
            let name = profile.name.clone();
            confirm_del_btn.connect_clicked(move |btn| {
                btn.set_sensitive(false);
                let btn_done = btn.clone();
                let weak_done = weak.clone();
                let name_msg = name.clone();
                face::spawn_op(face::delete_face(name.clone()), move |res| {
                    btn_done.set_sensitive(true);
                    let Some(ui) = weak_done.upgrade() else {
                        return;
                    };
                    match res {
                        Ok(true) => {
                            (ui.on_toast)(&format!("已删除人脸档案「{name_msg}」"));
                            ui.refresh();
                        }
                        Ok(false) => {
                            (ui.on_toast)("未找到该人脸档案");
                            ui.refresh();
                        }
                        Err(err) => (ui.on_toast)(&format!("删除失败：{err}")),
                    }
                });
            });
        }

        card
    }

    fn build_daemon_status_card(&self, snap: &FaceSnapshot) -> gtk::Box {
        let card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        card.add_css_class("settings-card");
        card.add_css_class("settings-card-pad");

        let info = gtk::Box::new(gtk::Orientation::Vertical, 2);
        info.set_hexpand(true);
        let t = gtk::Label::new(Some("红外守护进程与摄像头"));
        t.add_css_class("settings-row-title");
        t.set_xalign(0.0);
        let d = gtk::Label::new(Some("Gaze (com.gundulabs.Gaze) · /dev/video81 (OV7251 红外)"));
        d.add_css_class("settings-row-desc");
        d.set_xalign(0.0);
        info.append(&t);
        info.append(&d);
        card.append(&info);

        let pills = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        pills.set_valign(gtk::Align::Center);
        pills.append(&status_pill(
            if snap.daemon_available { "gazed 运行中" } else { "gazed 未连接" },
            if snap.daemon_available { "is-ok" } else { "is-warn" },
        ));
        pills.append(&status_pill(
            if snap.camera_available { "摄像头就绪" } else { "摄像头不可用" },
            if snap.camera_available { "is-ok" } else { "is-warn" },
        ));
        card.append(&pills);
        card
    }

    fn build_keyring_status_card(&self, snap: &FaceSnapshot) -> gtk::Box {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
        card.add_css_class("settings-card");
        card.add_css_class("settings-card-pad");

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let info = gtk::Box::new(gtk::Orientation::Vertical, 2);
        info.set_hexpand(true);
        let t = gtk::Label::new(Some("开机密钥环自动解锁（TPM）"));
        t.add_css_class("settings-row-title");
        t.set_xalign(0.0);
        let desc_text = if snap.keyring_enrolled {
            "登录密码已密封在 TPM 中，开机 greetd 刷脸可同步解锁 GNOME 密钥环"
        } else if snap.keyring_feature_enabled {
            "尚未绑定密钥环密码；在终端运行一次下方命令后，开机刷脸即可自动解锁 GNOME 密钥环"
        } else {
            "尚未在 /etc/gaze/config.toml 中启用 unlock_gnome_keyring"
        };
        let d = gtk::Label::new(Some(desc_text));
        d.add_css_class("settings-row-desc");
        d.set_xalign(0.0);
        d.set_wrap(true);
        info.append(&t);
        info.append(&d);
        top.append(&info);

        top.append(&status_pill(
            if snap.keyring_enrolled { "已绑定" } else { "未绑定" },
            if snap.keyring_enrolled { "is-ok" } else { "is-warn" },
        ));
        card.append(&top);

        if !snap.keyring_enrolled {
            card.append(&self.command_copy_row(KEYRING_CMD));
        }
        card
    }

    fn build_pam_status_card(&self, snap: &FaceSnapshot) -> gtk::Box {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
        card.add_css_class("settings-card");
        card.add_css_class("settings-card-pad");

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let info = gtk::Box::new(gtk::Orientation::Vertical, 2);
        info.set_hexpand(true);
        let t = gtk::Label::new(Some("PAM 接入状态"));
        t.add_css_class("settings-row-title");
        t.set_xalign(0.0);
        let all_ready = snap.pam.greetd_enabled && snap.pam.lock_enabled;
        let d = gtk::Label::new(Some(if all_ready {
            "开机登录（greetd）与锁屏（papapad-lock）均已接入 pam_gaze.so"
        } else {
            "录入并测试人脸通过后，运行下方命令启用开机登录（greetd）与锁屏 PAM"
        }));
        d.add_css_class("settings-row-desc");
        d.set_xalign(0.0);
        d.set_wrap(true);
        info.append(&t);
        info.append(&d);
        top.append(&info);

        let pills = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        pills.set_valign(gtk::Align::Center);
        pills.append(&status_pill(
            if snap.pam.greetd_enabled { "greetd 已启用" } else { "greetd 未启用" },
            if snap.pam.greetd_enabled { "is-ok" } else { "is-warn" },
        ));
        pills.append(&status_pill(
            if snap.pam.lock_enabled { "锁屏已启用" } else { "锁屏未启用" },
            if snap.pam.lock_enabled { "is-ok" } else { "is-warn" },
        ));
        pills.append(&status_pill(
            if snap.pam.sudo_enabled { "sudo 已启用" } else { "sudo 未启用" },
            if snap.pam.sudo_enabled { "is-ok" } else { "is-warn" },
        ));
        top.append(&pills);
        card.append(&top);

        if !all_ready {
            card.append(&self.command_copy_row(ENABLE_PAM_CMD));
        }
        card
    }

    fn command_copy_row(&self, cmd: &str) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("face-cmd-box");
        let lbl = gtk::Label::new(Some(cmd));
        lbl.add_css_class("face-cmd-text");
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        lbl.set_selectable(true);
        lbl.set_ellipsize(gtk::pango::EllipsizeMode::Middle);

        let copy_btn = gtk::Button::with_label("复制命令");
        copy_btn.add_css_class("w11-btn-std");
        let cmd_owned = cmd.to_string();
        let on_toast = Rc::clone(&self.on_toast);
        copy_btn.connect_clicked(move |_| {
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(&cmd_owned);
                on_toast("已复制命令");
            }
        });
        row.append(&lbl);
        row.append(&copy_btn);
        row
    }

    fn make_modal_dialog(&self, title: &str, width: i32, height: i32) -> gtk::Window {
        self.stop_active_session();
        let dialog = gtk::Window::builder()
            .title(title)
            .transient_for(&self.window)
            .modal(true)
            .default_width(width)
            .default_height(height)
            .resizable(false)
            .build();
        dialog.add_css_class("papapad-surface");
        dialog.add_css_class("settings-window");
        for cls in [
            "theme-light",
            "theme-dark",
            "material-glass",
            "material-mica",
        ] {
            if self.window.has_css_class(cls) {
                dialog.add_css_class(cls);
            }
        }
        *self.active_dialog.borrow_mut() = Some(dialog.clone());
        dialog
    }

    fn open_rename_dialog(self: &Rc<Self>, old_name: &str) {
        let dialog = self.make_modal_dialog("重命名人脸档案", 380, 210);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
        root.add_css_class("face-dialog-box");

        let title = gtk::Label::new(Some("重命名人脸档案"));
        title.add_css_class("settings-hero-title");
        title.set_xalign(0.0);
        root.append(&title);

        let entry = gtk::Entry::new();
        entry.set_text(old_name);
        root.append(&entry);

        let err_lbl = gtk::Label::new(None);
        err_lbl.add_css_class("keyring-error-label");
        err_lbl.set_xalign(0.0);
        err_lbl.set_wrap(true);
        err_lbl.set_visible(false);
        root.append(&err_lbl);

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        footer.set_halign(gtk::Align::End);
        let cancel_btn = gtk::Button::with_label("取消");
        cancel_btn.add_css_class("w11-btn-std");
        let save_btn = gtk::Button::with_label("保存");
        save_btn.add_css_class("w11-btn-accent");
        footer.append(&cancel_btn);
        footer.append(&save_btn);
        root.append(&footer);

        dialog.set_child(Some(&root));

        {
            let d = dialog.clone();
            cancel_btn.connect_clicked(move |_| d.close());
        }
        {
            let weak = Rc::downgrade(self);
            let old = old_name.to_string();
            let d = dialog.clone();
            let err_c = err_lbl.clone();
            save_btn.connect_clicked(move |btn| {
                let new_name = match face::validate_face_name(&entry.text()) {
                    Ok(v) => v,
                    Err(msg) => {
                        err_c.set_text(&msg);
                        err_c.set_visible(true);
                        return;
                    }
                };
                if new_name == old {
                    d.close();
                    return;
                }
                err_c.set_visible(false);
                btn.set_sensitive(false);
                let btn_done = btn.clone();
                let d_done = d.clone();
                let err_done = err_c.clone();
                let weak_done = weak.clone();
                face::spawn_op(face::rename_face(old.clone(), new_name), move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(true) => {
                            d_done.close();
                            if let Some(ui) = weak_done.upgrade() {
                                (ui.on_toast)("已重命名人脸档案");
                                ui.refresh();
                            }
                        }
                        Ok(false) => {
                            err_done.set_text("重命名失败：名称可能已存在");
                            err_done.set_visible(true);
                        }
                        Err(err) => {
                            err_done.set_text(&err);
                            err_done.set_visible(true);
                        }
                    }
                });
            });
        }
        {
            let weak = Rc::downgrade(self);
            dialog.connect_close_request(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.active_dialog.borrow_mut().take();
                }
                glib::Propagation::Proceed
            });
        }
        dialog.present();
    }

    fn open_enroll_dialog(self: &Rc<Self>, initial_name: String, is_refine: bool) {
        let dialog_title = if is_refine { "补充采样" } else { "录入人脸" };
        let dialog = self.make_modal_dialog(dialog_title, 440, 560);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
        root.add_css_class("face-dialog-box");

        let title = gtk::Label::new(Some(if is_refine {
            "补充红外人脸采样"
        } else {
            "录入红外人脸"
        }));
        title.add_css_class("settings-hero-title");
        title.set_xalign(0.0);
        let sub = gtk::Label::new(Some(
            "录入前会弹出系统权限确认；开始后请按提示正视并轻微转动头部。",
        ));
        sub.add_css_class("settings-row-desc");
        sub.set_xalign(0.0);
        sub.set_wrap(true);
        let header = gtk::Box::new(gtk::Orientation::Vertical, 2);
        header.append(&title);
        header.append(&sub);
        root.append(&header);

        let name_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let name_lbl = gtk::Label::new(Some("档案名称"));
        name_lbl.add_css_class("settings-row-desc");
        let name_entry = gtk::Entry::new();
        name_entry.set_text(&initial_name);
        name_entry.set_hexpand(true);
        name_entry.set_sensitive(!is_refine);
        name_row.append(&name_lbl);
        name_row.append(&name_entry);
        root.append(&name_row);

        let (preview_frame, preview_pic, preview_placeholder) = build_preview_widget();

        let emblem = gtk::Box::new(gtk::Orientation::Vertical, 0);
        emblem.add_css_class("face-verify-emblem");
        emblem.set_halign(gtk::Align::Center);
        emblem.set_valign(gtk::Align::Center);
        let emblem_icon = gtk::Image::from_icon_name("avatar-default-symbolic");
        emblem_icon.set_pixel_size(54);
        emblem_icon.set_halign(gtk::Align::Center);
        emblem_icon.set_valign(gtk::Align::Center);
        emblem_icon.set_vexpand(true);
        emblem.append(&emblem_icon);

        let visual_stack = gtk::Stack::new();
        visual_stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        visual_stack.set_transition_duration(180);
        visual_stack.add_named(&emblem, Some("ring"));
        visual_stack.add_named(&preview_frame, Some("preview"));
        visual_stack.set_visible_child_name("ring");
        root.append(&visual_stack);

        let preview_toggle = gtk::ToggleButton::with_label("显示红外画面");
        preview_toggle.add_css_class("w11-btn-std");
        preview_toggle.set_halign(gtk::Align::Center);
        preview_toggle.set_active(false);
        root.append(&preview_toggle);

        {
            let stack_c = visual_stack.clone();
            preview_toggle.connect_toggled(move |btn| {
                if btn.is_active() {
                    btn.set_label("隐藏红外画面");
                    stack_c.set_visible_child_name("preview");
                } else {
                    btn.set_label("显示红外画面");
                    stack_c.set_visible_child_name("ring");
                }
            });
        }

        let progress_bar = gtk::ProgressBar::new();
        progress_bar.add_css_class("face-progress");
        progress_bar.set_fraction(0.0);
        root.append(&progress_bar);

        let prompt_lbl = gtk::Label::new(Some("准备就绪，点击「开始录入」"));
        prompt_lbl.add_css_class("face-prompt-label");
        prompt_lbl.set_halign(gtk::Align::Center);
        prompt_lbl.set_wrap(true);
        root.append(&prompt_lbl);

        let hint_lbl = gtk::Label::new(Some("将使用 /dev/video81 红外摄像头采集"));
        hint_lbl.add_css_class("face-hint-label");
        hint_lbl.set_halign(gtk::Align::Center);
        hint_lbl.set_wrap(true);
        root.append(&hint_lbl);

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        footer.set_halign(gtk::Align::End);
        let cancel_btn = gtk::Button::with_label("取消");
        cancel_btn.add_css_class("w11-btn-std");
        let start_btn = gtk::Button::with_label("开始录入");
        start_btn.add_css_class("w11-btn-accent");
        footer.append(&cancel_btn);
        footer.append(&start_btn);
        root.append(&footer);

        dialog.set_child(Some(&root));

        let finished_ok = Rc::new(Cell::new(false));
        let running = Rc::new(Cell::new(false));

        {
            let d = dialog.clone();
            cancel_btn.connect_clicked(move |_| d.close());
        }
        {
            let weak = Rc::downgrade(self);
            dialog.connect_close_request(move |_| {
                if let Some(ui) = weak.upgrade() {
                    if let Some(h) = ui.active_session.borrow_mut().take() {
                        h.cancel();
                    }
                    ui.active_dialog.borrow_mut().take();
                }
                glib::Propagation::Proceed
            });
        }
        {
            let weak = Rc::downgrade(self);
            let d = dialog.clone();
            let name_entry_c = name_entry.clone();
            let emblem_c = emblem.clone();
            let emblem_icon_c = emblem_icon.clone();
            let preview_frame_c = preview_frame.clone();
            let preview_pic_c = preview_pic.clone();
            let preview_placeholder_c = preview_placeholder.clone();
            let preview_toggle_c = preview_toggle.clone();
            let progress_c = progress_bar.clone();
            let prompt_c = prompt_lbl.clone();
            let hint_c = hint_lbl.clone();
            let cancel_c = cancel_btn.clone();
            let finished_ok_c = Rc::clone(&finished_ok);
            let running_c = Rc::clone(&running);

            start_btn.connect_clicked(move |btn| {
                if finished_ok_c.get() {
                    d.close();
                    return;
                }
                if running_c.get() {
                    return;
                }
                let face_name = match face::validate_face_name(&name_entry_c.text()) {
                    Ok(v) => v,
                    Err(msg) => {
                        prompt_c.set_text(&msg);
                        set_preview_state(&preview_frame_c, "is-error");
                        set_emblem_state(&emblem_c, &emblem_icon_c, "is-error", "dialog-error-symbolic");
                        return;
                    }
                };
                let Some(ui) = weak.upgrade() else {
                    return;
                };

                running_c.set(true);
                btn.set_sensitive(false);
                name_entry_c.set_sensitive(false);
                progress_c.set_fraction(0.0);
                set_preview_state(&preview_frame_c, "is-scanning");
                set_emblem_state(&emblem_c, &emblem_icon_c, "is-scanning", "avatar-default-symbolic");
                prompt_c.set_text("等待系统权限确认…");
                hint_c.set_text("请在弹出的认证对话框中输入登录密码");

                let (handle, ev_rx, prev_rx) = face::start_enrollment(face_name);
                *ui.active_session.borrow_mut() = Some(handle);

                // 预览帧消费：仅在用户主动切换「显示红外画面」时上传纹理，默认保持动态光环零开销。
                let pic_r = preview_pic_c.clone();
                let ph_r = preview_placeholder_c.clone();
                let toggle_r = preview_toggle_c.clone();
                glib::spawn_future_local(async move {
                    while let Ok(img) = prev_rx.recv().await {
                        if toggle_r.is_active() {
                            apply_preview_image(&pic_r, &ph_r, img);
                        }
                    }
                });

                // 状态事件消费
                let weak_ev = weak.clone();
                let emblem_ev = emblem_c.clone();
                let emblem_icon_ev = emblem_icon_c.clone();
                let frame_ev = preview_frame_c.clone();
                let prog_ev = progress_c.clone();
                let prompt_ev = prompt_c.clone();
                let hint_ev = hint_c.clone();
                let btn_ev = btn.clone();
                let cancel_ev = cancel_c.clone();
                let name_ev = name_entry_c.clone();
                let ok_ev = Rc::clone(&finished_ok_c);
                let run_ev = Rc::clone(&running_c);
                glib::spawn_future_local(async move {
                    let mut saw_error = false;
                    while let Ok(ev) = ev_rx.recv().await {
                        match ev {
                            SessionEvent::Authorizing => {
                                prompt_ev.set_text("等待系统权限确认…");
                            }
                            SessionEvent::Started => {
                                set_emblem_state(&emblem_ev, &emblem_icon_ev, "is-scanning", "avatar-default-symbolic");
                                prompt_ev.set_text("请正视摄像头");
                                hint_ev.set_text("红外补光灯已开启，请保持头部稳定");
                            }
                            SessionEvent::FramingHint(h) => {
                                hint_ev.set_text(&h);
                            }
                            SessionEvent::EnrollProgress {
                                progress,
                                max,
                                prompt,
                                icon_name,
                                time_remaining,
                                is_done,
                                success,
                            } => {
                                if max > 0 {
                                    prog_ev.set_fraction((progress as f64 / max as f64).clamp(0.0, 1.0));
                                }
                                prompt_ev.set_text(&prompt);
                                if is_done {
                                    if success {
                                        ok_ev.set(true);
                                        prog_ev.set_fraction(1.0);
                                        set_preview_state(&frame_ev, "is-success");
                                        set_emblem_state(&emblem_ev, &emblem_icon_ev, "is-success", "emblem-ok-symbolic");
                                        hint_ev.set_text("人脸档案已安全加密保存");
                                        btn_ev.set_label("完成");
                                        btn_ev.set_sensitive(true);
                                        cancel_ev.set_visible(false);
                                        if let Some(ui) = weak_ev.upgrade() {
                                            (ui.on_toast)("人脸档案已录入");
                                            ui.refresh();
                                        }
                                    } else {
                                        saw_error = true;
                                        set_preview_state(&frame_ev, "is-error");
                                        set_emblem_state(&emblem_ev, &emblem_icon_ev, "is-error", "dialog-error-symbolic");
                                        hint_ev.set_text("请调整光线或距离后重试");
                                    }
                                } else {
                                    set_emblem_state(&emblem_ev, &emblem_icon_ev, "is-scanning", icon_name);
                                    if time_remaining > 0.0 {
                                        hint_ev.set_text(&format!("进度 {progress}/{max} · 剩余约 {:.0} 秒", time_remaining));
                                    }
                                }
                            }
                            SessionEvent::Error(err) => {
                                saw_error = true;
                                set_preview_state(&frame_ev, "is-error");
                                set_emblem_state(&emblem_ev, &emblem_icon_ev, "is-error", "dialog-error-symbolic");
                                prompt_ev.set_text(&err);
                                hint_ev.set_text("可以点击「重试」重新开始");
                            }
                            SessionEvent::Diagnostic(msg) => {
                                hint_ev.set_text(&msg);
                            }
                            SessionEvent::VerifyResult { .. } => {}
                            SessionEvent::Finished => {
                                run_ev.set(false);
                                if let Some(ui) = weak_ev.upgrade() {
                                    ui.active_session.borrow_mut().take();
                                }
                                if !ok_ev.get() {
                                    btn_ev.set_label("重试");
                                    btn_ev.set_sensitive(true);
                                    if !is_refine {
                                        name_ev.set_sensitive(true);
                                    }
                                    if !saw_error {
                                        set_preview_state(&frame_ev, "");
                                        set_emblem_state(&emblem_ev, &emblem_icon_ev, "", "avatar-default-symbolic");
                                        prompt_ev.set_text("已取消录入");
                                    }
                                }
                            }
                        }
                    }
                });
            });
        }

        dialog.present();
    }

    fn open_verify_dialog(self: &Rc<Self>) {
        let dialog = self.make_modal_dialog("测试刷脸", 400, 360);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 16);
        root.add_css_class("face-dialog-box");

        let title = gtk::Label::new(Some("测试红外刷脸"));
        title.add_css_class("settings-hero-title");
        title.set_xalign(0.0);
        root.append(&title);

        let emblem = gtk::Box::new(gtk::Orientation::Vertical, 0);
        emblem.add_css_class("face-verify-emblem");
        emblem.set_halign(gtk::Align::Center);
        emblem.set_valign(gtk::Align::Center);
        let emblem_icon = gtk::Image::from_icon_name("avatar-default-symbolic");
        emblem_icon.set_pixel_size(54);
        emblem_icon.set_halign(gtk::Align::Center);
        emblem_icon.set_valign(gtk::Align::Center);
        emblem_icon.set_vexpand(true);
        emblem.append(&emblem_icon);
        root.append(&emblem);

        let prompt_lbl = gtk::Label::new(Some("正在启动红外识别…"));
        prompt_lbl.add_css_class("face-prompt-label");
        prompt_lbl.set_halign(gtk::Align::Center);
        root.append(&prompt_lbl);

        let hint_lbl = gtk::Label::new(Some("请正视摄像头"));
        hint_lbl.add_css_class("face-hint-label");
        hint_lbl.set_halign(gtk::Align::Center);
        hint_lbl.set_wrap(true);
        root.append(&hint_lbl);

        let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        spacer.set_vexpand(true);
        root.append(&spacer);

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        footer.set_halign(gtk::Align::End);
        let retry_btn = gtk::Button::with_label("再测一次");
        retry_btn.add_css_class("w11-btn-std");
        retry_btn.set_sensitive(false);
        let close_btn = gtk::Button::with_label("关闭");
        close_btn.add_css_class("w11-btn-accent");
        footer.append(&retry_btn);
        footer.append(&close_btn);
        root.append(&footer);

        dialog.set_child(Some(&root));

        let launch_verify: Rc<dyn Fn()> = {
            let weak = Rc::downgrade(self);
            let emblem_c = emblem.clone();
            let icon_c = emblem_icon.clone();
            let prompt_c = prompt_lbl.clone();
            let hint_c = hint_lbl.clone();
            let retry_c = retry_btn.clone();
            Rc::new(move || {
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                if let Some(old) = ui.active_session.borrow_mut().take() {
                    old.cancel();
                }
                retry_c.set_sensitive(false);
                set_emblem_state(&emblem_c, &icon_c, "is-scanning", "avatar-default-symbolic");
                prompt_c.set_text("正在识别人脸…");
                hint_c.set_text("请正视摄像头");

                let (handle, ev_rx, prev_rx) = face::start_verify();
                *ui.active_session.borrow_mut() = Some(handle);

                // 测试界面采用 Windows Hello 风格扫描光环，不展示黑白红外图；仅排空预览通道。
                glib::spawn_future_local(async move {
                    while prev_rx.recv().await.is_ok() {}
                });

                let weak_ev = weak.clone();
                let emblem_ev = emblem_c.clone();
                let icon_ev = icon_c.clone();
                let prompt_ev = prompt_c.clone();
                let hint_ev = hint_c.clone();
                let retry_ev = retry_c.clone();
                glib::spawn_future_local(async move {
                    while let Ok(ev) = ev_rx.recv().await {
                        match ev {
                            SessionEvent::Started => {
                                prompt_ev.set_text("正在识别人脸…");
                            }
                            SessionEvent::FramingHint(h) => {
                                hint_ev.set_text(&h);
                            }
                            SessionEvent::VerifyResult {
                                matched,
                                matched_name,
                                detail,
                                elapsed_ms,
                            } => {
                                let secs = elapsed_ms as f64 / 1000.0;
                                if matched {
                                    set_emblem_state(&emblem_ev, &icon_ev, "is-success", "emblem-ok-symbolic");
                                    let who = matched_name.unwrap_or_else(|| "default".into());
                                    prompt_ev.set_text(&format!("识别成功：{who}"));
                                    hint_ev.set_text(&format!("{detail} · 耗时 {secs:.2} 秒"));
                                } else {
                                    set_emblem_state(&emblem_ev, &icon_ev, "is-error", "dialog-error-symbolic");
                                    prompt_ev.set_text("未识别成功");
                                    hint_ev.set_text(&format!("{detail} · 耗时 {secs:.2} 秒"));
                                }
                            }
                            SessionEvent::Diagnostic(msg) => {
                                hint_ev.set_text(&msg);
                            }
                            SessionEvent::Error(err) => {
                                set_emblem_state(&emblem_ev, &icon_ev, "is-error", "dialog-error-symbolic");
                                prompt_ev.set_text("测试出错");
                                hint_ev.set_text(&err);
                            }
                            SessionEvent::Authorizing | SessionEvent::EnrollProgress { .. } => {}
                            SessionEvent::Finished => {
                                retry_ev.set_sensitive(true);
                                if let Some(ui) = weak_ev.upgrade() {
                                    ui.active_session.borrow_mut().take();
                                }
                            }
                        }
                    }
                });
            })
        };

        {
            let d = dialog.clone();
            close_btn.connect_clicked(move |_| d.close());
        }
        {
            let launch = Rc::clone(&launch_verify);
            retry_btn.connect_clicked(move |_| launch());
        }
        {
            let weak = Rc::downgrade(self);
            dialog.connect_close_request(move |_| {
                if let Some(ui) = weak.upgrade() {
                    if let Some(h) = ui.active_session.borrow_mut().take() {
                        h.cancel();
                    }
                    ui.active_dialog.borrow_mut().take();
                }
                glib::Propagation::Proceed
            });
        }

        dialog.present();
        launch_verify();
    }
}

fn build_preview_widget() -> (gtk::Overlay, gtk::Picture, gtk::Box) {
    let frame = gtk::Overlay::new();
    frame.add_css_class("face-preview-frame");
    frame.set_halign(gtk::Align::Center);
    // 旋正后的红外画面为 480×640 竖构图，取景框采用圆角竖框比例。
    frame.set_size_request(216, 288);
    frame.set_overflow(gtk::Overflow::Hidden);

    let bg = gtk::Box::new(gtk::Orientation::Vertical, 0);
    bg.set_hexpand(true);
    bg.set_vexpand(true);
    frame.set_child(Some(&bg));

    let pic = gtk::Picture::new();
    pic.set_hexpand(true);
    pic.set_vexpand(true);
    pic.set_can_shrink(true);
    pic.set_content_fit(gtk::ContentFit::Cover);
    pic.set_visible(false);
    frame.add_overlay(&pic);

    let placeholder = gtk::Box::new(gtk::Orientation::Vertical, 8);
    placeholder.set_halign(gtk::Align::Center);
    placeholder.set_valign(gtk::Align::Center);
    let icon = gtk::Image::from_icon_name("camera-photo-symbolic");
    icon.set_pixel_size(36);
    icon.add_css_class("face-placeholder-icon");
    let lbl = gtk::Label::new(Some("等待开启红外摄像头…"));
    lbl.add_css_class("face-placeholder-label");
    placeholder.append(&icon);
    placeholder.append(&lbl);
    frame.add_overlay(&placeholder);

    (frame, pic, placeholder)
}

fn set_preview_state(frame: &gtk::Overlay, active_class: &str) {
    for cls in ["is-scanning", "is-success", "is-error"] {
        frame.remove_css_class(cls);
    }
    if !active_class.is_empty() {
        frame.add_css_class(active_class);
    }
}

fn set_emblem_state(
    emblem: &gtk::Box,
    icon: &gtk::Image,
    active_class: &str,
    icon_name: &str,
) {
    for cls in ["is-scanning", "is-success", "is-error"] {
        emblem.remove_css_class(cls);
    }
    if !active_class.is_empty() {
        emblem.add_css_class(active_class);
    }
    icon.set_icon_name(Some(icon_name));
}

fn apply_preview_image(pic: &gtk::Picture, placeholder: &gtk::Box, img: PreviewImage) {
    let stride = (img.width as usize).saturating_mul(4);
    let bytes = glib::Bytes::from_owned(img.rgba);
    let texture = gdk::MemoryTexture::new(
        img.width,
        img.height,
        gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        stride,
    );
    pic.set_paintable(Some(&texture));
    if !pic.is_visible() {
        pic.set_visible(true);
        placeholder.set_visible(false);
    }
}

fn status_pill(text: &str, state_class: &str) -> gtk::Label {
    let lbl = gtk::Label::new(Some(text));
    lbl.add_css_class("face-badge");
    if !state_class.is_empty() {
        lbl.add_css_class(state_class);
    }
    lbl
}

fn empty_card(icon_name: &str, title: &str, desc: &str) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    card.add_css_class("settings-card");
    card.add_css_class("face-empty-card");
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_pixel_size(28);
    icon.add_css_class("face-row-icon");
    let t = gtk::Label::new(Some(title));
    t.add_css_class("settings-row-title");
    let d = gtk::Label::new(Some(desc));
    d.add_css_class("settings-row-desc");
    d.set_wrap(true);
    d.set_justify(gtk::Justification::Center);
    card.append(&icon);
    card.append(&t);
    card.append(&d);
    card
}

fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

//! 设置 · 密码与密钥页（Fluent 2 方案 A：可展开卡片列表）。
//!
//! 后端直接连接 `gnome-keyring`（`org.freedesktop.secrets`），
//! 支持多密钥环切换、锁定/解锁、搜索与分类筛选、按需解密显示/复制、属性查看、新建与行内二次确认删除。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use zeroize::Zeroize;

use crate::backend::keyring::{
    self, KeyringCategory, KeyringCollection, KeyringItem, KeyringSnapshot,
};

const MASK_TEXT: &str = "••••••••••••••••••••";

pub struct KeyringPageUi {
    root: gtk::Box,
    window: gtk::ApplicationWindow,
    on_toast: Rc<dyn Fn(&str)>,
    summary_title: gtk::Label,
    summary_desc: gtk::Label,
    lock_btn: gtk::Button,
    new_btn: gtk::Button,
    refresh_btn: gtk::Button,
    collection_bar: gtk::Box,
    filter_row: gtk::Box,
    search_entry: gtk::SearchEntry,
    category_buttons: RefCell<Vec<(Option<KeyringCategory>, gtk::Button)>>,
    items_box: gtk::Box,
    snapshot: RefCell<Option<KeyringSnapshot>>,
    active_collection: RefCell<Option<String>>,
    category_filter: Cell<Option<KeyringCategory>>,
    query: RefCell<String>,
    loading: Cell<bool>,
    last_error: RefCell<Option<String>>,
}

impl KeyringPageUi {
    pub fn new(window: &gtk::ApplicationWindow, on_toast: Rc<dyn Fn(&str)>) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.add_css_class("settings-page");

        // ── 顶部摘要与操作卡 ──────────────────────────────────────────
        let summary_card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        summary_card.add_css_class("settings-card");
        summary_card.add_css_class("settings-card-pad");

        let summary_text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        summary_text.set_hexpand(true);
        let summary_title = gtk::Label::new(Some("密码与密钥"));
        summary_title.add_css_class("settings-row-title");
        summary_title.set_xalign(0.0);
        let summary_desc = gtk::Label::new(Some("正在连接 gnome-keyring…"));
        summary_desc.add_css_class("settings-row-desc");
        summary_desc.set_xalign(0.0);
        summary_desc.set_wrap(true);
        summary_text.append(&summary_title);
        summary_text.append(&summary_desc);

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        actions.set_valign(gtk::Align::Center);
        let refresh_btn = gtk::Button::with_label("刷新");
        refresh_btn.add_css_class("w11-btn-std");
        let lock_btn = gtk::Button::with_label("锁定");
        lock_btn.add_css_class("w11-btn-std");
        lock_btn.set_visible(false);
        let new_btn = gtk::Button::with_label("新建");
        new_btn.add_css_class("w11-btn-accent");
        new_btn.set_sensitive(false);

        actions.append(&refresh_btn);
        actions.append(&lock_btn);
        actions.append(&new_btn);
        summary_card.append(&summary_text);
        summary_card.append(&actions);
        root.append(&summary_card);

        // ── 密钥环切换条 ──────────────────────────────────────────────
        let collection_bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        collection_bar.add_css_class("keyring-chip-bar");
        collection_bar.set_visible(false);
        root.append(&collection_bar);

        // ── 搜索与分类筛选 ────────────────────────────────────────────
        let filter_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        filter_row.add_css_class("keyring-filter-row");
        let search_entry = gtk::SearchEntry::new();
        search_entry.set_placeholder_text(Some("搜索名称、账号或属性…"));
        search_entry.set_hexpand(true);
        filter_row.append(&search_entry);

        let cat_strip = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let mut category_buttons = Vec::new();
        for (cat, label) in [
            (None, "全部"),
            (Some(KeyringCategory::App), "应用"),
            (Some(KeyringCategory::Wifi), "Wi-Fi"),
            (Some(KeyringCategory::Token), "令牌/密钥"),
        ] {
            let btn = gtk::Button::with_label(label);
            btn.add_css_class("keyring-chip");
            if cat.is_none() {
                btn.add_css_class("is-active");
            }
            cat_strip.append(&btn);
            category_buttons.push((cat, btn));
        }
        filter_row.append(&cat_strip);
        root.append(&filter_row);

        // ── 凭据列表容器 ──────────────────────────────────────────────
        let items_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.append(&items_box);

        let ui = Rc::new(Self {
            root,
            window: window.clone(),
            on_toast,
            summary_title,
            summary_desc,
            lock_btn,
            new_btn,
            refresh_btn,
            collection_bar,
            filter_row,
            search_entry,
            category_buttons: RefCell::new(category_buttons),
            items_box,
            snapshot: RefCell::new(None),
            active_collection: RefCell::new(None),
            category_filter: Cell::new(None),
            query: RefCell::new(String::new()),
            loading: Cell::new(false),
            last_error: RefCell::new(None),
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
            ui.lock_btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.toggle_active_lock();
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            ui.new_btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.open_create_dialog();
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            ui.search_entry.connect_search_changed(move |entry| {
                if let Some(ui) = weak.upgrade() {
                    *ui.query.borrow_mut() = entry.text().to_string();
                    ui.render_items();
                }
            });
        }
        for (cat, btn) in ui.category_buttons.borrow().iter() {
            let weak = Rc::downgrade(&ui);
            let cat = *cat;
            btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.category_filter.set(cat);
                    ui.sync_category_chips();
                    ui.render_items();
                }
            });
        }

        ui
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn refresh(self: &Rc<Self>) {
        if self.loading.get() {
            return;
        }
        self.loading.set(true);
        self.refresh_btn.set_sensitive(false);
        self.summary_desc.set_text("正在读取 gnome-keyring…");
        *self.last_error.borrow_mut() = None;
        if self.snapshot.borrow().is_none() {
            self.render_items();
        }

        let weak = Rc::downgrade(self);
        keyring::spawn_op(keyring::fetch_snapshot(), move |result| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            ui.loading.set(false);
            ui.refresh_btn.set_sensitive(true);
            match result {
                Ok(snapshot) => {
                    *ui.last_error.borrow_mut() = None;
                    let current = ui.active_collection.borrow().clone();
                    let still_exists = current
                        .as_deref()
                        .is_some_and(|p| snapshot.collections.iter().any(|c| c.path == p));
                    if !still_exists {
                        let next = snapshot
                            .default_collection
                            .clone()
                            .filter(|p| snapshot.collections.iter().any(|c| c.path == *p))
                            .or_else(|| snapshot.collections.first().map(|c| c.path.clone()));
                        *ui.active_collection.borrow_mut() = next;
                    }
                    *ui.snapshot.borrow_mut() = Some(snapshot);
                    ui.render();
                }
                Err(err) => {
                    *ui.last_error.borrow_mut() = Some(err.clone());
                    ui.summary_desc.set_text(&err);
                    ui.lock_btn.set_visible(false);
                    ui.new_btn.set_sensitive(false);
                    ui.collection_bar.set_visible(false);
                    ui.filter_row.set_visible(false);
                    ui.render_items();
                }
            }
        });
    }

    fn active_col(&self) -> Option<KeyringCollection> {
        let active = self.active_collection.borrow().clone()?;
        self.snapshot
            .borrow()
            .as_ref()?
            .collections
            .iter()
            .find(|c| c.path == active)
            .cloned()
    }

    fn sync_category_chips(&self) {
        let active = self.category_filter.get();
        for (cat, btn) in self.category_buttons.borrow().iter() {
            if *cat == active {
                btn.add_css_class("is-active");
            } else {
                btn.remove_css_class("is-active");
            }
        }
    }

    fn render(self: &Rc<Self>) {
        self.render_collections();
        let active = self.active_col();
        match active {
            Some(col) => {
                let desc = if col.is_session {
                    format!(
                        "临时会话密钥环（注销/重启后清空）· 共 {} 条凭据 · gnome-keyring",
                        col.item_count
                    )
                } else {
                    let lock_state = if col.locked { "已锁定" } else { "已解锁" };
                    format!("{lock_state} · 共 {} 条凭据 · gnome-keyring", col.item_count)
                };
                self.summary_title.set_text(&col.label);
                self.summary_desc.set_text(&desc);
                self.lock_btn.set_visible(!col.is_session || col.locked);
                self.lock_btn
                    .set_label(if col.locked { "解锁" } else { "锁定" });
                self.lock_btn.set_sensitive(true);
                self.new_btn.set_sensitive(!col.locked);
                self.filter_row.set_visible(!col.locked);
            }
            None => {
                self.summary_title.set_text("密码与密钥");
                self.summary_desc.set_text("未发现可用的密钥环");
                self.lock_btn.set_visible(false);
                self.new_btn.set_sensitive(false);
                self.filter_row.set_visible(false);
            }
        }
        self.render_items();
    }

    fn render_collections(self: &Rc<Self>) {
        clear_box(&self.collection_bar);
        let Some(snapshot) = self.snapshot.borrow().clone() else {
            self.collection_bar.set_visible(false);
            return;
        };
        if snapshot.collections.is_empty() {
            self.collection_bar.set_visible(false);
            return;
        }
        let active = self.active_collection.borrow().clone();
        for col in snapshot.collections {
            let btn = gtk::Button::new();
            btn.add_css_class("keyring-chip");
            if active.as_deref() == Some(col.path.as_str()) {
                btn.add_css_class("is-active");
            }
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 5);
            let icon_name = if col.locked {
                "changes-prevent-symbolic"
            } else {
                "folder-symbolic"
            };
            let icon = gtk::Image::from_icon_name(icon_name);
            icon.set_pixel_size(14);
            let lbl = gtk::Label::new(Some(&format!("{} ({})", col.label, col.item_count)));
            row.append(&icon);
            row.append(&lbl);
            btn.set_child(Some(&row));

            let weak = Rc::downgrade(self);
            let path = col.path.clone();
            btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    *ui.active_collection.borrow_mut() = Some(path.clone());
                    ui.render();
                }
            });
            self.collection_bar.append(&btn);
        }
        self.collection_bar.set_visible(true);
    }

    fn render_items(self: &Rc<Self>) {
        clear_box(&self.items_box);

        if self.loading.get() && self.snapshot.borrow().is_none() {
            let card = status_card("正在连接 gnome-keyring…", "读取密钥环列表与凭据元数据");
            self.items_box.append(&card);
            return;
        }

        if let Some(err) = self.last_error.borrow().clone() {
            let card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            card.add_css_class("settings-card");
            card.add_css_class("settings-card-pad");
            let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
            text.set_hexpand(true);
            let t = gtk::Label::new(Some("无法连接密钥环服务"));
            t.add_css_class("settings-row-title");
            t.set_xalign(0.0);
            let d = gtk::Label::new(Some(&err));
            d.add_css_class("settings-row-desc");
            d.set_xalign(0.0);
            d.set_wrap(true);
            text.append(&t);
            text.append(&d);
            let retry = gtk::Button::with_label("重试");
            retry.add_css_class("w11-btn-std");
            retry.set_valign(gtk::Align::Center);
            let weak = Rc::downgrade(self);
            retry.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.refresh();
                }
            });
            card.append(&text);
            card.append(&retry);
            self.items_box.append(&card);
            return;
        }

        let Some(col) = self.active_col() else {
            self.items_box.append(&status_card(
                "未检测到密钥环",
                "请确认 gnome-keyring-daemon 已启动并初始化默认密钥环",
            ));
            return;
        };

        if col.locked {
            let card = gtk::Box::new(gtk::Orientation::Vertical, 12);
            card.add_css_class("settings-card");
            card.add_css_class("keyring-locked-card");
            card.set_halign(gtk::Align::Fill);

            let icon = gtk::Image::from_icon_name("changes-prevent-symbolic");
            icon.set_pixel_size(32);
            icon.add_css_class("keyring-locked-icon");
            icon.set_halign(gtk::Align::Center);

            let title = gtk::Label::new(Some(&format!("「{}」已锁定", col.label)));
            title.add_css_class("settings-row-title");
            title.set_halign(gtk::Align::Center);

            let desc = gtk::Label::new(Some("解锁后可查看、搜索、复制与管理该密钥环中的凭据。"));
            desc.add_css_class("settings-row-desc");
            desc.set_wrap(true);
            desc.set_justify(gtk::Justification::Center);
            desc.set_halign(gtk::Align::Center);

            let unlock = gtk::Button::with_label("解锁密钥环");
            unlock.add_css_class("w11-btn-accent");
            unlock.set_halign(gtk::Align::Center);
            let weak = Rc::downgrade(self);
            unlock.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.toggle_active_lock();
                }
            });

            card.append(&icon);
            card.append(&title);
            card.append(&desc);
            card.append(&unlock);
            self.items_box.append(&card);
            return;
        }

        let query = self.query.borrow().clone();
        let cat_filter = self.category_filter.get();
        let (has_persistent, items): (bool, Vec<KeyringItem>) = self
            .snapshot
            .borrow()
            .as_ref()
            .map(|snap| {
                let persistent = snap.collections.iter().any(|c| !c.is_session);
                let list = snap
                    .items
                    .iter()
                    .filter(|item| {
                        item.collection_path == col.path
                            && keyring::matches_query(item, &query, cat_filter)
                    })
                    .cloned()
                    .collect();
                (persistent, list)
            })
            .unwrap_or((false, Vec::new()));

        if col.is_session && !has_persistent {
            self.items_box.append(&status_card(
                "当前仅启用临时会话密钥环",
                "保存在此处的凭据在注销或重启后会清空。运行 sudo bash scripts/setup-keyring-pam.sh 并重新登录后，系统将自动创建并解锁持久化的「登录密钥环」。",
            ));
        }

        if items.is_empty() {
            let msg = if query.trim().is_empty() && cat_filter.is_none() {
                "当前密钥环暂无凭据条目，可点击右上角「新建」添加。"
            } else {
                "没有匹配当前搜索或分类条件的凭据条目。"
            };
            self.items_box.append(&status_card("暂无凭据", msg));
            return;
        }

        for item in items {
            self.items_box.append(&self.build_item_card(&item));
        }
    }

    fn build_item_card(self: &Rc<Self>, item: &KeyringItem) -> gtk::Box {
        let wrap = gtk::Box::new(gtk::Orientation::Vertical, 0);
        wrap.add_css_class("settings-card");
        wrap.set_overflow(gtk::Overflow::Hidden);

        // ── 可展开卡片头部 ────────────────────────────────────────────
        let head = gtk::Button::new();
        head.add_css_class("settings-expander-head");
        let head_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);

        let badge = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        badge.add_css_class("keyring-cat-badge");
        badge.add_css_class(item.category.css_class());
        badge.set_valign(gtk::Align::Center);
        let cat_icon = gtk::Image::from_icon_name(item.category.icon_name());
        cat_icon.set_pixel_size(16);
        cat_icon.set_halign(gtk::Align::Center);
        cat_icon.set_valign(gtk::Align::Center);
        cat_icon.set_hexpand(true);
        badge.append(&cat_icon);

        let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
        texts.set_hexpand(true);
        let title_lbl = gtk::Label::new(Some(&item.label));
        title_lbl.add_css_class("settings-row-title");
        title_lbl.set_xalign(0.0);
        title_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let sub_lbl = gtk::Label::new(Some(&keyring::item_subtitle(item)));
        sub_lbl.add_css_class("settings-row-desc");
        sub_lbl.set_xalign(0.0);
        sub_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        texts.append(&title_lbl);
        texts.append(&sub_lbl);

        let cat_pill = gtk::Label::new(Some(item.category.label()));
        cat_pill.add_css_class("keyring-cat-pill");
        cat_pill.add_css_class(item.category.css_class());
        cat_pill.set_valign(gtk::Align::Center);

        let arrow = gtk::Image::from_icon_name("pan-end-symbolic");
        arrow.set_pixel_size(14);
        arrow.set_valign(gtk::Align::Center);

        head_row.append(&badge);
        head_row.append(&texts);
        head_row.append(&cat_pill);
        head_row.append(&arrow);
        head.set_child(Some(&head_row));

        // ── 展开区内容 ────────────────────────────────────────────────
        let revealer = gtk::Revealer::new();
        revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        revealer.set_transition_duration(150);
        revealer.set_reveal_child(false);

        let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
        body.add_css_class("settings-expander-body");
        body.add_css_class("keyring-exp-body");

        // 密钥 / 密码行（默认隐藏，按需解密读取）
        let secret_section = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let secret_head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let secret_lbl = gtk::Label::new(Some("密钥 / 密码"));
        secret_lbl.add_css_class("settings-row-desc");
        secret_lbl.set_xalign(0.0);
        secret_lbl.set_hexpand(true);
        let secret_state_lbl = gtk::Label::new(Some("已隐藏保护"));
        secret_state_lbl.add_css_class("settings-row-desc");
        secret_head.append(&secret_lbl);
        secret_head.append(&secret_state_lbl);

        let secret_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let secret_box = gtk::Label::new(Some(MASK_TEXT));
        secret_box.add_css_class("keyring-secret-box");
        secret_box.set_xalign(0.0);
        secret_box.set_hexpand(true);
        secret_box.set_selectable(true);
        secret_box.set_ellipsize(gtk::pango::EllipsizeMode::End);

        let reveal_btn = gtk::Button::from_icon_name("view-reveal-symbolic");
        reveal_btn.add_css_class("w11-btn-std");
        reveal_btn.set_tooltip_text(Some("显示 / 隐藏密码"));

        let copy_btn = gtk::Button::with_label("复制");
        copy_btn.add_css_class("w11-btn-accent");

        secret_row.append(&secret_box);
        secret_row.append(&reveal_btn);
        secret_row.append(&copy_btn);
        secret_section.append(&secret_head);
        secret_section.append(&secret_row);
        body.append(&secret_section);

        // 属性标签区
        let attrs_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        attrs_box.add_css_class("keyring-attrs-box");
        let attrs_title = gtk::Label::new(Some("D-Bus 属性标签"));
        attrs_title.add_css_class("settings-row-desc");
        attrs_title.set_xalign(0.0);
        attrs_box.append(&attrs_title);

        if item.attributes.is_empty() {
            let empty_attr = gtk::Label::new(Some("无额外属性标签"));
            empty_attr.add_css_class("keyring-attr-key");
            empty_attr.set_xalign(0.0);
            attrs_box.append(&empty_attr);
        } else {
            for (k, v) in &item.attributes {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                row.add_css_class("keyring-attr-row");
                let key_lbl = gtk::Label::new(Some(k));
                key_lbl.add_css_class("keyring-attr-key");
                key_lbl.set_xalign(0.0);
                key_lbl.set_valign(gtk::Align::Start);
                let val_lbl = gtk::Label::new(Some(v));
                val_lbl.add_css_class("keyring-attr-val");
                val_lbl.set_xalign(1.0);
                val_lbl.set_hexpand(true);
                val_lbl.set_selectable(true);
                val_lbl.set_wrap(true);
                val_lbl.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                row.append(&key_lbl);
                row.append(&val_lbl);
                attrs_box.append(&row);
            }
        }
        body.append(&attrs_box);

        // 底部时间戳 + 行内二次确认删除
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let time_lbl = gtk::Label::new(Some(&format!(
            "创建 {} · 更新 {}",
            keyring::format_timestamp(item.created),
            keyring::format_timestamp(item.modified)
        )));
        time_lbl.add_css_class("settings-row-desc");
        time_lbl.set_xalign(0.0);
        time_lbl.set_hexpand(true);
        time_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);

        let del_btn = gtk::Button::with_label("删除条目");
        del_btn.add_css_class("w11-btn-std");
        del_btn.add_css_class("keyring-danger-btn");

        let confirm_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        confirm_box.set_visible(false);
        let cancel_del_btn = gtk::Button::with_label("取消");
        cancel_del_btn.add_css_class("w11-btn-std");
        let confirm_del_btn = gtk::Button::with_label("确认删除");
        confirm_del_btn.add_css_class("keyring-danger-solid");
        confirm_box.append(&cancel_del_btn);
        confirm_box.append(&confirm_del_btn);

        footer.append(&time_lbl);
        footer.append(&del_btn);
        footer.append(&confirm_box);
        body.append(&footer);

        revealer.set_child(Some(&body));

        let revealed = Rc::new(Cell::new(false));
        let cached_secret: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let item_path = item.path.clone();

        // 折叠卡片时自动隐藏并清零内存中的明文密钥
        {
            let rev = revealer.clone();
            let arrow_c = arrow.clone();
            let revealed_c = Rc::clone(&revealed);
            let cached_c = Rc::clone(&cached_secret);
            let secret_box_c = secret_box.clone();
            let state_lbl_c = secret_state_lbl.clone();
            let reveal_btn_c = reveal_btn.clone();
            let del_btn_c = del_btn.clone();
            let confirm_box_c = confirm_box.clone();
            head.connect_clicked(move |_| {
                let open = !rev.reveals_child();
                rev.set_reveal_child(open);
                arrow_c.set_icon_name(Some(if open {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }));
                if !open {
                    if let Some(mut s) = cached_c.borrow_mut().take() {
                        s.zeroize();
                    }
                    revealed_c.set(false);
                    secret_box_c.set_text(MASK_TEXT);
                    state_lbl_c.set_text("已隐藏保护");
                    reveal_btn_c.set_icon_name("view-reveal-symbolic");
                    confirm_box_c.set_visible(false);
                    del_btn_c.set_visible(true);
                }
            });
        }

        // 显示 / 隐藏密码
        {
            let revealed_c = Rc::clone(&revealed);
            let cached_c = Rc::clone(&cached_secret);
            let secret_box_c = secret_box.clone();
            let state_lbl_c = secret_state_lbl.clone();
            let reveal_btn_c = reveal_btn.clone();
            let path = item_path.clone();
            let on_toast = Rc::clone(&self.on_toast);
            reveal_btn.connect_clicked(move |btn| {
                if revealed_c.get() {
                    if let Some(mut s) = cached_c.borrow_mut().take() {
                        s.zeroize();
                    }
                    revealed_c.set(false);
                    secret_box_c.set_text(MASK_TEXT);
                    state_lbl_c.set_text("已隐藏保护");
                    btn.set_icon_name("view-reveal-symbolic");
                    return;
                }
                btn.set_sensitive(false);
                state_lbl_c.set_text("正在解密…");
                let btn_done = btn.clone();
                let revealed_d = Rc::clone(&revealed_c);
                let cached_d = Rc::clone(&cached_c);
                let secret_box_d = secret_box_c.clone();
                let state_lbl_d = state_lbl_c.clone();
                let reveal_btn_d = reveal_btn_c.clone();
                let toast_d = Rc::clone(&on_toast);
                keyring::spawn_op(keyring::get_secret(path.clone()), move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(secret) => {
                            secret_box_d.set_text(&secret);
                            *cached_d.borrow_mut() = Some(secret);
                            revealed_d.set(true);
                            state_lbl_d.set_text("明文已显示");
                            reveal_btn_d.set_icon_name("view-conceal-symbolic");
                        }
                        Err(err) => {
                            state_lbl_d.set_text("读取失败");
                            toast_d(&err);
                        }
                    }
                });
            });
        }

        // 复制密码
        {
            let cached_c = Rc::clone(&cached_secret);
            let path = item_path.clone();
            let on_toast = Rc::clone(&self.on_toast);
            copy_btn.connect_clicked(move |btn| {
                if let Some(secret) = cached_c.borrow().as_ref() {
                    copy_to_clipboard(secret);
                    on_toast("已复制到剪贴板");
                    return;
                }
                btn.set_sensitive(false);
                let btn_done = btn.clone();
                let toast_d = Rc::clone(&on_toast);
                keyring::spawn_op(keyring::get_secret(path.clone()), move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(mut secret) => {
                            copy_to_clipboard(&secret);
                            secret.zeroize();
                            toast_d("已复制到剪贴板");
                        }
                        Err(err) => toast_d(&err),
                    }
                });
            });
        }

        // 删除二次确认
        {
            let del_c = del_btn.clone();
            let confirm_c = confirm_box.clone();
            del_btn.connect_clicked(move |_| {
                del_c.set_visible(false);
                confirm_c.set_visible(true);
            });
        }
        {
            let del_c = del_btn.clone();
            let confirm_c = confirm_box.clone();
            cancel_del_btn.connect_clicked(move |_| {
                confirm_c.set_visible(false);
                del_c.set_visible(true);
            });
        }
        {
            let weak = Rc::downgrade(self);
            let path = item_path;
            confirm_del_btn.connect_clicked(move |btn| {
                btn.set_sensitive(false);
                let btn_done = btn.clone();
                let weak_d = weak.clone();
                keyring::spawn_op(keyring::delete_item(path.clone()), move |res| {
                    btn_done.set_sensitive(true);
                    if let Some(ui) = weak_d.upgrade() {
                        match res {
                            Ok(()) => {
                                (ui.on_toast)("已删除凭据");
                                ui.refresh();
                            }
                            Err(err) => (ui.on_toast)(&err),
                        }
                    }
                });
            });
        }

        wrap.append(&head);
        wrap.append(&revealer);
        wrap
    }

    fn toggle_active_lock(self: &Rc<Self>) {
        let Some(col) = self.active_col() else {
            return;
        };
        self.lock_btn.set_sensitive(false);
        let weak = Rc::downgrade(self);
        let locking = !col.locked;
        let path = col.path;
        let fut = async move {
            if locking {
                keyring::lock_collection(path).await
            } else {
                keyring::unlock_collection(path).await
            }
        };
        keyring::spawn_op(fut, move |res| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            ui.lock_btn.set_sensitive(true);
            match res {
                Ok(()) => {
                    (ui.on_toast)(if locking {
                        "已锁定密钥环"
                    } else {
                        "已解锁密钥环"
                    });
                    ui.refresh();
                }
                Err(err) => (ui.on_toast)(&err),
            }
        });
    }

    fn open_create_dialog(self: &Rc<Self>) {
        let Some(col) = self.active_col() else {
            return;
        };
        let dialog = gtk::Window::builder()
            .transient_for(&self.window)
            .modal(true)
            .title("新建凭据")
            .default_width(420)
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

        let box_root = gtk::Box::new(gtk::Orientation::Vertical, 12);
        box_root.add_css_class("keyring-dialog-box");

        let title = gtk::Label::new(Some("新建凭据"));
        title.add_css_class("settings-hero-title");
        title.set_xalign(0.0);
        let sub = gtk::Label::new(Some(&format!("将保存至「{}」", col.label)));
        sub.add_css_class("settings-row-desc");
        sub.set_xalign(0.0);
        let header = gtk::Box::new(gtk::Orientation::Vertical, 2);
        header.append(&title);
        header.append(&sub);
        box_root.append(&header);

        let label_entry = gtk::Entry::new();
        label_entry.set_placeholder_text(Some("例如：Cloudflare API Token"));
        box_root.append(&form_field("名称", &label_entry));

        let cat_dd = gtk::DropDown::from_strings(&["应用", "令牌/密钥", "Wi-Fi"]);
        cat_dd.set_selected(0);
        box_root.append(&form_field("分类", &cat_dd));

        let user_entry = gtk::Entry::new();
        user_entry.set_placeholder_text(Some("可选，例如：tomdan"));
        box_root.append(&form_field("账号 / 标识", &user_entry));

        let service_entry = gtk::Entry::new();
        service_entry.set_placeholder_text(Some("可选，例如：cloudflare-cli"));
        box_root.append(&form_field("服务标识", &service_entry));

        let secret_entry = gtk::PasswordEntry::new();
        secret_entry.set_show_peek_icon(true);
        secret_entry.set_placeholder_text(Some("输入要保存的密码或令牌"));
        box_root.append(&form_field("密钥 / 密码", &secret_entry));

        let error_lbl = gtk::Label::new(None);
        error_lbl.add_css_class("keyring-error-label");
        error_lbl.set_xalign(0.0);
        error_lbl.set_wrap(true);
        error_lbl.set_visible(false);
        box_root.append(&error_lbl);

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        footer.set_halign(gtk::Align::End);
        let cancel_btn = gtk::Button::with_label("取消");
        cancel_btn.add_css_class("w11-btn-std");
        let save_btn = gtk::Button::with_label("保存凭据");
        save_btn.add_css_class("w11-btn-accent");
        footer.append(&cancel_btn);
        footer.append(&save_btn);
        box_root.append(&footer);

        dialog.set_child(Some(&box_root));

        {
            let d = dialog.clone();
            cancel_btn.connect_clicked(move |_| d.close());
        }
        {
            let weak = Rc::downgrade(self);
            let d = dialog.clone();
            let col_path = col.path;
            let err_c = error_lbl.clone();
            save_btn.connect_clicked(move |btn| {
                let label = label_entry.text().trim().to_string();
                let secret = secret_entry.text().to_string();
                if label.is_empty() {
                    err_c.set_text("请输入凭据名称");
                    err_c.set_visible(true);
                    return;
                }
                if secret.is_empty() {
                    err_c.set_text("请输入密钥或密码");
                    err_c.set_visible(true);
                    return;
                }
                err_c.set_visible(false);
                let mut attributes = HashMap::new();
                let user = user_entry.text().trim().to_string();
                if !user.is_empty() {
                    attributes.insert("username".into(), user);
                }
                let service = service_entry.text().trim().to_string();
                if !service.is_empty() {
                    attributes.insert("service".into(), service);
                }
                let schema = match cat_dd.selected() {
                    1 => "org.papapad.Secret.Token",
                    2 => "org.freedesktop.NetworkManager.Connection",
                    _ => "org.freedesktop.Secret.Generic",
                };
                attributes.insert("xdg:schema".into(), schema.into());

                btn.set_sensitive(false);
                let btn_done = btn.clone();
                let d_done = d.clone();
                let err_done = err_c.clone();
                let weak_done = weak.clone();
                keyring::spawn_op(
                    keyring::create_item(col_path.clone(), label, secret, attributes),
                    move |res| {
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(_) => {
                                d_done.close();
                                if let Some(ui) = weak_done.upgrade() {
                                    (ui.on_toast)("已保存凭据");
                                    ui.refresh();
                                }
                            }
                            Err(err) => {
                                err_done.set_text(&err);
                                err_done.set_visible(true);
                            }
                        }
                    },
                );
            });
        }

        dialog.present();
    }
}

fn form_field(label: &str, widget: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let lbl = gtk::Label::new(Some(label));
    lbl.add_css_class("settings-row-desc");
    lbl.set_xalign(0.0);
    row.append(&lbl);
    row.append(widget);
    row
}

fn status_card(title: &str, desc: &str) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    card.add_css_class("settings-card");
    card.add_css_class("settings-card-pad");
    let t = gtk::Label::new(Some(title));
    t.add_css_class("settings-row-title");
    t.set_xalign(0.0);
    let d = gtk::Label::new(Some(desc));
    d.add_css_class("settings-row-desc");
    d.set_xalign(0.0);
    d.set_wrap(true);
    card.append(&t);
    card.append(&d);
    card
}

fn copy_to_clipboard(text: &str) {
    if let Some(display) = gtk::gdk::Display::default() {
        display.clipboard().set_text(text);
    }
}

fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

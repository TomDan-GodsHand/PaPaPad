//! PaPaPad 包管理与软件中心（独立进程）：`papapad --store`。
//!
//! 对齐用户指定的 Win11 Fluent 2 参考布局：
//! - 顶部命令栏：A4（歪嘴吃豆人）涂鸦图标 + 品牌标题 + 同步状态 + 刷新索引 + 任务队列 Popover
//! - 左侧聚焦 NavigationView：搜索新包 / 已安装 / 待更新 + 底部源状态
//! - 右侧 Mica 画布：表格式卡片列表、KPI 卡片、批量卸载条、详情模态弹窗
//! - 后端对接真实 `pacman` + `paru`（AUR），全部命令在后台线程执行并通过 `async_channel` 回传。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use tracing::warn;

use crate::backend::pkg::{
    self, PacmanRepo, PkgDetail, PkgItem, PkgSource, PkgTaskKind, SearchSource, TaskEvent,
};
use crate::core::config::{Config, config_path, style_path};
use crate::core::theme::{build_accent_css, resolve_theme_class};
use crate::ui::dock::build_store_icon;

pub fn run() {
    let app = gtk::Application::builder()
        .application_id("io.github.tomdan.papapad.store")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(build_ui);
    let _ = app.run_with_args(&["papapad-store"]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StorePage {
    Search,
    Installed,
    Updates,
    Repos,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstalledFilter {
    All,
    Upgradable,
    Official,
    Aur,
    Orphan,
}

struct TaskRecord {
    id: u64,
    title: String,
    cmd: String,
    running: bool,
    ok: Option<bool>,
    logs: Vec<String>,
}

enum StoreEvent {
    InstalledLoaded(Result<Vec<PkgItem>, String>),
    UpdatesLoaded(Result<Vec<(String, String, String, PkgSource)>, String>),
    ReposLoaded(Result<Vec<PacmanRepo>, String>),
    SearchLoaded {
        seq: u64,
        result: Result<Vec<PkgItem>, String>,
    },
    DetailLoaded {
        pkg: PkgItem,
        result: Result<PkgDetail, String>,
    },
    Task(TaskEvent),
}

struct StoreCtx {
    window: gtk::ApplicationWindow,
    event_tx: async_channel::Sender<StoreEvent>,

    active_page: Cell<StorePage>,
    search_source: Cell<SearchSource>,
    search_sort_name: Cell<bool>,
    search_gen: Cell<u64>,
    search_debounce_gen: Cell<u64>,
    installed_filter: Cell<InstalledFilter>,

    installed_items: RefCell<Vec<PkgItem>>,
    search_items: RefCell<Vec<PkgItem>>,
    repos: RefCell<Vec<PacmanRepo>>,
    updates_map: RefCell<HashMap<String, String>>,
    selected_ids: RefCell<HashSet<String>>,
    active_pkg_ids: RefCell<HashSet<String>>,
    tasks: RefCell<Vec<TaskRecord>>,
    next_task_id: Cell<u64>,

    // Top bar
    sync_status_label: gtk::Label,
    queue_badge: gtk::Label,
    queue_list: gtk::Box,

    // Sidebar
    paned: gtk::Paned,
    last_expanded_width: Cell<i32>,
    sidebar_collapsed: Cell<bool>,
    sidebar: gtk::Box,
    nav_buttons: RefCell<Vec<(StorePage, gtk::Button)>>,
    nav_labels: Vec<gtk::Label>,
    nav_installed_badge: gtk::Label,
    nav_updates_badge: gtk::Label,
    nav_repos_badge: gtk::Label,
    repo_info: gtk::Box,
    stack: gtk::Stack,

    // Search page
    main_search_entry: gtk::Entry,
    search_count_label: gtk::Label,
    search_src_buttons: RefCell<Vec<(SearchSource, gtk::Button)>>,
    search_list_box: gtk::Box,

    // Installed page
    inst_filter_entry: gtk::SearchEntry,
    inst_filter_buttons: RefCell<Vec<(InstalledFilter, gtk::Button)>>,
    inst_update_all_btn: gtk::Button,
    kpi_total: gtk::Label,
    kpi_updates: gtk::Label,
    kpi_aur: gtk::Label,
    kpi_tasks: gtk::Label,
    batch_bar: gtk::Box,
    batch_label: gtk::Label,
    inst_list_box: gtk::Box,

    // Updates page
    updates_update_all_btn: gtk::Button,
    updates_list_box: gtk::Box,

    // Repos page
    preset_archlinuxcn_btn: gtk::Button,
    repos_list_box: gtk::Box,
}

impl StoreCtx {
    fn switch_page(self: &Rc<Self>, page: StorePage) {
        self.active_page.set(page);
        let name = match page {
            StorePage::Search => "search",
            StorePage::Installed => "installed",
            StorePage::Updates => "updates",
            StorePage::Repos => "repos",
        };
        self.stack.set_visible_child_name(name);
        for (p, btn) in self.nav_buttons.borrow().iter() {
            if *p == page {
                btn.add_css_class("is-active");
            } else {
                btn.remove_css_class("is-active");
            }
        }
    }

    fn toggle_sidebar(&self) {
        if self.sidebar_collapsed.get() {
            let w = self.last_expanded_width.get().clamp(160, 360);
            self.apply_sidebar_collapsed(false);
            self.paned.set_position(w);
        } else {
            let cur = self.paned.position();
            if cur >= 120 {
                self.last_expanded_width.set(cur.clamp(160, 360));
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
            for lbl in &self.nav_labels {
                lbl.set_visible(false);
            }
            self.nav_installed_badge.set_visible(false);
            self.nav_updates_badge.set_visible(false);
            self.nav_repos_badge.set_visible(false);
            self.repo_info.set_visible(false);
        } else {
            self.sidebar.remove_css_class("is-collapsed");
            for lbl in &self.nav_labels {
                lbl.set_visible(true);
            }
            self.nav_installed_badge.set_visible(true);
            self.nav_repos_badge.set_visible(true);
            self.nav_updates_badge
                .set_visible(!self.updates_map.borrow().is_empty());
            self.repo_info.set_visible(true);
        }
    }

    fn installed_version_map(&self) -> HashMap<String, String> {
        self.installed_items
            .borrow()
            .iter()
            .map(|item| (item.id.clone(), item.version.clone()))
            .collect()
    }

    fn refresh_all_data(self: &Rc<Self>) {
        self.sync_status_label.set_text("正在同步本地包与更新状态…");
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let inst = pkg::load_installed();
            let _ = tx.send_blocking(StoreEvent::InstalledLoaded(inst));
            let repos = pkg::load_pacman_repos();
            let _ = tx.send_blocking(StoreEvent::ReposLoaded(repos));
            let upd = pkg::check_updates();
            let _ = tx.send_blocking(StoreEvent::UpdatesLoaded(upd));
        });
    }

    fn trigger_search(self: &Rc<Self>) {
        let query = self.main_search_entry.text().to_string();
        let filter = self.search_source.get();
        let inst_map = self.installed_version_map();
        let seq = self.search_gen.get().wrapping_add(1);
        self.search_gen.set(seq);
        self.search_count_label.set_text("检索中…");

        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let result = pkg::search_packages(&query, filter, &inst_map);
            let _ = tx.send_blocking(StoreEvent::SearchLoaded { seq, result });
        });
    }

    fn start_task(self: &Rc<Self>, title: String, kind: PkgTaskKind, pkgs: Vec<(String, PkgSource)>) {
        let task_id = self.next_task_id.get().wrapping_add(1);
        self.next_task_id.set(task_id);
        for (id, _) in &pkgs {
            self.active_pkg_ids.borrow_mut().insert(id.clone());
        }
        let tx_outer = self.event_tx.clone();
        let (tx_task, rx_task) = async_channel::unbounded::<TaskEvent>();
        glib::spawn_future_local(async move {
            while let Ok(ev) = rx_task.recv().await {
                let _ = tx_outer.send(StoreEvent::Task(ev)).await;
            }
        });
        pkg::run_pkg_task(task_id, title, kind, pkgs, tx_task);
        self.render_all_lists();
        self.render_queue();
    }

    fn start_repo_task(
        self: &Rc<Self>,
        title: String,
        new_conf: String,
        post_install_keyring: Option<String>,
    ) {
        let task_id = self.next_task_id.get().wrapping_add(1);
        self.next_task_id.set(task_id);
        let tx_outer = self.event_tx.clone();
        let (tx_task, rx_task) = async_channel::unbounded::<TaskEvent>();
        glib::spawn_future_local(async move {
            while let Ok(ev) = rx_task.recv().await {
                let _ = tx_outer.send(StoreEvent::Task(ev)).await;
            }
        });
        pkg::run_repo_change_task(task_id, title, new_conf, post_install_keyring, tx_task);
        self.render_queue();
    }

    fn add_repo_flow(
        self: &Rc<Self>,
        name: &str,
        server: &str,
        sig_level: Option<&str>,
        post_install_keyring: Option<String>,
    ) {
        let current = match std::fs::read_to_string("/etc/pacman.conf") {
            Ok(text) => text,
            Err(error) => {
                self.sync_status_label
                    .set_text(&format!("读取 /etc/pacman.conf 失败：{error}"));
                return;
            }
        };
        match pkg::append_pacman_repo(&current, name, server, sig_level) {
            Ok(new_conf) => {
                let title = format!("添加软件源 [{name}]");
                self.start_repo_task(title, new_conf, post_install_keyring);
            }
            Err(error) => {
                self.sync_status_label.set_text(&error);
            }
        }
    }

    fn confirm_and_remove_repo(self: &Rc<Self>, repo_name: String) {
        let dialog = gtk::AlertDialog::builder()
            .message("确认删除软件源")
            .detail(&format!(
                "确定从 /etc/pacman.conf 中删除软件源 [{repo_name}] 吗？\n修改前会自动备份到 /etc/pacman.conf.papapad.bak。"
            ))
            .buttons(["取消", "确认删除"])
            .cancel_button(0)
            .default_button(1)
            .build();
        let weak = Rc::downgrade(self);
        dialog.choose(Some(&self.window), gtk::gio::Cancellable::NONE, move |res| {
            if let Ok(1) = res {
                if let Some(ctx) = weak.upgrade() {
                    let current = match std::fs::read_to_string("/etc/pacman.conf") {
                        Ok(text) => text,
                        Err(error) => {
                            ctx.sync_status_label
                                .set_text(&format!("读取 /etc/pacman.conf 失败：{error}"));
                            return;
                        }
                    };
                    match pkg::remove_pacman_repo(&current, &repo_name) {
                        Ok(new_conf) => {
                            ctx.start_repo_task(
                                format!("删除软件源 [{repo_name}]"),
                                new_conf,
                                None,
                            );
                        }
                        Err(error) => {
                            ctx.sync_status_label.set_text(&error);
                        }
                    }
                }
            }
        });
    }

    fn confirm_and_remove(self: &Rc<Self>, ids: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        let msg = if ids.len() == 1 {
            format!("确定卸载软件包 {} 吗？\n将执行 pacman -Rns 清理无用依赖。", ids[0])
        } else {
            format!(
                "确定批量卸载选中的 {} 个软件包吗？\n{}",
                ids.len(),
                ids.join("、")
            )
        };
        let dialog = gtk::AlertDialog::builder()
            .message("确认卸载")
            .detail(&msg)
            .buttons(["取消", "确认卸载"])
            .cancel_button(0)
            .default_button(1)
            .build();
        let weak = Rc::downgrade(self);
        dialog.choose(Some(&self.window), gtk::gio::Cancellable::NONE, move |res| {
            if let Ok(1) = res {
                if let Some(ctx) = weak.upgrade() {
                    let title = if ids.len() == 1 {
                        format!("卸载 {}", ids[0])
                    } else {
                        format!("批量卸载 {} 个包", ids.len())
                    };
                    let pkgs = ids
                        .into_iter()
                        .map(|id| (id, PkgSource::Official(String::new())))
                        .collect();
                    ctx.start_task(title, PkgTaskKind::Remove, pkgs);
                    ctx.selected_ids.borrow_mut().clear();
                }
            }
        });
    }

    fn open_detail(self: &Rc<Self>, item: PkgItem) {
        self.sync_status_label
            .set_text(&format!("正在加载 {} 详情…", item.id));
        let tx = self.event_tx.clone();
        let pkg_clone = item.clone();
        std::thread::spawn(move || {
            let result = pkg::fetch_detail(&pkg_clone.id, &pkg_clone.source, pkg_clone.installed);
            let _ = tx.send_blocking(StoreEvent::DetailLoaded {
                pkg: pkg_clone,
                result,
            });
        });
    }

    fn show_detail_dialog(self: &Rc<Self>, item: PkgItem, detail: PkgDetail) {
        let win = gtk::Window::builder()
            .transient_for(&self.window)
            .modal(true)
            .title(&item.id)
            .default_width(580)
            .default_height(460)
            .build();
        win.add_css_class("store-dialog");
        let cfg = load_config_silent();
        win.add_css_class(resolve_theme_class(cfg.theme.scheme));

        let root = gtk::Box::new(gtk::Orientation::Vertical, 14);
        root.add_css_class("store-dialog-body");

        // Header row
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 14);

        let title_col = gtk::Box::new(gtk::Orientation::Vertical, 4);
        title_col.set_hexpand(true);
        let name_lbl = gtk::Label::new(Some(&item.id));
        name_lbl.add_css_class("store-detail-title");
        name_lbl.set_xalign(0.0);

        let tag_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let src_lbl = gtk::Label::new(Some(item.source.label()));
        src_lbl.add_css_class("store-source-badge");
        if item.source.is_official() {
            src_lbl.add_css_class("is-official");
        } else {
            src_lbl.add_css_class("is-aur");
        }
        tag_row.append(&src_lbl);
        if item.installed {
            let inst_lbl = gtk::Label::new(Some("已安装"));
            inst_lbl.add_css_class("store-status-installed");
            tag_row.append(&inst_lbl);
        }
        if item.has_update() {
            let upd_lbl = gtk::Label::new(Some("可升级"));
            upd_lbl.add_css_class("store-status-update");
            tag_row.append(&upd_lbl);
        }
        title_col.append(&name_lbl);
        title_col.append(&tag_row);

        let action_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        action_box.set_valign(gtk::Align::Center);
        if item.installed {
            if item.has_update() {
                let up_btn = gtk::Button::with_label("升级");
                up_btn.add_css_class("w11-btn-accent");
                let weak = Rc::downgrade(self);
                let win_c = win.clone();
                let id_c = item.id.clone();
                let src_c = item.source.clone();
                up_btn.connect_clicked(move |_| {
                    if let Some(ctx) = weak.upgrade() {
                        ctx.start_task(
                            format!("升级 {id_c}"),
                            PkgTaskKind::Update,
                            vec![(id_c.clone(), src_c.clone())],
                        );
                    }
                    win_c.close();
                });
                action_box.append(&up_btn);
            }
            let rm_btn = gtk::Button::with_label("卸载");
            rm_btn.add_css_class("store-btn-danger");
            let weak = Rc::downgrade(self);
            let win_c = win.clone();
            let id_c = item.id.clone();
            rm_btn.connect_clicked(move |_| {
                win_c.close();
                if let Some(ctx) = weak.upgrade() {
                    ctx.confirm_and_remove(vec![id_c.clone()]);
                }
            });
            action_box.append(&rm_btn);
        } else {
            let inst_btn = gtk::Button::with_label("一键安装");
            inst_btn.add_css_class("w11-btn-accent");
            let weak = Rc::downgrade(self);
            let win_c = win.clone();
            let id_c = item.id.clone();
            let src_c = item.source.clone();
            inst_btn.connect_clicked(move |_| {
                if let Some(ctx) = weak.upgrade() {
                    ctx.start_task(
                        format!("安装 {id_c}"),
                        PkgTaskKind::Install,
                        vec![(id_c.clone(), src_c.clone())],
                    );
                }
                win_c.close();
            });
            action_box.append(&inst_btn);
        }

        head.append(&title_col);
        head.append(&action_box);
        root.append(&head);

        // Description
        let desc_lbl = gtk::Label::new(Some(&detail.desc));
        desc_lbl.add_css_class("store-detail-desc");
        desc_lbl.set_xalign(0.0);
        desc_lbl.set_wrap(true);
        root.append(&desc_lbl);

        // AUR warning
        if !item.source.is_official() {
            let warn_box = gtk::Label::new(Some(
                "提示：该包来自社区维护的 AUR 仓库，安装将通过 paru 调用 pkexec 提权构建。",
            ));
            warn_box.add_css_class("store-aur-banner");
            warn_box.set_xalign(0.0);
            warn_box.set_wrap(true);
            root.append(&warn_box);
        }

        // KV grid
        let kv = gtk::Grid::new();
        kv.add_css_class("store-kv-card");
        kv.set_column_spacing(18);
        kv.set_row_spacing(10);
        kv.set_column_homogeneous(true);
        let ver_text = match item.latest_version.as_deref() {
            Some(latest) if latest != detail.version && !latest.is_empty() => {
                format!("{} → {latest}", detail.version)
            }
            _ => detail.version.clone(),
        };
        for (idx, (k, v)) in [
            ("维护者 / 打包者", detail.packager.as_str()),
            ("许可证", detail.license.as_str()),
            ("版本", ver_text.as_str()),
            ("体积", detail.size.as_str()),
        ]
        .iter()
        .enumerate()
        {
            let cell = gtk::Box::new(gtk::Orientation::Vertical, 2);
            let kl = gtk::Label::new(Some(k));
            kl.add_css_class("store-kv-label");
            kl.set_xalign(0.0);
            let vl = gtk::Label::new(Some(v));
            vl.add_css_class("store-kv-value");
            vl.set_xalign(0.0);
            vl.set_ellipsize(gtk::pango::EllipsizeMode::End);
            cell.append(&kl);
            cell.append(&vl);
            kv.attach(&cell, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
        }
        root.append(&kv);

        // CLI command box
        let cmd_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        cmd_box.add_css_class("store-cmd-box");
        let cmd_lbl = gtk::Label::new(Some(&detail.cli_cmd));
        cmd_lbl.add_css_class("store-mono");
        cmd_lbl.set_xalign(0.0);
        cmd_lbl.set_hexpand(true);
        cmd_lbl.set_selectable(true);
        let copy_btn = gtk::Button::with_label("复制");
        copy_btn.add_css_class("w11-btn-std");
        let cmd_c = detail.cli_cmd.clone();
        copy_btn.connect_clicked(move |_| {
            if let Some(display) = gtk::gdk::Display::default() {
                display.clipboard().set_text(&cmd_c);
            }
        });
        cmd_box.append(&cmd_lbl);
        cmd_box.append(&copy_btn);
        root.append(&cmd_box);

        // Deps
        if !detail.deps.is_empty() {
            let dep_title = gtk::Label::new(Some(&format!("依赖项（{}）", detail.deps.len())));
            dep_title.add_css_class("settings-group-label");
            dep_title.set_xalign(0.0);
            root.append(&dep_title);

            let flow = gtk::FlowBox::new();
            flow.set_selection_mode(gtk::SelectionMode::None);
            flow.set_column_spacing(6);
            flow.set_row_spacing(6);
            for dep in detail.deps.iter().take(24) {
                let chip = gtk::Label::new(Some(dep));
                chip.add_css_class("store-dep-chip");
                flow.insert(&chip, -1);
            }
            root.append(&flow);
        }

        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scrolled.set_child(Some(&root));
        win.set_child(Some(&scrolled));
        win.present();
    }

    fn apply_updates_to_items(&self) {
        let updates = self.updates_map.borrow();
        for item in self.installed_items.borrow_mut().iter_mut() {
            item.latest_version = updates.get(&item.id).cloned();
        }
        for item in self.search_items.borrow_mut().iter_mut() {
            if let Some(latest) = updates.get(&item.id) {
                item.installed = true;
                item.latest_version = Some(latest.clone());
            }
        }
    }

    fn update_badges_and_kpis(&self) {
        let inst = self.installed_items.borrow();
        let total = inst.iter().filter(|p| !p.orphan).count();
        let aur_count = inst.iter().filter(|p| !p.source.is_official()).count();
        let upd_count = self.updates_map.borrow().len();
        let running_count = self.tasks.borrow().iter().filter(|t| t.running).count();

        self.nav_installed_badge.set_text(&total.to_string());
        self.nav_updates_badge.set_text(&upd_count.to_string());
        self.nav_updates_badge
            .set_visible(upd_count > 0 && !self.sidebar_collapsed.get());
        self.nav_repos_badge
            .set_text(&self.repos.borrow().len().to_string());

        self.kpi_total.set_text(&total.to_string());
        self.kpi_updates.set_text(&upd_count.to_string());
        self.kpi_aur.set_text(&aur_count.to_string());
        self.kpi_tasks.set_text(&running_count.to_string());

        let up_label = format!("全部升级 ({upd_count})");
        self.inst_update_all_btn.set_label(&up_label);
        self.inst_update_all_btn.set_sensitive(upd_count > 0 && running_count == 0);
        self.updates_update_all_btn.set_label(&up_label);
        self.updates_update_all_btn
            .set_sensitive(upd_count > 0 && running_count == 0);

        let badge_num = if running_count > 0 {
            running_count
        } else {
            upd_count
        };
        self.queue_badge.set_text(&badge_num.to_string());
        self.queue_badge.set_visible(badge_num > 0);

        let sel_len = self.selected_ids.borrow().len();
        self.batch_bar.set_visible(sel_len > 0);
        self.batch_label
            .set_text(&format!("已选择 {sel_len} 个软件包"));
    }

    fn render_all_lists(self: &Rc<Self>) {
        self.update_badges_and_kpis();
        self.render_search_list();
        self.render_installed_list();
        self.render_updates_list();
        self.render_repos_list();
    }

    fn render_repos_list(self: &Rc<Self>) {
        clear_box(&self.repos_list_box);
        let repos = self.repos.borrow().clone();
        let has_archlinuxcn = repos.iter().any(|r| r.name == "archlinuxcn");
        self.preset_archlinuxcn_btn
            .set_label(if has_archlinuxcn { "已添加" } else { "一键添加" });
        self.preset_archlinuxcn_btn
            .set_sensitive(!has_archlinuxcn);

        if repos.is_empty() {
            self.repos_list_box.append(&empty_state_box(
                "network-server-symbolic",
                "未读取到任何软件源",
                "请检查 /etc/pacman.conf 权限或内容。",
            ));
            return;
        }

        let head = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        head.add_css_class("store-list-head");
        let h1 = gtk::Label::new(Some("软件源"));
        h1.set_size_request(140, -1);
        h1.set_xalign(0.0);
        let h2 = gtk::Label::new(Some("地址 / 配置"));
        h2.set_hexpand(true);
        h2.set_xalign(0.0);
        let h3 = gtk::Label::new(Some("类型"));
        h3.set_size_request(90, -1);
        h3.set_xalign(0.0);
        let h4 = gtk::Label::new(Some("操作"));
        h4.set_size_request(86, -1);
        h4.set_xalign(1.0);
        head.append(&h1);
        head.append(&h2);
        head.append(&h3);
        head.append(&h4);
        self.repos_list_box.append(&head);

        for repo in repos {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row.add_css_class("store-pkg-row");

            let name_lbl = gtk::Label::new(Some(&format!("[{}]", repo.name)));
            name_lbl.add_css_class("store-mono");
            name_lbl.set_size_request(140, -1);
            name_lbl.set_xalign(0.0);
            name_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);

            let addr_col = gtk::Box::new(gtk::Orientation::Vertical, 2);
            addr_col.set_hexpand(true);
            let primary_addr = if !repo.servers.is_empty() {
                repo.servers.join(" , ")
            } else if let Some(inc) = repo.include.as_deref() {
                format!("Include = {inc}")
            } else {
                "—".into()
            };
            let addr_lbl = gtk::Label::new(Some(&primary_addr));
            addr_lbl.add_css_class("store-pkg-desc");
            addr_lbl.set_xalign(0.0);
            addr_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
            addr_col.append(&addr_lbl);
            if let Some(sig) = repo.sig_level.as_deref() {
                let sig_lbl = gtk::Label::new(Some(&format!("SigLevel = {sig}")));
                sig_lbl.add_css_class("store-pkg-id");
                sig_lbl.set_xalign(0.0);
                addr_col.append(&sig_lbl);
            }

            let kind_wrap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            kind_wrap.set_size_request(90, -1);
            let kind_lbl = gtk::Label::new(Some(if repo.protected {
                "系统内置"
            } else if repo.managed_by_papapad {
                "手动添加"
            } else {
                "第三方源"
            }));
            kind_lbl.add_css_class("store-source-badge");
            if repo.protected {
                kind_lbl.add_css_class("is-official");
            } else {
                kind_lbl.add_css_class("is-aur");
            }
            kind_lbl.set_valign(gtk::Align::Center);
            kind_wrap.append(&kind_lbl);

            let act_wrap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            act_wrap.set_size_request(86, -1);
            act_wrap.set_halign(gtk::Align::End);
            act_wrap.set_valign(gtk::Align::Center);
            if repo.protected {
                let prot = gtk::Label::new(Some("内置保护"));
                prot.add_css_class("settings-row-desc");
                act_wrap.append(&prot);
            } else {
                let rm_btn = gtk::Button::with_label("删除");
                rm_btn.add_css_class("store-btn-danger");
                let weak = Rc::downgrade(self);
                let name_c = repo.name.clone();
                rm_btn.connect_clicked(move |_| {
                    if let Some(ctx) = weak.upgrade() {
                        ctx.confirm_and_remove_repo(name_c.clone());
                    }
                });
                act_wrap.append(&rm_btn);
            }

            row.append(&name_lbl);
            row.append(&addr_col);
            row.append(&kind_wrap);
            row.append(&act_wrap);
            self.repos_list_box.append(&row);
        }
    }

    fn render_search_list(self: &Rc<Self>) {
        clear_box(&self.search_list_box);
        let mut items = self.search_items.borrow().clone();
        if self.search_sort_name.get() {
            items.sort_by(|a, b| a.id.to_lowercase().cmp(&b.id.to_lowercase()));
        }
        self.search_count_label
            .set_text(&format!("找到 {} 个包", items.len()));

        if items.is_empty() {
            self.search_list_box.append(&empty_state_box(
                "system-search-symbolic",
                "没有找到匹配的软件包",
                "试试更换关键词，或切换来源筛选（全部源 / 官方仓库 / AUR）。",
            ));
            return;
        }

        self.search_list_box.append(&table_header(false, "操作"));
        for item in items {
            self.search_list_box
                .append(&self.build_pkg_row(item, false, false));
        }
    }

    fn render_installed_list(self: &Rc<Self>) {
        clear_box(&self.inst_list_box);
        let filter = self.installed_filter.get();
        let q = self.inst_filter_entry.text().trim().to_lowercase();

        let items: Vec<PkgItem> = self
            .installed_items
            .borrow()
            .iter()
            .filter(|p| match filter {
                InstalledFilter::All => !p.orphan,
                InstalledFilter::Upgradable => p.has_update(),
                InstalledFilter::Official => p.source.is_official() && !p.orphan,
                InstalledFilter::Aur => !p.source.is_official(),
                InstalledFilter::Orphan => p.orphan,
            })
            .filter(|p| {
                q.is_empty()
                    || p.id.to_lowercase().contains(&q)
                    || p.desc.to_lowercase().contains(&q)
            })
            .cloned()
            .collect();

        if items.is_empty() {
            self.inst_list_box.append(&empty_state_box(
                "package-x-generic-symbolic",
                "暂无符合条件的已安装包",
                "可以切换筛选标签，或前往「搜索新包」安装软件。",
            ));
            return;
        }

        self.inst_list_box.append(&table_header(true, "管理"));
        for item in items {
            self.inst_list_box
                .append(&self.build_pkg_row(item, true, true));
        }
    }

    fn render_updates_list(self: &Rc<Self>) {
        clear_box(&self.updates_list_box);
        let updates = self.updates_map.borrow();
        let items: Vec<PkgItem> = self
            .installed_items
            .borrow()
            .iter()
            .filter(|p| updates.contains_key(&p.id))
            .cloned()
            .collect();
        drop(updates);

        if items.is_empty() {
            self.updates_list_box.append(&empty_state_box(
                "emblem-ok-symbolic",
                "全部软件包均已是最新版本",
                "点击「重新检查更新」或顶栏「刷新索引」同步仓库状态。",
            ));
            return;
        }

        self.updates_list_box.append(&table_header(false, "操作"));
        for item in items {
            self.updates_list_box
                .append(&self.build_pkg_row(item, false, true));
        }
    }

    fn render_queue(&self) {
        clear_box(&self.queue_list);
        let tasks = self.tasks.borrow();
        if tasks.is_empty() {
            let lbl = gtk::Label::new(Some("当前没有执行中或历史任务"));
            lbl.add_css_class("settings-row-desc");
            lbl.set_margin_top(12);
            lbl.set_margin_bottom(12);
            self.queue_list.append(&lbl);
            return;
        }
        for task in tasks.iter().take(6) {
            let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
            card.add_css_class("store-queue-item");

            let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let title = gtk::Label::new(Some(&task.title));
            title.add_css_class("settings-row-title");
            title.set_xalign(0.0);
            title.set_hexpand(true);
            let state_text = if task.running {
                "执行中…"
            } else if task.ok == Some(true) {
                "完成"
            } else {
                "失败"
            };
            let state_lbl = gtk::Label::new(Some(state_text));
            state_lbl.add_css_class(if task.running {
                "store-status-update"
            } else if task.ok == Some(true) {
                "store-status-installed"
            } else {
                "store-status-error"
            });
            top.append(&title);
            top.append(&state_lbl);

            let cmd = gtk::Label::new(Some(&task.cmd));
            cmd.add_css_class("store-pkg-id");
            cmd.set_xalign(0.0);
            cmd.set_ellipsize(gtk::pango::EllipsizeMode::End);

            card.append(&top);
            card.append(&cmd);

            if !task.logs.is_empty() {
                let tail: String = task
                    .logs
                    .iter()
                    .rev()
                    .take(6)
                    .rev()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n");
                let log_lbl = gtk::Label::new(Some(&tail));
                log_lbl.add_css_class("store-log-box");
                log_lbl.set_xalign(0.0);
                log_lbl.set_wrap(true);
                log_lbl.set_selectable(true);
                card.append(&log_lbl);
            }

            self.queue_list.append(&card);
        }
    }

    fn build_pkg_row(
        self: &Rc<Self>,
        item: PkgItem,
        show_check: bool,
        show_manage_extras: bool,
    ) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("store-pkg-row");
        let is_selected = self.selected_ids.borrow().contains(&item.id);
        if is_selected {
            row.add_css_class("is-selected");
        }

        if show_check {
            let cb = gtk::CheckButton::new();
            cb.set_active(is_selected);
            cb.set_valign(gtk::Align::Center);
            let weak = Rc::downgrade(self);
            let id_c = item.id.clone();
            cb.connect_toggled(move |btn| {
                if let Some(ctx) = weak.upgrade() {
                    if btn.is_active() {
                        ctx.selected_ids.borrow_mut().insert(id_c.clone());
                    } else {
                        ctx.selected_ids.borrow_mut().remove(&id_c);
                    }
                    ctx.update_badges_and_kpis();
                }
            });
            row.append(&cb);
        }

        // Clickable main info area
        let main_btn = gtk::Button::new();
        main_btn.add_css_class("store-row-main-btn");
        main_btn.set_hexpand(true);

        let meta = gtk::Box::new(gtk::Orientation::Vertical, 2);
        meta.set_hexpand(true);

        let title_line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let name_lbl = gtk::Label::new(Some(&item.id));
        name_lbl.add_css_class("store-pkg-name");
        name_lbl.set_xalign(0.0);
        name_lbl.set_valign(gtk::Align::Center);
        title_line.append(&name_lbl);

        let src_lbl = gtk::Label::new(Some(item.source.label()));
        src_lbl.add_css_class("store-source-badge");
        if item.source.is_official() {
            src_lbl.add_css_class("is-official");
        } else {
            src_lbl.add_css_class("is-aur");
        }
        src_lbl.set_valign(gtk::Align::Center);
        title_line.append(&src_lbl);

        if item.orphan {
            let orphan_lbl = gtk::Label::new(Some("孤儿包"));
            orphan_lbl.add_css_class("store-status-error");
            orphan_lbl.set_valign(gtk::Align::Center);
            title_line.append(&orphan_lbl);
        } else if item.has_update() {
            let upd_lbl = gtk::Label::new(Some("可升级"));
            upd_lbl.add_css_class("store-status-update");
            upd_lbl.set_valign(gtk::Align::Center);
            title_line.append(&upd_lbl);
        } else if item.installed {
            let inst_lbl = gtk::Label::new(Some("已安装"));
            inst_lbl.add_css_class("store-status-installed");
            inst_lbl.set_valign(gtk::Align::Center);
            title_line.append(&inst_lbl);
        }

        let sub_line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let size_text = if !item.votes_or_info.is_empty() && !item.installed {
            item.votes_or_info.as_str()
        } else {
            item.size.as_str()
        };
        if !size_text.is_empty() && size_text != "—" {
            let size_lbl = gtk::Label::new(Some(size_text));
            size_lbl.add_css_class("store-pkg-size");
            size_lbl.set_xalign(0.0);
            sub_line.append(&size_lbl);
        }

        let desc_lbl = gtk::Label::new(Some(if item.desc.is_empty() {
            "无描述"
        } else {
            item.desc.as_str()
        }));
        desc_lbl.add_css_class("store-pkg-desc");
        desc_lbl.set_xalign(0.0);
        desc_lbl.set_hexpand(true);
        desc_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        sub_line.append(&desc_lbl);

        meta.append(&title_line);
        meta.append(&sub_line);
        main_btn.set_child(Some(&meta));

        {
            let weak = Rc::downgrade(self);
            let item_c = item.clone();
            main_btn.connect_clicked(move |_| {
                if let Some(ctx) = weak.upgrade() {
                    ctx.open_detail(item_c.clone());
                }
            });
        }
        row.append(&main_btn);

        // Version column
        let ver_col = gtk::Box::new(gtk::Orientation::Vertical, 1);
        ver_col.set_size_request(128, -1);
        ver_col.set_valign(gtk::Align::Center);
        let ver_lbl = gtk::Label::new(Some(&item.version));
        ver_lbl.add_css_class("store-mono");
        ver_lbl.set_xalign(0.0);
        ver_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        ver_col.append(&ver_lbl);
        if let Some(latest) = item.latest_version.as_deref() {
            if latest != item.version && !latest.is_empty() {
                let up_lbl = gtk::Label::new(Some(&format!("→ {latest}")));
                up_lbl.add_css_class("store-ver-up");
                up_lbl.set_xalign(0.0);
                up_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
                ver_col.append(&up_lbl);
            }
        }
        row.append(&ver_col);

        // Actions column
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        actions.set_size_request(132, -1);
        actions.set_halign(gtk::Align::End);
        actions.set_valign(gtk::Align::Center);

        if self.active_pkg_ids.borrow().contains(&item.id) {
            let busy = gtk::Button::with_label("执行中…");
            busy.add_css_class("w11-btn-std");
            busy.set_sensitive(false);
            actions.append(&busy);
        } else if !item.installed {
            let inst_btn = gtk::Button::with_label("安装");
            inst_btn.add_css_class("w11-btn-accent");
            let weak = Rc::downgrade(self);
            let id_c = item.id.clone();
            let src_c = item.source.clone();
            inst_btn.connect_clicked(move |_| {
                if let Some(ctx) = weak.upgrade() {
                    ctx.start_task(
                        format!("安装 {id_c}"),
                        PkgTaskKind::Install,
                        vec![(id_c.clone(), src_c.clone())],
                    );
                }
            });
            actions.append(&inst_btn);
        } else {
            if item.has_update() {
                let up_btn = gtk::Button::with_label("升级");
                up_btn.add_css_class("w11-btn-accent");
                let weak = Rc::downgrade(self);
                let id_c = item.id.clone();
                let src_c = item.source.clone();
                up_btn.connect_clicked(move |_| {
                    if let Some(ctx) = weak.upgrade() {
                        ctx.start_task(
                            format!("升级 {id_c}"),
                            PkgTaskKind::Update,
                            vec![(id_c.clone(), src_c.clone())],
                        );
                    }
                });
                actions.append(&up_btn);
            }
            if show_manage_extras {
                let rm_btn = gtk::Button::with_label("卸载");
                rm_btn.add_css_class("store-btn-danger");
                let weak = Rc::downgrade(self);
                let id_c = item.id.clone();
                rm_btn.connect_clicked(move |_| {
                    if let Some(ctx) = weak.upgrade() {
                        ctx.confirm_and_remove(vec![id_c.clone()]);
                    }
                });
                actions.append(&rm_btn);
            } else if !item.has_update() {
                let mgr_btn = gtk::Button::with_label("管理");
                mgr_btn.add_css_class("w11-btn-std");
                let weak = Rc::downgrade(self);
                let id_c = item.id.clone();
                mgr_btn.connect_clicked(move |_| {
                    if let Some(ctx) = weak.upgrade() {
                        ctx.inst_filter_entry.set_text(&id_c);
                        ctx.switch_page(StorePage::Installed);
                    }
                });
                actions.append(&mgr_btn);
            }
        }
        row.append(&actions);

        row
    }
}

fn build_ui(app: &gtk::Application) {
    let config = load_config_silent();
    if let Some(display) = gtk::gdk::Display::default() {
        let base_provider = gtk::CssProvider::new();
        let css_path = style_path();
        if css_path.is_file() {
            base_provider.load_from_path(&css_path);
        }
        gtk::style_context_add_provider_for_display(
            &display,
            &base_provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let accent_provider = gtk::CssProvider::new();
        accent_provider.load_from_string(&build_accent_css(&config.theme.accent));
        gtk::style_context_add_provider_for_display(
            &display,
            &accent_provider,
            gtk::STYLE_PROVIDER_PRIORITY_USER,
        );
    }

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("PaPaPad 包管理中心")
        .default_width(1060)
        .default_height(680)
        .build();
    window.add_css_class("store-window");
    window.add_css_class("settings-window");
    window.add_css_class(resolve_theme_class(config.theme.scheme));
    window.add_css_class(config.theme.material.css_class());

    let has_paru = pkg::has_paru();
    let (event_tx, event_rx) = async_channel::unbounded::<StoreEvent>();

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.set_hexpand(true);
    root.set_vexpand(true);

    // ── Top Command Bar ───────────────────────────────────────────────
    let topbar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    topbar.add_css_class("store-topbar");

    let sidebar_toggle_btn = gtk::Button::from_icon_name("open-menu-symbolic");
    sidebar_toggle_btn.add_css_class("f2-btn-subtle");
    sidebar_toggle_btn.set_valign(gtk::Align::Center);
    sidebar_toggle_btn.set_tooltip_text(Some("展开 / 收起导航栏"));

    let brand = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let icon_wrap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    icon_wrap.add_css_class("store-brand-icon");
    icon_wrap.set_valign(gtk::Align::Center);
    icon_wrap.append(&build_store_icon(22));
    let brand_title = gtk::Label::new(Some("包管理中心"));
    brand_title.add_css_class("store-brand-title");
    let brand_tag = gtk::Label::new(Some("pacman · AUR"));
    brand_tag.add_css_class("store-brand-tag");
    brand.append(&icon_wrap);
    brand.append(&brand_title);
    brand.append(&brand_tag);

    let sync_status_label = gtk::Label::new(Some("正在初始化…"));
    sync_status_label.add_css_class("settings-row-desc");
    sync_status_label.set_xalign(0.0);
    sync_status_label.set_hexpand(true);

    let refresh_btn = gtk::Button::with_label("刷新索引");
    refresh_btn.add_css_class("f2-btn-subtle");

    let queue_btn = gtk::MenuButton::new();
    queue_btn.add_css_class("f2-btn-subtle");
    let queue_btn_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let queue_icon = gtk::Image::from_icon_name("folder-download-symbolic");
    queue_icon.set_pixel_size(16);
    let queue_text = gtk::Label::new(Some("任务队列"));
    let queue_badge = gtk::Label::new(Some("0"));
    queue_badge.add_css_class("store-nav-badge");
    queue_badge.set_visible(false);
    queue_btn_box.append(&queue_icon);
    queue_btn_box.append(&queue_text);
    queue_btn_box.append(&queue_badge);
    queue_btn.set_child(Some(&queue_btn_box));

    let queue_pop = gtk::Popover::new();
    let queue_pop_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
    queue_pop_box.set_size_request(360, -1);
    queue_pop_box.add_css_class("store-queue-popover");
    let queue_head = gtk::Label::new(Some("任务与更新队列"));
    queue_head.add_css_class("settings-row-title");
    queue_head.set_xalign(0.0);
    let queue_list = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let queue_scroll = gtk::ScrolledWindow::new();
    queue_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    queue_scroll.set_max_content_height(360);
    queue_scroll.set_propagate_natural_height(true);
    queue_scroll.set_child(Some(&queue_list));
    queue_pop_box.append(&queue_head);
    queue_pop_box.append(&queue_scroll);
    queue_pop.set_child(Some(&queue_pop_box));
    queue_btn.set_popover(Some(&queue_pop));

    topbar.append(&sidebar_toggle_btn);
    topbar.append(&brand);
    topbar.append(&sync_status_label);
    topbar.append(&refresh_btn);
    topbar.append(&queue_btn);
    root.append(&topbar);

    // ── Body: Resizable Paned Sidebar + Main Stack ────────────────────
    let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
    paned.add_css_class("store-paned");
    paned.set_hexpand(true);
    paned.set_vexpand(true);
    paned.set_wide_handle(false);

    let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 4);
    sidebar.add_css_class("store-sidebar");
    sidebar.set_size_request(56, -1);

    let nav_installed_badge = gtk::Label::new(Some("0"));
    nav_installed_badge.add_css_class("store-nav-badge");
    nav_installed_badge.add_css_class("is-subtle");
    let nav_updates_badge = gtk::Label::new(Some("0"));
    nav_updates_badge.add_css_class("store-nav-badge");
    nav_updates_badge.set_visible(false);
    let nav_repos_badge = gtk::Label::new(Some("0"));
    nav_repos_badge.add_css_class("store-nav-badge");
    nav_repos_badge.add_css_class("is-subtle");

    let (
        (nav_search, nav_search_lbl),
        (nav_installed, nav_installed_lbl),
        (nav_updates, nav_updates_lbl),
        (nav_repos, nav_repos_lbl),
    ) = (
        build_nav_btn("system-search-symbolic", "搜索新包", None),
        build_nav_btn("package-x-generic-symbolic", "已安装", Some(&nav_installed_badge)),
        build_nav_btn(
            "software-update-available-symbolic",
            "待更新",
            Some(&nav_updates_badge),
        ),
        build_nav_btn("network-server-symbolic", "软件源", Some(&nav_repos_badge)),
    );
    sidebar.append(&nav_search);
    sidebar.append(&nav_installed);
    sidebar.append(&nav_updates);
    sidebar.append(&nav_repos);

    let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    sidebar.append(&spacer);

    let repo_info = gtk::Box::new(gtk::Orientation::Vertical, 4);
    repo_info.add_css_class("store-repo-info");
    repo_info.append(&repo_status_row("官方仓库 (pacman)", true));
    repo_info.append(&repo_status_row("AUR (paru)", has_paru));
    sidebar.append(&repo_info);

    let stack = gtk::Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_transition_duration(120);

    // ── Page 1: 搜索新包 ──────────────────────────────────────────────
    let search_page = gtk::Box::new(gtk::Orientation::Vertical, 14);
    search_page.add_css_class("store-page");
    let sp_head = page_header(
        "搜索新包",
        "跨官方仓库（core/extra）与 AUR 检索软件包，一键完成安装与升级",
    );
    search_page.append(&sp_head);

    let main_search_entry = gtk::Entry::new();
    main_search_entry.add_css_class("store-search-lg");
    main_search_entry.set_placeholder_text(Some("输入包名或关键词，例如 firefox、ghostty、vscode…（按 / 聚焦）"));
    search_page.append(&main_search_entry);

    let quick_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let quick_lbl = gtk::Label::new(Some("快捷检索："));
    quick_lbl.add_css_class("settings-row-desc");
    quick_row.append(&quick_lbl);
    let mut quick_buttons = Vec::new();
    for term in ["firefox", "ghostty", "rnote", "obsidian", "vscode", "lazygit", "btop", "wechat"] {
        let btn = gtk::Button::with_label(term);
        btn.add_css_class("store-term-pill");
        quick_row.append(&btn);
        quick_buttons.push((term.to_string(), btn));
    }
    search_page.append(&quick_row);

    let search_filter_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let src_chips = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let mut search_src_buttons = Vec::new();
    for (src, label) in [
        (SearchSource::All, "全部源"),
        (SearchSource::Official, "官方仓库"),
        (SearchSource::Aur, "AUR"),
    ] {
        let btn = gtk::Button::with_label(label);
        btn.add_css_class("store-chip");
        if src == SearchSource::All {
            btn.add_css_class("is-active");
        }
        src_chips.append(&btn);
        search_src_buttons.push((src, btn));
    }
    let search_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    search_spacer.set_hexpand(true);
    let search_count_label = gtk::Label::new(Some("加载中…"));
    search_count_label.add_css_class("settings-row-desc");
    let sort_dd = gtk::DropDown::from_strings(&["按相关度排序", "按名称排序"]);
    search_filter_bar.append(&src_chips);
    search_filter_bar.append(&search_spacer);
    search_filter_bar.append(&search_count_label);
    search_filter_bar.append(&sort_dd);
    search_page.append(&search_filter_bar);

    let search_list_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    search_list_box.add_css_class("store-list-card");
    search_page.append(&search_list_box);

    let search_scroll = gtk::ScrolledWindow::new();
    search_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    search_scroll.set_child(Some(&search_page));
    stack.add_named(&search_scroll, Some("search"));

    // ── Page 2: 已安装 ────────────────────────────────────────────────
    let inst_page = gtk::Box::new(gtk::Orientation::Vertical, 14);
    inst_page.add_css_class("store-page");
    let inst_head_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let ip_head = page_header("已安装的软件包", "统一管理本地显式包、AUR 包、孤儿包与批量卸载");
    ip_head.set_hexpand(true);
    let inst_update_all_btn = gtk::Button::with_label("全部升级 (0)");
    inst_update_all_btn.add_css_class("w11-btn-accent");
    inst_update_all_btn.set_valign(gtk::Align::Center);
    inst_update_all_btn.set_sensitive(false);
    inst_head_row.append(&ip_head);
    inst_head_row.append(&inst_update_all_btn);
    inst_page.append(&inst_head_row);

    let kpi_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    kpi_row.set_homogeneous(true);
    let (k1, kpi_total) = kpi_card("已安装总数", "0", false);
    let (k2, kpi_updates) = kpi_card("可升级", "0", true);
    let (k3, kpi_aur) = kpi_card("AUR 软件包", "0", false);
    let (k4, kpi_tasks) = kpi_card("进行中任务", "0", false);
    kpi_row.append(&k1);
    kpi_row.append(&k2);
    kpi_row.append(&k3);
    kpi_row.append(&k4);
    inst_page.append(&kpi_row);

    let inst_filter_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let inst_chips = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let mut inst_filter_buttons = Vec::new();
    for (flt, label) in [
        (InstalledFilter::All, "全部"),
        (InstalledFilter::Upgradable, "可升级"),
        (InstalledFilter::Official, "官方仓库"),
        (InstalledFilter::Aur, "AUR"),
        (InstalledFilter::Orphan, "孤儿包"),
    ] {
        let btn = gtk::Button::with_label(label);
        btn.add_css_class("store-chip");
        if flt == InstalledFilter::All {
            btn.add_css_class("is-active");
        }
        inst_chips.append(&btn);
        inst_filter_buttons.push((flt, btn));
    }
    let inst_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    inst_spacer.set_hexpand(true);
    let inst_filter_entry = gtk::SearchEntry::new();
    inst_filter_entry.set_placeholder_text(Some("过滤已安装的包…"));
    inst_filter_entry.set_width_chars(20);
    inst_filter_bar.append(&inst_chips);
    inst_filter_bar.append(&inst_spacer);
    inst_filter_bar.append(&inst_filter_entry);
    inst_page.append(&inst_filter_bar);

    let batch_bar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    batch_bar.add_css_class("store-batch-bar");
    batch_bar.set_visible(false);
    let batch_label = gtk::Label::new(Some("已选择 0 个软件包"));
    batch_label.set_xalign(0.0);
    batch_label.set_hexpand(true);
    let clear_sel_btn = gtk::Button::with_label("取消选择");
    clear_sel_btn.add_css_class("w11-btn-std");
    let batch_rm_btn = gtk::Button::with_label("批量卸载");
    batch_rm_btn.add_css_class("store-btn-danger");
    batch_bar.append(&batch_label);
    batch_bar.append(&clear_sel_btn);
    batch_bar.append(&batch_rm_btn);
    inst_page.append(&batch_bar);

    let inst_list_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    inst_list_box.add_css_class("store-list-card");
    inst_page.append(&inst_list_box);

    let inst_scroll = gtk::ScrolledWindow::new();
    inst_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    inst_scroll.set_child(Some(&inst_page));
    stack.add_named(&inst_scroll, Some("installed"));

    // ── Page 3: 待更新 ────────────────────────────────────────────────
    let upd_page = gtk::Box::new(gtk::Orientation::Vertical, 14);
    upd_page.add_css_class("store-page");
    let upd_head_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let up_head = page_header("待更新", "查看新版本变更并一键升级官方仓库与 AUR 软件包");
    up_head.set_hexpand(true);
    let recheck_btn = gtk::Button::with_label("重新检查");
    recheck_btn.add_css_class("w11-btn-std");
    recheck_btn.set_valign(gtk::Align::Center);
    let updates_update_all_btn = gtk::Button::with_label("全部升级 (0)");
    updates_update_all_btn.add_css_class("w11-btn-accent");
    updates_update_all_btn.set_valign(gtk::Align::Center);
    updates_update_all_btn.set_sensitive(false);
    upd_head_row.append(&up_head);
    upd_head_row.append(&recheck_btn);
    upd_head_row.append(&updates_update_all_btn);
    upd_page.append(&upd_head_row);

    let updates_list_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    updates_list_box.add_css_class("store-list-card");
    upd_page.append(&updates_list_box);

    let upd_scroll = gtk::ScrolledWindow::new();
    upd_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    upd_scroll.set_child(Some(&upd_page));
    stack.add_named(&upd_scroll, Some("updates"));

    // ── Page 4: 软件源 ────────────────────────────────────────────────
    let repos_page = gtk::Box::new(gtk::Orientation::Vertical, 14);
    repos_page.add_css_class("store-page");
    repos_page.append(&page_header(
        "软件源管理",
        "管理 /etc/pacman.conf 中的 pacman 仓库源（修改前自动备份为 /etc/pacman.conf.papapad.bak）",
    ));

    // 预设源：archlinuxcn
    let preset_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    preset_card.add_css_class("store-form-card");
    let preset_title = gtk::Label::new(Some("常用第三方源"));
    preset_title.add_css_class("settings-row-title");
    preset_title.set_xalign(0.0);
    let preset_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let preset_info = gtk::Box::new(gtk::Orientation::Vertical, 2);
    preset_info.set_hexpand(true);
    let cn_name = gtk::Label::new(Some("archlinuxcn（中文社区仓库）"));
    cn_name.add_css_class("store-pkg-name");
    cn_name.set_xalign(0.0);
    let cn_desc = gtk::Label::new(Some("提供常用中文软件、字体与预编译二进制包"));
    cn_desc.add_css_class("store-pkg-desc");
    cn_desc.set_xalign(0.0);
    preset_info.append(&cn_name);
    preset_info.append(&cn_desc);

    let cn_mirror_dd = gtk::DropDown::from_strings(&["清华 TUNA", "中科大 USTC", "阿里云", "官方源"]);
    cn_mirror_dd.set_valign(gtk::Align::Center);
    let cn_keyring_cb = gtk::CheckButton::with_label("自动安装 keyring");
    cn_keyring_cb.set_active(true);
    cn_keyring_cb.set_valign(gtk::Align::Center);
    let preset_archlinuxcn_btn = gtk::Button::with_label("一键添加");
    preset_archlinuxcn_btn.add_css_class("w11-btn-accent");
    preset_archlinuxcn_btn.set_valign(gtk::Align::Center);

    preset_row.append(&preset_info);
    preset_row.append(&cn_mirror_dd);
    preset_row.append(&cn_keyring_cb);
    preset_row.append(&preset_archlinuxcn_btn);
    preset_card.append(&preset_title);
    preset_card.append(&preset_row);
    repos_page.append(&preset_card);

    // 添加自定义源
    let custom_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    custom_card.add_css_class("store-form-card");
    let custom_title = gtk::Label::new(Some("添加自定义源"));
    custom_title.add_css_class("settings-row-title");
    custom_title.set_xalign(0.0);
    let custom_grid = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let repo_name_entry = gtk::Entry::new();
    repo_name_entry.set_placeholder_text(Some("源名称（如 myrepo）"));
    repo_name_entry.set_size_request(150, -1);
    let repo_url_entry = gtk::Entry::new();
    repo_url_entry.set_placeholder_text(Some("Server URL（https://.../$arch）"));
    repo_url_entry.set_hexpand(true);
    let repo_sig_dd = gtk::DropDown::from_strings(&[
        "默认 SigLevel",
        "Optional TrustAll",
        "Required DatabaseOptional",
        "Never",
    ]);
    let add_custom_btn = gtk::Button::with_label("添加并同步");
    add_custom_btn.add_css_class("w11-btn-accent");
    custom_grid.append(&repo_name_entry);
    custom_grid.append(&repo_url_entry);
    custom_grid.append(&repo_sig_dd);
    custom_grid.append(&add_custom_btn);
    custom_card.append(&custom_title);
    custom_card.append(&custom_grid);
    repos_page.append(&custom_card);

    // 已配置源列表
    let repos_list_title = gtk::Label::new(Some("已配置的软件源"));
    repos_list_title.add_css_class("settings-group-label");
    repos_list_title.set_xalign(0.0);
    repos_page.append(&repos_list_title);
    let repos_list_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    repos_list_box.add_css_class("store-list-card");
    repos_page.append(&repos_list_box);

    let repos_scroll = gtk::ScrolledWindow::new();
    repos_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    repos_scroll.set_child(Some(&repos_page));
    stack.add_named(&repos_scroll, Some("repos"));

    paned.set_start_child(Some(&sidebar));
    paned.set_end_child(Some(&stack));
    paned.set_resize_start_child(false);
    paned.set_shrink_start_child(true);
    paned.set_resize_end_child(true);
    paned.set_shrink_end_child(false);
    paned.set_position(218);
    root.append(&paned);
    window.set_child(Some(&root));

    let ctx = Rc::new(StoreCtx {
        window: window.clone(),
        event_tx,
        active_page: Cell::new(StorePage::Search),
        search_source: Cell::new(SearchSource::All),
        search_sort_name: Cell::new(false),
        search_gen: Cell::new(0),
        search_debounce_gen: Cell::new(0),
        installed_filter: Cell::new(InstalledFilter::All),
        installed_items: RefCell::new(Vec::new()),
        search_items: RefCell::new(Vec::new()),
        repos: RefCell::new(Vec::new()),
        updates_map: RefCell::new(HashMap::new()),
        selected_ids: RefCell::new(HashSet::new()),
        active_pkg_ids: RefCell::new(HashSet::new()),
        tasks: RefCell::new(Vec::new()),
        next_task_id: Cell::new(0),
        sync_status_label,
        queue_badge,
        queue_list,
        paned: paned.clone(),
        last_expanded_width: Cell::new(218),
        sidebar_collapsed: Cell::new(false),
        sidebar: sidebar.clone(),
        nav_buttons: RefCell::new(vec![
            (StorePage::Search, nav_search.clone()),
            (StorePage::Installed, nav_installed.clone()),
            (StorePage::Updates, nav_updates.clone()),
            (StorePage::Repos, nav_repos.clone()),
        ]),
        nav_labels: vec![
            nav_search_lbl,
            nav_installed_lbl,
            nav_updates_lbl,
            nav_repos_lbl,
        ],
        nav_installed_badge,
        nav_updates_badge,
        nav_repos_badge,
        repo_info,
        stack,
        main_search_entry: main_search_entry.clone(),
        search_count_label,
        search_src_buttons: RefCell::new(search_src_buttons),
        search_list_box,
        inst_filter_entry: inst_filter_entry.clone(),
        inst_filter_buttons: RefCell::new(inst_filter_buttons),
        inst_update_all_btn: inst_update_all_btn.clone(),
        kpi_total,
        kpi_updates,
        kpi_aur,
        kpi_tasks,
        batch_bar,
        batch_label,
        inst_list_box,
        updates_update_all_btn: updates_update_all_btn.clone(),
        updates_list_box,
        preset_archlinuxcn_btn: preset_archlinuxcn_btn.clone(),
        repos_list_box,
    });

    // ── Event loop ────────────────────────────────────────────────────
    {
        let ctx_c = Rc::clone(&ctx);
        glib::spawn_future_local(async move {
            while let Ok(ev) = event_rx.recv().await {
                match ev {
                    StoreEvent::InstalledLoaded(Ok(items)) => {
                        *ctx_c.installed_items.borrow_mut() = items;
                        ctx_c.apply_updates_to_items();
                        ctx_c.render_all_lists();
                        ctx_c.trigger_search();
                    }
                    StoreEvent::InstalledLoaded(Err(err)) => {
                        warn!(%err, "加载已安装包失败");
                        ctx_c.sync_status_label.set_text(&err);
                    }
                    StoreEvent::UpdatesLoaded(Ok(list)) => {
                        let mut map = HashMap::new();
                        for (id, _, new_ver, _) in list {
                            map.insert(id, new_ver);
                        }
                        *ctx_c.updates_map.borrow_mut() = map;
                        ctx_c.apply_updates_to_items();
                        ctx_c.render_all_lists();
                        let now = chrono::Local::now().format("%H:%M");
                        ctx_c
                            .sync_status_label
                            .set_text(&format!("软件源已同步 · {now}"));
                    }
                    StoreEvent::UpdatesLoaded(Err(err)) => {
                        warn!(%err, "检查更新失败");
                        ctx_c.sync_status_label.set_text(&format!("检查更新失败：{err}"));
                    }
                    StoreEvent::ReposLoaded(Ok(repos)) => {
                        *ctx_c.repos.borrow_mut() = repos;
                        ctx_c.update_badges_and_kpis();
                        ctx_c.render_repos_list();
                    }
                    StoreEvent::ReposLoaded(Err(err)) => {
                        warn!(%err, "读取软件源失败");
                        ctx_c.sync_status_label.set_text(&err);
                    }
                    StoreEvent::SearchLoaded { seq, result } => {
                        if seq != ctx_c.search_gen.get() {
                            continue;
                        }
                        match result {
                            Ok(items) => {
                                *ctx_c.search_items.borrow_mut() = items;
                                ctx_c.apply_updates_to_items();
                                ctx_c.render_search_list();
                            }
                            Err(err) => {
                                ctx_c.search_count_label.set_text(&err);
                            }
                        }
                    }
                    StoreEvent::DetailLoaded { pkg, result } => {
                        match result {
                            Ok(detail) => {
                                ctx_c.sync_status_label.set_text("就绪");
                                ctx_c.show_detail_dialog(pkg, detail);
                            }
                            Err(err) => {
                                ctx_c.sync_status_label.set_text(&err);
                            }
                        }
                    }
                    StoreEvent::Task(task_ev) => match task_ev {
                        TaskEvent::Started {
                            task_id,
                            title,
                            cmd,
                        } => {
                            ctx_c.tasks.borrow_mut().insert(
                                0,
                                TaskRecord {
                                    id: task_id,
                                    title: title.clone(),
                                    cmd,
                                    running: true,
                                    ok: None,
                                    logs: Vec::new(),
                                },
                            );
                            ctx_c
                                .sync_status_label
                                .set_text(&format!("正在执行：{title}…"));
                            ctx_c.update_badges_and_kpis();
                            ctx_c.render_queue();
                        }
                        TaskEvent::LogLine { task_id, line } => {
                            if let Some(t) = ctx_c
                                .tasks
                                .borrow_mut()
                                .iter_mut()
                                .find(|t| t.id == task_id)
                            {
                                t.logs.push(line);
                                if t.logs.len() > 200 {
                                    t.logs.remove(0);
                                }
                            }
                            ctx_c.render_queue();
                        }
                        TaskEvent::Finished {
                            task_id,
                            ok,
                            summary,
                        } => {
                            if let Some(t) = ctx_c
                                .tasks
                                .borrow_mut()
                                .iter_mut()
                                .find(|t| t.id == task_id)
                            {
                                t.running = false;
                                t.ok = Some(ok);
                            }
                            ctx_c.active_pkg_ids.borrow_mut().clear();
                            ctx_c.sync_status_label.set_text(&summary);
                            ctx_c.render_queue();
                            ctx_c.refresh_all_data();
                        }
                    },
                }
            }
        });
    }

    // ── Bindings ──────────────────────────────────────────────────────
    for (page, btn) in [
        (StorePage::Search, &nav_search),
        (StorePage::Installed, &nav_installed),
        (StorePage::Updates, &nav_updates),
        (StorePage::Repos, &nav_repos),
    ] {
        let weak = Rc::downgrade(&ctx);
        btn.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.switch_page(page);
            }
        });
    }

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
                    ctx.last_expanded_width.set(pos.clamp(160, 360));
                    ctx.apply_sidebar_collapsed(false);
                }
            }
        });
    }

    {
        let weak = Rc::downgrade(&ctx);
        refresh_btn.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.start_task(
                    "刷新软件源索引".into(),
                    PkgTaskKind::RefreshDb,
                    Vec::new(),
                );
            }
        });
    }

    {
        let weak = Rc::downgrade(&ctx);
        recheck_btn.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.refresh_all_data();
            }
        });
    }

    for btn in [&inst_update_all_btn, &updates_update_all_btn] {
        let weak = Rc::downgrade(&ctx);
        btn.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.start_task(
                    "全部升级".into(),
                    PkgTaskKind::UpdateAll,
                    Vec::new(),
                );
            }
        });
    }

    {
        let weak = Rc::downgrade(&ctx);
        main_search_entry.connect_activate(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.trigger_search();
            }
        });
    }

    {
        let weak = Rc::downgrade(&ctx);
        main_search_entry.connect_changed(move |_| {
            if let Some(ctx) = weak.upgrade() {
                let token = ctx.search_debounce_gen.get().wrapping_add(1);
                ctx.search_debounce_gen.set(token);
                let weak_inner = Rc::downgrade(&ctx);
                let _ = glib::timeout_add_local_once(Duration::from_millis(400), move || {
                    if let Some(c) = weak_inner.upgrade() {
                        if c.search_debounce_gen.get() == token {
                            c.trigger_search();
                        }
                    }
                });
            }
        });
    }

    for (term, btn) in quick_buttons {
        let weak = Rc::downgrade(&ctx);
        btn.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.main_search_entry.set_text(&term);
                ctx.trigger_search();
            }
        });
    }

    for (src, btn) in ctx.search_src_buttons.borrow().iter().cloned() {
        let weak = Rc::downgrade(&ctx);
        btn.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.search_source.set(src);
                for (s, b) in ctx.search_src_buttons.borrow().iter() {
                    if *s == src {
                        b.add_css_class("is-active");
                    } else {
                        b.remove_css_class("is-active");
                    }
                }
                ctx.trigger_search();
            }
        });
    }

    {
        let weak = Rc::downgrade(&ctx);
        sort_dd.connect_selected_notify(move |dd| {
            if let Some(ctx) = weak.upgrade() {
                ctx.search_sort_name.set(dd.selected() == 1);
                ctx.render_search_list();
            }
        });
    }

    for (flt, btn) in ctx.inst_filter_buttons.borrow().iter().cloned() {
        let weak = Rc::downgrade(&ctx);
        btn.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.installed_filter.set(flt);
                ctx.selected_ids.borrow_mut().clear();
                for (f, b) in ctx.inst_filter_buttons.borrow().iter() {
                    if *f == flt {
                        b.add_css_class("is-active");
                    } else {
                        b.remove_css_class("is-active");
                    }
                }
                ctx.render_installed_list();
                ctx.update_badges_and_kpis();
            }
        });
    }

    {
        let weak = Rc::downgrade(&ctx);
        inst_filter_entry.connect_search_changed(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.render_installed_list();
            }
        });
    }

    {
        let weak = Rc::downgrade(&ctx);
        clear_sel_btn.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                ctx.selected_ids.borrow_mut().clear();
                ctx.render_installed_list();
                ctx.update_badges_and_kpis();
            }
        });
    }

    {
        let weak = Rc::downgrade(&ctx);
        batch_rm_btn.connect_clicked(move |_| {
            if let Some(ctx) = weak.upgrade() {
                let ids: Vec<String> = ctx.selected_ids.borrow().iter().cloned().collect();
                ctx.confirm_and_remove(ids);
            }
        });
    }

    {
        let weak = Rc::downgrade(&ctx);
        let mirror_dd = cn_mirror_dd.clone();
        let keyring_cb = cn_keyring_cb.clone();
        preset_archlinuxcn_btn.connect_clicked(move |_| {
            let url = match mirror_dd.selected() {
                1 => "https://mirrors.ustc.edu.cn/archlinuxcn/$arch",
                2 => "https://mirrors.aliyun.com/archlinuxcn/$arch",
                3 => "https://repo.archlinuxcn.org/$arch",
                _ => "https://mirrors.tuna.tsinghua.edu.cn/archlinuxcn/$arch",
            };
            let keyring = if keyring_cb.is_active() {
                Some("archlinuxcn-keyring".to_string())
            } else {
                None
            };
            if let Some(ctx) = weak.upgrade() {
                ctx.add_repo_flow("archlinuxcn", url, None, keyring);
            }
        });
    }

    {
        let weak = Rc::downgrade(&ctx);
        let name_e = repo_name_entry.clone();
        let url_e = repo_url_entry.clone();
        let sig_dd = repo_sig_dd.clone();
        add_custom_btn.connect_clicked(move |_| {
            let name = name_e.text().to_string();
            let url = url_e.text().to_string();
            let sig = match sig_dd.selected() {
                1 => Some("Optional TrustAll"),
                2 => Some("Required DatabaseOptional"),
                3 => Some("Never"),
                _ => None,
            };
            if let Some(ctx) = weak.upgrade() {
                ctx.add_repo_flow(&name, &url, sig, None);
            }
        });
    }

    // Keyboard shortcut: `/` focuses search box
    {
        let key_ctrl = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&ctx);
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::slash {
                if let Some(ctx) = weak.upgrade() {
                    if !ctx.main_search_entry.has_focus() && !ctx.inst_filter_entry.has_focus() {
                        ctx.switch_page(StorePage::Search);
                        ctx.main_search_entry.grab_focus();
                        return glib::Propagation::Stop;
                    }
                }
            }
            glib::Propagation::Proceed
        });
        window.add_controller(key_ctrl);
    }

    ctx.switch_page(StorePage::Search);
    ctx.render_queue();
    ctx.refresh_all_data();
    window.present();
}

fn load_config_silent() -> Config {
    let path = config_path();
    if path.is_file() {
        Config::load_from(&path).unwrap_or_default()
    } else {
        Config::default()
    }
}

fn build_nav_btn(
    icon_name: &str,
    label: &str,
    badge: Option<&gtk::Label>,
) -> (gtk::Button, gtk::Label) {
    let btn = gtk::Button::new();
    btn.add_css_class("store-nav-btn");
    btn.set_tooltip_text(Some(label));
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let indicator = gtk::Box::new(gtk::Orientation::Vertical, 0);
    indicator.add_css_class("store-nav-indicator");
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_pixel_size(16);
    let lbl = gtk::Label::new(Some(label));
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    row.append(&indicator);
    row.append(&icon);
    row.append(&lbl);
    if let Some(b) = badge {
        row.append(b);
    }
    btn.set_child(Some(&row));
    (btn, lbl)
}

fn repo_status_row(label: &str, online: bool) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let lbl = gtk::Label::new(Some(label));
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    let status = gtk::Label::new(Some(if online { "● 在线" } else { "○ 未安装" }));
    status.add_css_class(if online {
        "store-repo-online"
    } else {
        "settings-row-desc"
    });
    row.append(&lbl);
    row.append(&status);
    row
}

fn page_header(title: &str, subtitle: &str) -> gtk::Box {
    let col = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let t = gtk::Label::new(Some(title));
    t.add_css_class("store-page-title");
    t.set_xalign(0.0);
    let s = gtk::Label::new(Some(subtitle));
    s.add_css_class("settings-row-desc");
    s.set_xalign(0.0);
    col.append(&t);
    col.append(&s);
    col
}

fn kpi_card(label: &str, val: &str, accent: bool) -> (gtk::Box, gtk::Label) {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    card.add_css_class("store-kpi-card");
    let l = gtk::Label::new(Some(label));
    l.add_css_class("settings-row-desc");
    l.set_xalign(0.0);
    let v = gtk::Label::new(Some(val));
    v.add_css_class("store-kpi-val");
    if accent {
        v.add_css_class("is-accent");
    }
    v.set_xalign(0.0);
    card.append(&l);
    card.append(&v);
    (card, v)
}

fn table_header(with_check: bool, action_col: &str) -> gtk::Box {
    let h = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    h.add_css_class("store-list-head");
    if with_check {
        let sp = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        sp.set_size_request(24, -1);
        h.append(&sp);
    }
    let c1 = gtk::Label::new(Some("软件包"));
    c1.set_xalign(0.0);
    c1.set_hexpand(true);
    let c3 = gtk::Label::new(Some("版本"));
    c3.set_size_request(128, -1);
    c3.set_xalign(0.0);
    let c5 = gtk::Label::new(Some(action_col));
    c5.set_size_request(132, -1);
    c5.set_xalign(1.0);
    h.append(&c1);
    h.append(&c3);
    h.append(&c5);
    h
}

fn empty_state_box(icon_name: &str, title: &str, desc: &str) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    b.add_css_class("store-empty");
    b.set_halign(gtk::Align::Center);
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_pixel_size(32);
    icon.add_css_class("settings-row-desc");
    let t = gtk::Label::new(Some(title));
    t.add_css_class("settings-row-title");
    let d = gtk::Label::new(Some(desc));
    d.add_css_class("settings-row-desc");
    b.append(&icon);
    b.append(&t);
    b.append(&d);
    b
}

fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

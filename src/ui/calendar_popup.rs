//! 顶栏日期点击弹窗（Acrylic 瞬态浮层 · 方案 C 左右镜像版）。
//!
//! - 左侧：月历网格（月份标题 + 今天 / 上下月 + 7 列日期 + 打开日历按钮）。
//! - 右侧：当日大号日期 Hero 与农历开关，全部**靠右对齐**。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use chrono::{Datelike, Local, NaiveDate};
use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tracing::warn;

use crate::core::calendar::{CalendarRegistry, month_grid_dates, weekday_cn};
use crate::core::config::DockPosition;
use crate::core::state::FormFactor;
use crate::ui::metrics::TABLET_TOPBAR_GAP;

pub struct CalendarPopup {
    window: gtk::ApplicationWindow,
    frame: gtk::Box,
    dock_position: Cell<DockPosition>,
    open: Cell<bool>,
    registry: Rc<RefCell<CalendarRegistry>>,
    view_year: Cell<i32>,
    view_month: Cell<u32>,
    selected: Cell<NaiveDate>,
    month_label: gtk::Label,
    grid: gtk::Grid,
    hero_month: gtk::Label,
    hero_day: gtk::Label,
    hero_weekday: gtk::Label,
    hero_sub: gtk::Label,
    hero_tag: gtk::Label,
}

impl CalendarPopup {
    pub fn new(app: &gtk::Application, theme_class: &str, dock_position: DockPosition) -> Rc<Self> {
        let today = Local::now().date_naive();
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad 日历弹窗"));
        window.set_decorated(false);
        window.add_css_class("papapad-surface");
        window.add_css_class("calendar-popup-window");
        window.add_css_class(theme_class);
        window.set_visible(false);

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-calendar-popup"));
            window.set_layer(Layer::Overlay);
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(0);
            window.set_keyboard_mode(KeyboardMode::OnDemand);
        }

        let root = gtk::Overlay::new();
        root.set_hexpand(true);
        root.set_vexpand(true);

        let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
        backdrop.add_css_class("calendar-popup-backdrop");
        backdrop.set_hexpand(true);
        backdrop.set_vexpand(true);

        let frame = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        frame.add_css_class("calendar-popup-frame");
        frame.set_halign(gtk::Align::End);
        frame.set_valign(gtk::Align::Start);
        frame.set_margin_top(6);
        frame.set_margin_end(10);

        root.set_child(Some(&backdrop));
        root.add_overlay(&frame);
        window.set_child(Some(&root));

        // ── 左栏：月历网格 ────────────────────────────────────────────
        let grid_col = gtk::Box::new(gtk::Orientation::Vertical, 8);
        grid_col.add_css_class("calendar-popup-grid-col");
        grid_col.set_width_request(332);

        let nav_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let month_label = gtk::Label::new(None);
        month_label.add_css_class("calendar-popup-month");
        month_label.set_xalign(0.0);
        month_label.set_hexpand(true);

        let today_btn = gtk::Button::with_label("今天");
        today_btn.add_css_class("calendar-btn-subtle");

        let prev_btn = gtk::Button::from_icon_name("go-previous-symbolic");
        prev_btn.add_css_class("calendar-btn-icon");

        let next_btn = gtk::Button::from_icon_name("go-next-symbolic");
        next_btn.add_css_class("calendar-btn-icon");

        nav_row.append(&month_label);
        nav_row.append(&today_btn);
        nav_row.append(&prev_btn);
        nav_row.append(&next_btn);
        grid_col.append(&nav_row);

        let grid = gtk::Grid::new();
        grid.set_column_homogeneous(true);
        grid.set_column_spacing(3);
        grid.set_row_spacing(3);
        grid_col.append(&grid);

        let footer_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        footer_row.add_css_class("calendar-popup-footer");
        let open_btn = gtk::Button::with_label("打开完整日历");
        open_btn.add_css_class("calendar-btn-std");
        open_btn.set_halign(gtk::Align::Start);
        footer_row.append(&open_btn);
        grid_col.append(&footer_row);

        // ── 右栏：选中日 Hero + 农历开关（全部靠右对齐） ──────────────
        let hero_col = gtk::Box::new(gtk::Orientation::Vertical, 4);
        hero_col.add_css_class("calendar-popup-hero-col");
        hero_col.set_width_request(186);

        let hero_top = gtk::Box::new(gtk::Orientation::Vertical, 2);
        hero_top.set_vexpand(true);
        hero_top.set_halign(gtk::Align::End);

        let hero_month = gtk::Label::new(None);
        hero_month.add_css_class("calendar-hero-month");
        hero_month.set_xalign(1.0);
        hero_month.set_halign(gtk::Align::End);

        let hero_day = gtk::Label::new(None);
        hero_day.add_css_class("calendar-hero-day");
        hero_day.set_xalign(1.0);
        hero_day.set_halign(gtk::Align::End);

        let hero_weekday = gtk::Label::new(None);
        hero_weekday.add_css_class("calendar-hero-weekday");
        hero_weekday.set_xalign(1.0);
        hero_weekday.set_halign(gtk::Align::End);

        let hero_sub = gtk::Label::new(None);
        hero_sub.add_css_class("calendar-hero-sub");
        hero_sub.set_xalign(1.0);
        hero_sub.set_halign(gtk::Align::End);

        let hero_tag = gtk::Label::new(None);
        hero_tag.add_css_class("calendar-tag");
        hero_tag.set_halign(gtk::Align::End);
        hero_tag.set_margin_top(8);

        hero_top.append(&hero_month);
        hero_top.append(&hero_day);
        hero_top.append(&hero_weekday);
        hero_top.append(&hero_sub);
        hero_top.append(&hero_tag);
        hero_col.append(&hero_top);

        let lunar_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        lunar_row.set_halign(gtk::Align::End);
        lunar_row.add_css_class("calendar-popup-lunar-row");
        let lunar_label = gtk::Label::new(Some("农历"));
        lunar_label.add_css_class("calendar-source-sub");
        let lunar_switch = gtk::Switch::new();
        lunar_switch.add_css_class("calendar-switch");
        lunar_switch.set_active(true);
        lunar_switch.set_valign(gtk::Align::Center);
        lunar_row.append(&lunar_label);
        lunar_row.append(&lunar_switch);
        hero_col.append(&lunar_row);

        frame.append(&grid_col);
        frame.append(&hero_col);

        let ui = Rc::new(Self {
            window: window.clone(),
            frame,
            dock_position: Cell::new(dock_position),
            open: Cell::new(false),
            registry: Rc::new(RefCell::new(CalendarRegistry::new())),
            view_year: Cell::new(today.year()),
            view_month: Cell::new(today.month()),
            selected: Cell::new(today),
            month_label,
            grid,
            hero_month,
            hero_day,
            hero_weekday,
            hero_sub,
            hero_tag,
        });

        // 点击弹窗外部透明遮罩立即关闭
        {
            let weak = Rc::downgrade(&ui);
            let backdrop_click = gtk::GestureClick::new();
            backdrop_click.connect_released(move |_, _, _, _| {
                if let Some(ui) = weak.upgrade() {
                    ui.hide();
                }
            });
            backdrop.add_controller(backdrop_click);
        }

        // Escape 关闭弹窗
        let key_ctl = gtk::EventControllerKey::new();
        {
            let weak = Rc::downgrade(&ui);
            key_ctl.connect_key_pressed(move |_ctl, key, _code, _mods| {
                if key == gtk::gdk::Key::Escape {
                    if let Some(ui) = weak.upgrade() {
                        ui.hide();
                    }
                    return gtk::glib::Propagation::Stop;
                }
                gtk::glib::Propagation::Proceed
            });
        }
        window.add_controller(key_ctl);

        {
            let weak = Rc::downgrade(&ui);
            prev_btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.shift_month(-1);
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            next_btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.shift_month(1);
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            today_btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    let now = Local::now().date_naive();
                    ui.selected.set(now);
                    ui.view_year.set(now.year());
                    ui.view_month.set(now.month());
                    ui.refresh();
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            lunar_switch.connect_state_set(move |_sw, active| {
                if let Some(ui) = weak.upgrade() {
                    ui.registry.borrow_mut().set_enabled("chinese_lunar", active);
                    ui.refresh();
                }
                gtk::glib::Propagation::Proceed
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            open_btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.hide();
                }
                launch_calendar_app();
            });
        }

        ui.refresh();
        ui
    }

    pub fn toggle(self: &Rc<Self>) {
        if self.open.get() {
            self.hide();
        } else {
            let now = Local::now().date_naive();
            self.selected.set(now);
            self.view_year.set(now.year());
            self.view_month.set(now.month());
            self.refresh();
            self.open.set(true);
            self.window.set_visible(true);
            self.window.present();
        }
    }

    pub fn hide(&self) {
        self.open.set(false);
        self.window.set_visible(false);
    }

    pub fn set_theme_class(&self, class: &str) {
        self.window.remove_css_class("theme-light");
        self.window.remove_css_class("theme-dark");
        self.window.add_css_class(class);
    }

    pub fn set_dock_position(&self, pos: DockPosition) {
        self.dock_position.set(pos);
    }

    pub fn set_form(&self, form: FormFactor) {
        self.window.remove_css_class("mode-desktop");
        self.window.remove_css_class("mode-tablet");
        self.window.add_css_class(form.css_class());
        self.frame.set_margin_top(0);
        self.frame.set_margin_bottom(0);
        self.frame.set_margin_start(0);
        self.frame.set_margin_end(0);
        match form {
            FormFactor::Tablet => {
                self.frame.set_halign(gtk::Align::End);
                self.frame.set_valign(gtk::Align::Start);
                self.frame.set_margin_top(TABLET_TOPBAR_GAP);
                self.frame.set_margin_end(10);
            }
            FormFactor::Desktop => match self.dock_position.get() {
                DockPosition::Left => {
                    self.frame.set_halign(gtk::Align::Start);
                    self.frame.set_valign(gtk::Align::End);
                    self.frame.set_margin_start(8);
                    self.frame.set_margin_bottom(10);
                }
                DockPosition::Right => {
                    self.frame.set_halign(gtk::Align::End);
                    self.frame.set_valign(gtk::Align::End);
                    self.frame.set_margin_end(8);
                    self.frame.set_margin_bottom(10);
                }
                DockPosition::Bottom => {
                    self.frame.set_halign(gtk::Align::End);
                    self.frame.set_valign(gtk::Align::End);
                    self.frame.set_margin_end(10);
                    self.frame.set_margin_bottom(8);
                }
                DockPosition::Top => {
                    self.frame.set_halign(gtk::Align::End);
                    self.frame.set_valign(gtk::Align::Start);
                    self.frame.set_margin_end(10);
                    self.frame.set_margin_top(8);
                }
            },
        }
    }

    fn shift_month(self: &Rc<Self>, delta: i32) {
        let mut y = self.view_year.get();
        let mut m = self.view_month.get() as i32 + delta;
        if m < 1 {
            m = 12;
            y -= 1;
        } else if m > 12 {
            m = 1;
            y += 1;
        }
        self.view_year.set(y);
        self.view_month.set(m as u32);
        self.refresh();
    }

    fn refresh(self: &Rc<Self>) {
        let y = self.view_year.get();
        let m = self.view_month.get();
        let sel = self.selected.get();
        let today = Local::now().date_naive();

        self.month_label.set_text(&format!("{y}年 {m}月"));
        self.hero_month
            .set_text(&format!("{}年 {}月", sel.year(), sel.month()));
        self.hero_day.set_text(&format!("{:02}", sel.day()));
        self.hero_weekday.set_text(weekday_cn(sel));

        let reg = self.registry.borrow();
        self.hero_sub.set_text(&reg.subtitle_line(sel));
        let tags = reg.detail_tags(sel);
        if let Some(first) = tags.first() {
            self.hero_tag.set_text(first);
            self.hero_tag.set_visible(true);
        } else {
            self.hero_tag
                .set_text(&format!("第 {} 周", sel.iso_week().week()));
            self.hero_tag.set_visible(false);
        }
        drop(reg);

        while let Some(child) = self.grid.first_child() {
            self.grid.remove(&child);
        }

        const WEEK_SHORT: [&str; 7] = ["一", "二", "三", "四", "五", "六", "日"];
        for (col, name) in WEEK_SHORT.iter().enumerate() {
            let lbl = gtk::Label::new(Some(name));
            lbl.add_css_class("calendar-dow");
            if col >= 5 {
                lbl.add_css_class("is-weekend");
            }
            self.grid.attach(&lbl, col as i32, 0, 1, 1);
        }

        let dates = month_grid_dates(y, m);
        let reg = self.registry.borrow();
        for (idx, date) in dates.into_iter().enumerate() {
            let col = (idx % 7) as i32;
            let row = (idx / 7 + 1) as i32;
            let btn = gtk::Button::new();
            btn.add_css_class("calendar-popup-day");
            if date.month() != m {
                btn.add_css_class("is-outside");
            }
            if date == today {
                btn.add_css_class("is-today");
            }
            if date == sel {
                btn.add_css_class("is-selected");
            }

            let cell_box = gtk::Box::new(gtk::Orientation::Vertical, 1);
            cell_box.set_halign(gtk::Align::Center);
            cell_box.set_valign(gtk::Align::Center);

            let num = gtk::Label::new(Some(&date.day().to_string()));
            num.add_css_class("calendar-day-num");
            num.set_halign(gtk::Align::Center);
            cell_box.append(&num);

            if let Some(ann) = reg.primary_annotation(date) {
                let sub = gtk::Label::new(Some(&ann.short_label));
                sub.add_css_class("calendar-day-sub");
                if ann.is_highlight {
                    sub.add_css_class("is-highlight");
                }
                sub.set_halign(gtk::Align::Center);
                cell_box.append(&sub);
            }

            btn.set_child(Some(&cell_box));
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.selected.set(date);
                    ui.view_year.set(date.year());
                    ui.view_month.set(date.month());
                    ui.refresh();
                }
            });
            self.grid.attach(&btn, col, row, 1, 1);
        }
    }
}

fn launch_calendar_app() {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(error) => {
            warn!(%error, "获取当前可执行文件路径失败");
            return;
        }
    };
    if let Err(error) = std::process::Command::new(exe).arg("--calendar").spawn() {
        warn!(%error, "启动独立日历应用失败");
    }
}

//! 独立日历应用（`papapad --calendar`）— Fluent 2（Mica Alt 主窗 + Content Card）。
//!
//! 方案 C 左右镜像版：
//! - 左侧：月历主 Content Card（月份标题、周数、上下月、7 列公历+农历网格）。
//! - 右侧：当日详情 Hero Content Card + 日历源接口 Content Card，全部**靠右对齐**。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use chrono::{Datelike, Local, NaiveDate};
use gtk4 as gtk;
use gtk4::gio::prelude::*;
use gtk4::prelude::*;
use tracing::warn;

use crate::core::calendar::{CalendarRegistry, month_grid_dates, weekday_cn};
use crate::core::config::{Config, config_path, style_path};
use crate::core::theme::{build_accent_css, resolve_theme_class};

const CALENDAR_APP_ID: &str = "io.github.tomdan.papapad.calendar";

pub fn run() {
    let app = gtk::Application::new(Some(CALENDAR_APP_ID), gtk::gio::ApplicationFlags::empty());
    app.connect_activate(build_ui);
    let _code = app.run_with_args::<&str>(&[]);
}

struct CalendarAppUi {
    registry: Rc<RefCell<CalendarRegistry>>,
    view_year: Cell<i32>,
    view_month: Cell<u32>,
    selected: Cell<NaiveDate>,
    month_label: gtk::Label,
    week_label: gtk::Label,
    grid: gtk::Grid,
    hero_month: gtk::Label,
    hero_day: gtk::Label,
    hero_weekday: gtk::Label,
    hero_sub: gtk::Label,
    hero_tag: gtk::Label,
}

impl CalendarAppUi {
    fn shift_month(&self, delta: i32) {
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
    }

    fn refresh(self: &Rc<Self>) {
        let y = self.view_year.get();
        let m = self.view_month.get();
        let sel = self.selected.get();
        let today = Local::now().date_naive();

        self.month_label.set_text(&format!("{y}年 {m}月"));
        let ref_date = if sel.year() == y && sel.month() == m {
            sel
        } else {
            NaiveDate::from_ymd_opt(y, m, 1).unwrap_or(today)
        };
        self.week_label
            .set_text(&format!("第 {} 周", ref_date.iso_week().week()));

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
            self.hero_tag.set_visible(false);
        }
        drop(reg);

        while let Some(child) = self.grid.first_child() {
            self.grid.remove(&child);
        }

        const WEEK_FULL: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];
        for (col, name) in WEEK_FULL.iter().enumerate() {
            let lbl = gtk::Label::new(Some(name));
            lbl.add_css_class("calendar-full-dow");
            if col >= 5 {
                lbl.add_css_class("is-weekend");
            }
            lbl.set_xalign(0.0);
            lbl.set_margin_start(6);
            self.grid.attach(&lbl, col as i32, 0, 1, 1);
        }

        let dates = month_grid_dates(y, m);
        let reg = self.registry.borrow();
        for (idx, date) in dates.into_iter().enumerate() {
            let col = (idx % 7) as i32;
            let row = (idx / 7 + 1) as i32;

            let btn = gtk::Button::new();
            btn.add_css_class("calendar-full-day");
            btn.set_hexpand(true);
            btn.set_vexpand(true);
            if date.month() != m {
                btn.add_css_class("is-outside");
            }
            if date == today {
                btn.add_css_class("is-today");
            }
            if date == sel {
                btn.add_css_class("is-selected");
            }

            let cell_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
            cell_box.set_hexpand(true);
            cell_box.set_vexpand(true);

            let num = gtk::Label::new(Some(&date.day().to_string()));
            num.add_css_class("calendar-full-day-num");
            num.set_halign(gtk::Align::Start);
            num.set_valign(gtk::Align::Start);
            cell_box.append(&num);

            let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            cell_box.append(&spacer);

            if let Some(ann) = reg.primary_annotation(date) {
                let sub = gtk::Label::new(Some(&ann.short_label));
                sub.add_css_class("calendar-full-day-sub");
                if ann.is_highlight {
                    sub.add_css_class("is-highlight");
                }
                sub.set_xalign(0.0);
                cell_box.append(&sub);
            } else {
                let empty = gtk::Label::new(Some(""));
                empty.add_css_class("calendar-full-day-sub");
                cell_box.append(&empty);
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

fn build_ui(app: &gtk::Application) {
    let config = Config::load_from(&config_path()).unwrap_or_else(|error| {
        warn!(%error, "读取配置失败，使用默认配置");
        Config::default()
    });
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
        let accent_provider = gtk::CssProvider::new();
        accent_provider.load_from_string(&build_accent_css(&config.theme.accent));
        gtk::style_context_add_provider_for_display(
            &display,
            &accent_provider,
            gtk::STYLE_PROVIDER_PRIORITY_USER,
        );
    }

    let today = Local::now().date_naive();
    let window = gtk::ApplicationWindow::new(app);
    window.set_title(Some("PaPaPad 日历"));
    window.set_default_size(900, 620);
    window.add_css_class("papapad-surface");
    window.add_css_class("calendar-window");
    window.add_css_class(resolve_theme_class(config.theme.scheme));

    let root = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    root.set_margin_top(16);
    root.set_margin_bottom(16);
    root.set_margin_start(16);
    root.set_margin_end(16);
    window.set_child(Some(&root));

    // ── 左栏：月历主 Content Card ──────────────────────────────────────
    let main_card = gtk::Box::new(gtk::Orientation::Vertical, 12);
    main_card.add_css_class("calendar-card");
    main_card.set_hexpand(true);
    main_card.set_vexpand(true);

    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let title_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
    title_box.set_hexpand(true);
    let month_label = gtk::Label::new(None);
    month_label.add_css_class("calendar-app-month");
    month_label.set_xalign(0.0);
    let week_label = gtk::Label::new(None);
    week_label.add_css_class("calendar-source-sub");
    week_label.set_xalign(0.0);
    title_box.append(&month_label);
    title_box.append(&week_label);

    let prev_btn = gtk::Button::from_icon_name("go-previous-symbolic");
    prev_btn.add_css_class("calendar-btn-icon");
    let next_btn = gtk::Button::from_icon_name("go-next-symbolic");
    next_btn.add_css_class("calendar-btn-icon");

    header.append(&title_box);
    header.append(&prev_btn);
    header.append(&next_btn);
    main_card.append(&header);

    let grid = gtk::Grid::new();
    grid.set_column_homogeneous(true);
    grid.set_row_homogeneous(false);
    grid.set_column_spacing(6);
    grid.set_row_spacing(6);
    grid.set_hexpand(true);
    grid.set_vexpand(true);
    main_card.append(&grid);

    // ── 右栏：Hero 详情卡 + 日历源接口卡（全部靠右对齐） ──────────────
    let side_col = gtk::Box::new(gtk::Orientation::Vertical, 12);
    side_col.set_width_request(264);

    let hero_card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    hero_card.add_css_class("calendar-card");

    let hero_header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let today_btn = gtk::Button::with_label("今天");
    today_btn.add_css_class("calendar-btn-accent");
    let hero_month = gtk::Label::new(None);
    hero_month.add_css_class("calendar-hero-month");
    hero_month.set_hexpand(true);
    hero_month.set_xalign(1.0);
    hero_header.append(&today_btn);
    hero_header.append(&hero_month);
    hero_card.append(&hero_header);

    let hero_day = gtk::Label::new(None);
    hero_day.add_css_class("calendar-app-hero-day");
    hero_day.set_xalign(1.0);
    hero_day.set_halign(gtk::Align::End);
    hero_day.set_margin_top(6);

    let hero_weekday = gtk::Label::new(None);
    hero_weekday.add_css_class("calendar-app-hero-weekday");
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

    hero_card.append(&hero_day);
    hero_card.append(&hero_weekday);
    hero_card.append(&hero_sub);
    hero_card.append(&hero_tag);

    let sources_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    sources_card.add_css_class("calendar-card");

    let sources_title = gtk::Label::new(Some("日历源接口"));
    sources_title.add_css_class("calendar-sources-title");
    sources_title.set_xalign(1.0);
    sources_card.append(&sources_title);

    let registry = Rc::new(RefCell::new(CalendarRegistry::new()));
    let ui = Rc::new(CalendarAppUi {
        registry: Rc::clone(&registry),
        view_year: Cell::new(today.year()),
        view_month: Cell::new(today.month()),
        selected: Cell::new(today),
        month_label,
        week_label,
        grid,
        hero_month,
        hero_day,
        hero_weekday,
        hero_sub,
        hero_tag,
    });

    for info in registry.borrow().sources() {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.add_css_class("calendar-source-row");

        let sw = gtk::Switch::new();
        sw.add_css_class("calendar-switch");
        sw.set_active(registry.borrow().is_enabled(info.id));
        sw.set_sensitive(!info.always_enabled);
        sw.set_valign(gtk::Align::Center);
        if !info.always_enabled {
            let weak = Rc::downgrade(&ui);
            let source_id = info.id;
            sw.connect_state_set(move |_s, active| {
                if let Some(ui) = weak.upgrade() {
                    ui.registry.borrow_mut().set_enabled(source_id, active);
                    ui.refresh();
                }
                gtk::glib::Propagation::Proceed
            });
        }

        let meta = gtk::Box::new(gtk::Orientation::Vertical, 2);
        meta.set_hexpand(true);
        let name = gtk::Label::new(Some(info.name));
        name.add_css_class("calendar-source-name");
        name.set_xalign(1.0);
        let desc = gtk::Label::new(Some(info.description));
        desc.add_css_class("calendar-source-sub");
        desc.set_xalign(1.0);
        meta.append(&name);
        meta.append(&desc);

        row.append(&sw);
        row.append(&meta);
        sources_card.append(&row);
    }

    let more_btn = gtk::Button::with_label("+ 接入更多日历源（接口已预留）");
    more_btn.add_css_class("calendar-btn-std");
    more_btn.set_sensitive(false);
    more_btn.set_tooltip_text(Some("后续可注册多国法定节假日或 .ics 订阅源"));
    sources_card.append(&more_btn);

    side_col.append(&hero_card);
    side_col.append(&sources_card);

    root.append(&main_card);
    root.append(&side_col);

    {
        let weak = Rc::downgrade(&ui);
        prev_btn.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.shift_month(-1);
                ui.refresh();
            }
        });
    }
    {
        let weak = Rc::downgrade(&ui);
        next_btn.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.shift_month(1);
                ui.refresh();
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

    ui.refresh();
    window.present();
}

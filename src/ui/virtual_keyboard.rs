//! 原生 Fluent 2 平板软键盘（Task 2A）。
//!
//! - Layer Shell：`Layer::Overlay`、`Edge::Bottom | Left | Right`、`KeyboardMode::None`
//!   （绝不抢占目标应用或密码框焦点）；显示时设置 `exclusive_zone = 高度` 自动推高窗口。
//! - 所有按键通过后台 `uinput` 虚拟键盘发送（完整经过 `libinput → niri → fcitx5`）。
//! - 顶部栏动态切换：有拼音 preedit/候选词时显示候选条与翻页，无候选时显示快捷编辑胶囊；
//!   右侧常驻中/英切换按钮（实时同步 `fcitx5` 语言标签）与收起键。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use evdev::KeyCode;
use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tokio::sync::mpsc::Sender;
use tracing::{info, warn};

use crate::core::config::VkbdConfig;
use crate::core::state::{FormFactor, ScreenOrientation};
use crate::protocol::{AppCommand, FcitxPanelState};
use crate::ui::metrics::{
    VKBD_BAR_SPACING, VKBD_CAND_SPACING, VKBD_COL_SPACING, VKBD_DOUBLE_TAP_CAPS_MS,
    VKBD_LANDSCAPE_MIN_HEIGHT, VKBD_PANEL_SPACING, VKBD_PORTRAIT_MIN_HEIGHT, VKBD_REPEAT_DELAY_MS,
    VKBD_REPEAT_INTERVAL_MS, VKBD_ROW_SPACING,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShiftMode {
    Off,
    Once,
    CapsLock,
}

#[derive(Clone)]
struct CharKeyRef {
    label: gtk::Label,
    normal: &'static str,
    shifted: &'static str,
}

struct RepeatGuard {
    active: Rc<Cell<bool>>,
    delay_source: Option<glib::SourceId>,
    repeat_source: Option<glib::SourceId>,
}

impl RepeatGuard {
    fn new() -> Self {
        Self {
            active: Rc::new(Cell::new(false)),
            delay_source: None,
            repeat_source: None,
        }
    }

    fn cancel(&mut self) {
        self.active.set(false);
        if let Some(id) = self.delay_source.take() {
            id.remove();
        }
        if let Some(id) = self.repeat_source.take() {
            id.remove();
        }
    }
}

pub struct VirtualKeyboardUi {
    window: gtk::ApplicationWindow,
    panel: gtk::Box,
    cand_scroll_box: gtk::Box,
    shortcut_box: gtk::Box,
    im_bar_btn: gtk::Button,
    im_bar_label: gtk::Label,
    im_key_label: gtk::Label,
    space_label: gtk::Label,
    stack: gtk::Stack,
    shift_buttons: RefCell<Vec<gtk::Button>>,
    ctrl_buttons: RefCell<Vec<gtk::Button>>,
    char_keys: RefCell<Vec<CharKeyRef>>,
    shift_mode: Cell<ShiftMode>,
    ctrl_active: Cell<bool>,
    last_shift_tap: Cell<Option<Instant>>,
    is_chinese: Cell<bool>,
    visible: Cell<bool>,
    orientation: Cell<ScreenOrientation>,
    landscape_height: Cell<u32>,
    portrait_height: Cell<u32>,
    layer_shell: bool,
    commands: Sender<AppCommand>,
    repeat_guards: RefCell<Vec<Rc<RefCell<RepeatGuard>>>>,
}

impl VirtualKeyboardUi {
    pub fn new(
        app: &gtk::Application,
        commands: Sender<AppCommand>,
        cfg: &VkbdConfig,
        theme_class: &str,
    ) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad 软键盘"));
        window.set_decorated(false);
        window.add_css_class("papapad-surface");
        window.add_css_class("vkbd-window");
        window.add_css_class("mode-tablet");
        window.add_css_class(theme_class);

        let layer_shell = gtk4_layer_shell::is_supported();
        if layer_shell {
            window.init_layer_shell();
            window.set_namespace(Some("papapad-vkbd"));
            window.set_layer(Layer::Overlay);
            window.set_anchor(Edge::Bottom, true);
            window.set_anchor(Edge::Left, true);
            window.set_anchor(Edge::Right, true);
            // 绝对关键：永不抢占输入焦点，否则目标输入框与 fcitx5 会立即失焦。
            window.set_keyboard_mode(KeyboardMode::None);
            window.set_exclusive_zone(0);
        }

        let panel = gtk::Box::new(gtk::Orientation::Vertical, VKBD_PANEL_SPACING);
        panel.add_css_class("vkbd-panel");
        panel.set_hexpand(true);
        panel.set_vexpand(true);

        // ── 顶部栏：左侧候选词 / 快捷操作，右侧中/英与收起 ─────────────
        let top_bar = gtk::Box::new(gtk::Orientation::Horizontal, VKBD_BAR_SPACING);
        top_bar.add_css_class("vkbd-bar");

        let bar_left = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        bar_left.set_hexpand(true);
        bar_left.set_halign(gtk::Align::Fill);

        let cand_scroll_box = gtk::Box::new(gtk::Orientation::Horizontal, VKBD_CAND_SPACING);
        cand_scroll_box.add_css_class("vkbd-cand-strip");
        cand_scroll_box.set_hexpand(true);
        cand_scroll_box.set_visible(false);

        let shortcut_box = gtk::Box::new(gtk::Orientation::Horizontal, VKBD_CAND_SPACING);
        shortcut_box.add_css_class("vkbd-shortcuts");
        shortcut_box.set_hexpand(true);
        shortcut_box.set_visible(true);

        bar_left.append(&cand_scroll_box);
        bar_left.append(&shortcut_box);

        let bar_right = gtk::Box::new(gtk::Orientation::Horizontal, VKBD_CAND_SPACING);
        bar_right.set_halign(gtk::Align::End);
        bar_right.set_valign(gtk::Align::Center);

        let im_bar_btn = gtk::Button::new();
        im_bar_btn.add_css_class("vkbd-bar-btn");
        im_bar_btn.add_css_class("vkbd-im-pill");
        let im_bar_label = gtk::Label::new(Some("EN"));
        im_bar_btn.set_child(Some(&im_bar_label));
        im_bar_btn.set_focusable(false);

        let hide_bar_btn = gtk::Button::new();
        hide_bar_btn.add_css_class("vkbd-bar-btn");
        hide_bar_btn.add_css_class("vkbd-hide-btn");
        hide_bar_btn.set_tooltip_text(Some("收起键盘"));
        let hide_bar_icon = gtk::Image::from_icon_name("pan-down-symbolic");
        hide_bar_icon.set_pixel_size(18);
        hide_bar_btn.set_child(Some(&hide_bar_icon));
        hide_bar_btn.set_focusable(false);

        bar_right.append(&im_bar_btn);
        bar_right.append(&hide_bar_btn);

        top_bar.append(&bar_left);
        top_bar.append(&bar_right);

        // ── 主键盘区（GtkStack：alpha / symbols） ───────────────────────
        let stack = gtk::Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_transition_duration(120);
        stack.set_hexpand(true);
        stack.set_vexpand(true);

        panel.append(&top_bar);
        panel.append(&stack);
        window.set_child(Some(&panel));
        window.set_visible(false);

        let im_key_label = gtk::Label::new(Some("EN"));
        let space_label = gtk::Label::new(Some("English"));

        let ui = Rc::new(Self {
            window,
            panel,
            cand_scroll_box,
            shortcut_box,
            im_bar_btn: im_bar_btn.clone(),
            im_bar_label,
            im_key_label,
            space_label,
            stack,
            shift_buttons: RefCell::new(Vec::new()),
            ctrl_buttons: RefCell::new(Vec::new()),
            char_keys: RefCell::new(Vec::new()),
            shift_mode: Cell::new(ShiftMode::Off),
            ctrl_active: Cell::new(false),
            last_shift_tap: Cell::new(None),
            is_chinese: Cell::new(false),
            visible: Cell::new(false),
            orientation: Cell::new(ScreenOrientation::Normal),
            landscape_height: Cell::new(cfg.landscape_height.max(VKBD_LANDSCAPE_MIN_HEIGHT)),
            portrait_height: Cell::new(cfg.portrait_height.max(VKBD_PORTRAIT_MIN_HEIGHT)),
            layer_shell,
            commands,
            repeat_guards: RefCell::new(Vec::new()),
        });

        ui.build_shortcuts();
        ui.build_alpha_page();
        ui.build_symbols_page();
        ui.stack.set_visible_child_name("alpha");

        // 顶部中/英切换与收起按钮（按下立即触发）
        {
            let cmds = ui.commands.clone();
            attach_instant_press(&im_bar_btn, move || {
                let _ = cmds.try_send(AppCommand::VkbdToggleIm);
            });
        }
        {
            let cmds = ui.commands.clone();
            attach_instant_press(&hide_bar_btn, move || {
                let _ = cmds.try_send(AppCommand::VkbdHide);
            });
        }

        ui.apply_height();
        ui
    }

    pub fn set_visible_state(&self, visible: bool) {
        if self.visible.replace(visible) == visible && visible == self.window.is_visible() {
            return;
        }
        if visible {
            self.apply_height();
            if self.layer_shell {
                self.window.set_exclusive_zone(self.target_height() as i32);
                self.window.set_keyboard_mode(KeyboardMode::None);
            }
            self.window.present();
            info!(height = self.target_height(), "原生 Fluent 2 软键盘已显示");
        } else {
            self.cancel_all_repeats();
            self.reset_modifiers();
            if self.layer_shell {
                self.window.set_exclusive_zone(0);
            }
            self.window.set_visible(false);
            info!("原生 Fluent 2 软键盘已隐藏");
        }
    }

    pub fn update_fcitx_state(&self, state: &FcitxPanelState) {
        let is_cn = !state.im_name.is_empty() && !state.im_name.contains("keyboard");
        self.is_chinese.set(is_cn);

        let badge = if !state.im_label.trim().is_empty() {
            state.im_label.clone()
        } else if is_cn {
            "中".to_string()
        } else {
            "EN".to_string()
        };
        self.im_bar_label.set_text(&badge);
        self.im_key_label.set_text(&badge);
        self.space_label.set_text(if is_cn { "拼音 / 中文" } else { "English" });

        if is_cn {
            self.im_bar_btn.add_css_class("is-active");
        } else {
            self.im_bar_btn.remove_css_class("is-active");
        }

        let has_ime = !state.preedit.is_empty() || !state.candidates.is_empty();
        self.cand_scroll_box.set_visible(has_ime);
        self.shortcut_box.set_visible(!has_ime);

        if has_ime {
            clear_box(&self.cand_scroll_box);
            if !state.preedit.is_empty() {
                let pre = gtk::Label::new(Some(&state.preedit));
                pre.add_css_class("vkbd-preedit");
                pre.set_valign(gtk::Align::Center);
                self.cand_scroll_box.append(&pre);
            }
            for (idx, word) in state.candidates.iter().take(7).enumerate() {
                let btn = gtk::Button::new();
                btn.add_css_class("vkbd-cand-btn");
                if state.cursor == idx as i32 {
                    btn.add_css_class("is-active");
                }
                btn.set_focusable(false);
                let label = gtk::Label::new(Some(word));
                label.set_ellipsize(gtk::pango::EllipsizeMode::End);
                btn.set_child(Some(&label));
                let cmds = self.commands.clone();
                attach_instant_press(&btn, move || {
                    let _ = cmds.try_send(AppCommand::VkbdSelectCandidate(idx));
                });
                self.cand_scroll_box.append(&btn);
            }
            if state.has_prev || state.has_next {
                let prev = gtk::Button::new();
                prev.add_css_class("vkbd-cand-page");
                prev.set_focusable(false);
                prev.set_sensitive(state.has_prev);
                prev.set_child(Some(&gtk::Image::from_icon_name("go-previous-symbolic")));
                let cmds_p = self.commands.clone();
                attach_instant_press(&prev, move || {
                    let _ = cmds_p.try_send(AppCommand::VkbdPageCandidates { next: false });
                });
                self.cand_scroll_box.append(&prev);

                let next = gtk::Button::new();
                next.add_css_class("vkbd-cand-page");
                next.set_focusable(false);
                next.set_sensitive(state.has_next);
                next.set_child(Some(&gtk::Image::from_icon_name("go-next-symbolic")));
                let cmds_n = self.commands.clone();
                attach_instant_press(&next, move || {
                    let _ = cmds_n.try_send(AppCommand::VkbdPageCandidates { next: true });
                });
                self.cand_scroll_box.append(&next);
            }
        }
    }

    pub fn set_orientation(&self, orientation: ScreenOrientation) {
        self.orientation.set(orientation);
        self.apply_height();
        if self.visible.get() && self.layer_shell {
            self.window.set_exclusive_zone(self.target_height() as i32);
        }
    }

    pub fn set_theme_class(&self, class: &str) {
        self.window.remove_css_class("theme-light");
        self.window.remove_css_class("theme-dark");
        self.window.add_css_class(class);
    }

    pub fn set_form(&self, form: FormFactor) {
        self.window.remove_css_class("mode-desktop");
        self.window.remove_css_class("mode-tablet");
        self.window.add_css_class(form.css_class());
    }

    pub fn apply_config(&self, cfg: &VkbdConfig) {
        self.landscape_height
            .set(cfg.landscape_height.max(VKBD_LANDSCAPE_MIN_HEIGHT));
        self.portrait_height
            .set(cfg.portrait_height.max(VKBD_PORTRAIT_MIN_HEIGHT));
        self.apply_height();
        if self.visible.get() && self.layer_shell {
            self.window.set_exclusive_zone(self.target_height() as i32);
        }
    }

    fn target_height(&self) -> u32 {
        match self.orientation.get() {
            ScreenOrientation::Rotate90 | ScreenOrientation::Rotate270 => {
                self.portrait_height.get()
            }
            ScreenOrientation::Normal | ScreenOrientation::Rotate180 => self.landscape_height.get(),
        }
    }

    fn apply_height(&self) {
        let h = self.target_height() as i32;
        self.panel.set_size_request(-1, h);
    }

    fn build_shortcuts(self: &Rc<Self>) {
        let specs = [
            ("Esc", KeyCode::KEY_ESC, false),
            ("Tab", KeyCode::KEY_TAB, false),
            ("全选", KeyCode::KEY_A, true),
            ("复制", KeyCode::KEY_C, true),
            ("粘贴", KeyCode::KEY_V, true),
        ];
        for (text, code, ctrl) in specs {
            let btn = gtk::Button::new();
            btn.add_css_class("vkbd-shortcut-chip");
            btn.set_focusable(false);
            btn.set_child(Some(&gtk::Label::new(Some(text))));
            let cmds = self.commands.clone();
            attach_instant_press(&btn, move || {
                if let Err(error) = cmds.try_send(AppCommand::VkbdKey {
                    code: code.0,
                    shift: false,
                    ctrl,
                }) {
                    warn!(%error, text, "发送软键盘快捷操作失败");
                }
            });
            self.shortcut_box.append(&btn);
        }
    }

    fn build_alpha_page(self: &Rc<Self>) {
        let grid = make_keyboard_grid();

        // Row 0: 1 2 3 4 5 6 7 8 9 0 - = (12×4=48) + ⌫(8) = 56
        let row0 = [
            ("1", "!", KeyCode::KEY_1),
            ("2", "@", KeyCode::KEY_2),
            ("3", "#", KeyCode::KEY_3),
            ("4", "$", KeyCode::KEY_4),
            ("5", "%", KeyCode::KEY_5),
            ("6", "^", KeyCode::KEY_6),
            ("7", "&", KeyCode::KEY_7),
            ("8", "*", KeyCode::KEY_8),
            ("9", "(", KeyCode::KEY_9),
            ("0", ")", KeyCode::KEY_0),
            ("-", "_", KeyCode::KEY_MINUS),
            ("=", "+", KeyCode::KEY_EQUAL),
        ];
        for (i, (normal, shifted, code)) in row0.into_iter().enumerate() {
            let btn = self.make_char_key(normal, shifted, code, true);
            grid.attach(&btn, (i as i32) * 4, 0, 4, 1);
        }
        let bs = self.make_repeat_icon_key("edit-clear-symbolic", KeyCode::KEY_BACKSPACE, true);
        grid.attach(&bs, 48, 0, 8, 1);

        // Row 1: Tab(6) + q..p(10×4=40) + [(5) + ](5) = 56
        let tab = self.make_simple_key("Tab", KeyCode::KEY_TAB, true);
        grid.attach(&tab, 0, 1, 6, 1);
        let row1 = [
            ("q", "Q", KeyCode::KEY_Q),
            ("w", "W", KeyCode::KEY_W),
            ("e", "E", KeyCode::KEY_E),
            ("r", "R", KeyCode::KEY_R),
            ("t", "T", KeyCode::KEY_T),
            ("y", "Y", KeyCode::KEY_Y),
            ("u", "U", KeyCode::KEY_U),
            ("i", "I", KeyCode::KEY_I),
            ("o", "O", KeyCode::KEY_O),
            ("p", "P", KeyCode::KEY_P),
        ];
        for (i, (normal, shifted, code)) in row1.into_iter().enumerate() {
            let btn = self.make_char_key(normal, shifted, code, false);
            grid.attach(&btn, 6 + (i as i32) * 4, 1, 4, 1);
        }
        grid.attach(
            &self.make_char_key("[", "{", KeyCode::KEY_LEFTBRACE, true),
            46,
            1,
            5,
            1,
        );
        grid.attach(
            &self.make_char_key("]", "}", KeyCode::KEY_RIGHTBRACE, true),
            51,
            1,
            5,
            1,
        );

        // Row 2: a..l ; '(11×4=44) + \(4) + ↵(8) = 56
        let row2 = [
            ("a", "A", KeyCode::KEY_A),
            ("s", "S", KeyCode::KEY_S),
            ("d", "D", KeyCode::KEY_D),
            ("f", "F", KeyCode::KEY_F),
            ("g", "G", KeyCode::KEY_G),
            ("h", "H", KeyCode::KEY_H),
            ("j", "J", KeyCode::KEY_J),
            ("k", "K", KeyCode::KEY_K),
            ("l", "L", KeyCode::KEY_L),
            (";", ":", KeyCode::KEY_SEMICOLON),
            ("'", "\"", KeyCode::KEY_APOSTROPHE),
            ("\\", "|", KeyCode::KEY_BACKSLASH),
        ];
        for (i, (normal, shifted, code)) in row2.into_iter().enumerate() {
            let is_fn = i >= 9;
            let btn = self.make_char_key(normal, shifted, code, is_fn);
            grid.attach(&btn, (i as i32) * 4, 2, 4, 1);
        }
        let enter = self.make_enter_key();
        grid.attach(&enter, 48, 2, 8, 1);

        // Row 3: ⇧(8) + z..m , . /(10×4=40) + ⇧(8) = 56
        grid.attach(&self.make_shift_key(), 0, 3, 8, 1);
        let row3 = [
            ("z", "Z", KeyCode::KEY_Z),
            ("x", "X", KeyCode::KEY_X),
            ("c", "C", KeyCode::KEY_C),
            ("v", "V", KeyCode::KEY_V),
            ("b", "B", KeyCode::KEY_B),
            ("n", "N", KeyCode::KEY_N),
            ("m", "M", KeyCode::KEY_M),
            (",", "<", KeyCode::KEY_COMMA),
            (".", ">", KeyCode::KEY_DOT),
            ("/", "?", KeyCode::KEY_SLASH),
        ];
        for (i, (normal, shifted, code)) in row3.into_iter().enumerate() {
            let is_fn = i >= 7;
            let btn = self.make_char_key(normal, shifted, code, is_fn);
            grid.attach(&btn, 8 + (i as i32) * 4, 3, 4, 1);
        }
        grid.attach(&self.make_shift_key(), 48, 3, 8, 1);

        // Row 4: &123(6) + 中/英(5) + Ctrl(5) + 空格(20) + ←(4) + ↑(4) + ↓(4) + →(4) + 收起(4) = 56
        self.attach_bottom_row(&grid, "&123", "symbols", true);

        self.stack.add_named(&grid, Some("alpha"));
    }

    fn build_symbols_page(self: &Rc<Self>) {
        let grid = make_keyboard_grid();

        // Row 0: ! @ # $ % ^ & * ( ) _ +(12×4=48) + ⌫(8) = 56
        let row0 = [
            ("!", KeyCode::KEY_1, true),
            ("@", KeyCode::KEY_2, true),
            ("#", KeyCode::KEY_3, true),
            ("$", KeyCode::KEY_4, true),
            ("%", KeyCode::KEY_5, true),
            ("^", KeyCode::KEY_6, true),
            ("&", KeyCode::KEY_7, true),
            ("*", KeyCode::KEY_8, true),
            ("(", KeyCode::KEY_9, true),
            (")", KeyCode::KEY_0, true),
            ("_", KeyCode::KEY_MINUS, true),
            ("+", KeyCode::KEY_EQUAL, true),
        ];
        for (i, (text, code, shift)) in row0.into_iter().enumerate() {
            let btn = self.make_fixed_key(text, code, shift, false);
            grid.attach(&btn, (i as i32) * 4, 0, 4, 1);
        }
        let bs = self.make_repeat_icon_key("edit-clear-symbolic", KeyCode::KEY_BACKSPACE, true);
        grid.attach(&bs, 48, 0, 8, 1);

        // Row 1: ` ~ \ | { } < > : " = /(12×4=48) + Del(8) = 56
        let row1 = [
            ("`", KeyCode::KEY_GRAVE, false),
            ("~", KeyCode::KEY_GRAVE, true),
            ("\\", KeyCode::KEY_BACKSLASH, false),
            ("|", KeyCode::KEY_BACKSLASH, true),
            ("{", KeyCode::KEY_LEFTBRACE, true),
            ("}", KeyCode::KEY_RIGHTBRACE, true),
            ("<", KeyCode::KEY_COMMA, true),
            (">", KeyCode::KEY_DOT, true),
            (":", KeyCode::KEY_SEMICOLON, true),
            ("\"", KeyCode::KEY_APOSTROPHE, true),
            ("=", KeyCode::KEY_EQUAL, false),
            ("/", KeyCode::KEY_SLASH, false),
        ];
        for (i, (text, code, shift)) in row1.into_iter().enumerate() {
            let btn = self.make_fixed_key(text, code, shift, false);
            grid.attach(&btn, (i as i32) * 4, 1, 4, 1);
        }
        let del = self.make_simple_key("Del", KeyCode::KEY_DELETE, true);
        grid.attach(&del, 48, 1, 8, 1);

        // Row 2: 1..0 ?(11×4=44) + ↵(12) = 56
        let row2 = [
            ("1", KeyCode::KEY_1, false),
            ("2", KeyCode::KEY_2, false),
            ("3", KeyCode::KEY_3, false),
            ("4", KeyCode::KEY_4, false),
            ("5", KeyCode::KEY_5, false),
            ("6", KeyCode::KEY_6, false),
            ("7", KeyCode::KEY_7, false),
            ("8", KeyCode::KEY_8, false),
            ("9", KeyCode::KEY_9, false),
            ("0", KeyCode::KEY_0, false),
            ("?", KeyCode::KEY_SLASH, true),
        ];
        for (i, (text, code, shift)) in row2.into_iter().enumerate() {
            let btn = self.make_fixed_key(text, code, shift, false);
            grid.attach(&btn, (i as i32) * 4, 2, 4, 1);
        }
        grid.attach(&self.make_enter_key(), 44, 2, 12, 1);

        // Row 3: Esc(5) Tab(5) Home(5) End(5) PgUp(5) PgDn(5) Del(5) F1(4) F2(4) F5(4) F11(4) F12(5) = 56
        let row3 = [
            ("Esc", KeyCode::KEY_ESC, 5),
            ("Tab", KeyCode::KEY_TAB, 5),
            ("Home", KeyCode::KEY_HOME, 5),
            ("End", KeyCode::KEY_END, 5),
            ("PgUp", KeyCode::KEY_PAGEUP, 5),
            ("PgDn", KeyCode::KEY_PAGEDOWN, 5),
            ("Del", KeyCode::KEY_DELETE, 5),
            ("F1", KeyCode::KEY_F1, 4),
            ("F2", KeyCode::KEY_F2, 4),
            ("F5", KeyCode::KEY_F5, 4),
            ("F11", KeyCode::KEY_F11, 4),
            ("F12", KeyCode::KEY_F12, 5),
        ];
        let mut col = 0;
        for (text, code, span) in row3 {
            let btn = self.make_simple_key(text, code, true);
            grid.attach(&btn, col, 3, span, 1);
            col += span;
        }

        // Row 4
        self.attach_bottom_row(&grid, "ABC", "alpha", false);

        self.stack.add_named(&grid, Some("symbols"));
    }

    fn attach_bottom_row(
        self: &Rc<Self>,
        grid: &gtk::Grid,
        switch_text: &str,
        target_page: &'static str,
        primary_labels: bool,
    ) {
        let switch_btn = gtk::Button::new();
        switch_btn.add_css_class("vkbd-key");
        switch_btn.add_css_class("vkbd-key-fn");
        switch_btn.set_focusable(false);
        switch_btn.set_child(Some(&gtk::Label::new(Some(switch_text))));
        {
            let stack = self.stack.clone();
            attach_instant_press(&switch_btn, move || {
                stack.set_visible_child_name(target_page);
            });
        }
        grid.attach(&switch_btn, 0, 4, 6, 1);

        let im_btn = gtk::Button::new();
        im_btn.add_css_class("vkbd-key");
        im_btn.add_css_class("vkbd-key-fn");
        im_btn.set_focusable(false);
        if primary_labels {
            im_btn.set_child(Some(&self.im_key_label));
        } else {
            im_btn.set_child(Some(&gtk::Label::new(Some("中/英"))));
        }
        {
            let cmds = self.commands.clone();
            attach_instant_press(&im_btn, move || {
                let _ = cmds.try_send(AppCommand::VkbdToggleIm);
            });
        }
        grid.attach(&im_btn, 6, 4, 5, 1);

        grid.attach(&self.make_ctrl_key(), 11, 4, 5, 1);

        let space_btn = gtk::Button::new();
        space_btn.add_css_class("vkbd-key");
        space_btn.add_css_class("vkbd-key-space");
        space_btn.set_focusable(false);
        if primary_labels {
            space_btn.set_child(Some(&self.space_label));
        } else {
            space_btn.set_child(Some(&gtk::Label::new(Some("空格"))));
        }
        {
            let weak = Rc::downgrade(self);
            attach_instant_press(&space_btn, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.send_key_with_mods(KeyCode::KEY_SPACE, false);
                }
            });
        }
        grid.attach(&space_btn, 16, 4, 20, 1);

        grid.attach(
            &self.make_repeat_icon_key("go-previous-symbolic", KeyCode::KEY_LEFT, true),
            36,
            4,
            4,
            1,
        );
        grid.attach(
            &self.make_repeat_icon_key("go-up-symbolic", KeyCode::KEY_UP, true),
            40,
            4,
            4,
            1,
        );
        grid.attach(
            &self.make_repeat_icon_key("go-down-symbolic", KeyCode::KEY_DOWN, true),
            44,
            4,
            4,
            1,
        );
        grid.attach(
            &self.make_repeat_icon_key("go-next-symbolic", KeyCode::KEY_RIGHT, true),
            48,
            4,
            4,
            1,
        );

        let hide_btn = gtk::Button::new();
        hide_btn.add_css_class("vkbd-key");
        hide_btn.add_css_class("vkbd-key-fn");
        hide_btn.set_focusable(false);
        hide_btn.set_child(Some(&gtk::Image::from_icon_name("input-keyboard-symbolic")));
        {
            let cmds = self.commands.clone();
            attach_instant_press(&hide_btn, move || {
                let _ = cmds.try_send(AppCommand::VkbdHide);
            });
        }
        grid.attach(&hide_btn, 52, 4, 4, 1);
    }

    fn make_char_key(
        self: &Rc<Self>,
        normal: &'static str,
        shifted: &'static str,
        code: KeyCode,
        is_fn: bool,
    ) -> gtk::Button {
        let btn = gtk::Button::new();
        btn.add_css_class("vkbd-key");
        if is_fn {
            btn.add_css_class("vkbd-key-fn");
        }
        btn.set_focusable(false);
        let label = gtk::Label::new(Some(normal));
        btn.set_child(Some(&label));
        self.char_keys.borrow_mut().push(CharKeyRef {
            label,
            normal,
            shifted,
        });
        let weak = Rc::downgrade(self);
        attach_instant_press(&btn, move || {
            if let Some(ui) = weak.upgrade() {
                ui.send_key_with_mods(code, true);
            }
        });
        btn
    }

    fn make_fixed_key(
        self: &Rc<Self>,
        text: &'static str,
        code: KeyCode,
        shift: bool,
        is_fn: bool,
    ) -> gtk::Button {
        let btn = gtk::Button::new();
        btn.add_css_class("vkbd-key");
        if is_fn {
            btn.add_css_class("vkbd-key-fn");
        }
        btn.set_focusable(false);
        btn.set_child(Some(&gtk::Label::new(Some(text))));
        let weak = Rc::downgrade(self);
        attach_instant_press(&btn, move || {
            if let Some(ui) = weak.upgrade() {
                let ctrl = ui.ctrl_active.replace(false);
                ui.sync_ctrl_visual();
                if let Err(error) = ui.commands.try_send(AppCommand::VkbdKey {
                    code: code.0,
                    shift,
                    ctrl,
                }) {
                    warn!(%error, text, "发送符号按键失败");
                }
            }
        });
        btn
    }

    fn make_simple_key(
        self: &Rc<Self>,
        text: &'static str,
        code: KeyCode,
        is_fn: bool,
    ) -> gtk::Button {
        let btn = gtk::Button::new();
        btn.add_css_class("vkbd-key");
        if is_fn {
            btn.add_css_class("vkbd-key-fn");
        }
        btn.set_focusable(false);
        btn.set_child(Some(&gtk::Label::new(Some(text))));
        let weak = Rc::downgrade(self);
        attach_instant_press(&btn, move || {
            if let Some(ui) = weak.upgrade() {
                ui.send_key_with_mods(code, false);
            }
        });
        btn
    }

    fn make_enter_key(self: &Rc<Self>) -> gtk::Button {
        let btn = gtk::Button::new();
        btn.add_css_class("vkbd-key");
        btn.add_css_class("vkbd-key-accent");
        btn.set_focusable(false);
        let label = gtk::Label::new(Some("↵"));
        btn.set_child(Some(&label));
        let weak = Rc::downgrade(self);
        attach_instant_press(&btn, move || {
            if let Some(ui) = weak.upgrade() {
                ui.send_key_with_mods(KeyCode::KEY_ENTER, false);
            }
        });
        btn
    }

    fn make_shift_key(self: &Rc<Self>) -> gtk::Button {
        let btn = gtk::Button::new();
        btn.add_css_class("vkbd-key");
        btn.add_css_class("vkbd-key-fn");
        btn.set_focusable(false);
        btn.set_child(Some(&gtk::Image::from_icon_name("go-up-symbolic")));
        self.shift_buttons.borrow_mut().push(btn.clone());
        let weak = Rc::downgrade(self);
        attach_instant_press(&btn, move || {
            if let Some(ui) = weak.upgrade() {
                ui.on_shift_tap();
            }
        });
        btn
    }

    fn make_ctrl_key(self: &Rc<Self>) -> gtk::Button {
        let btn = gtk::Button::new();
        btn.add_css_class("vkbd-key");
        btn.add_css_class("vkbd-key-fn");
        btn.set_focusable(false);
        btn.set_child(Some(&gtk::Label::new(Some("Ctrl"))));
        self.ctrl_buttons.borrow_mut().push(btn.clone());
        let weak = Rc::downgrade(self);
        attach_instant_press(&btn, move || {
            if let Some(ui) = weak.upgrade() {
                let next = !ui.ctrl_active.get();
                ui.ctrl_active.set(next);
                ui.sync_ctrl_visual();
            }
        });
        btn
    }

    fn make_repeat_icon_key(
        self: &Rc<Self>,
        icon_name: &'static str,
        code: KeyCode,
        is_fn: bool,
    ) -> gtk::Button {
        let btn = gtk::Button::new();
        btn.add_css_class("vkbd-key");
        if is_fn {
            btn.add_css_class("vkbd-key-fn");
        }
        btn.set_focusable(false);
        btn.set_child(Some(&gtk::Image::from_icon_name(icon_name)));

        let guard = Rc::new(RefCell::new(RepeatGuard::new()));
        self.repeat_guards.borrow_mut().push(Rc::clone(&guard));

        let gesture = gtk::GestureClick::new();
        gesture.set_button(gtk::gdk::BUTTON_PRIMARY);
        let btn_p = btn.clone();
        let guard_p = Rc::clone(&guard);
        let weak = Rc::downgrade(self);
        gesture.connect_pressed(move |_, _, _, _| {
            btn_p.add_css_class("is-pressed");
            let mut g = guard_p.borrow_mut();
            g.cancel();
            g.active.set(true);
            if let Some(ui) = weak.upgrade() {
                ui.send_key_with_mods(code, false);
            }
            let active_delay = Rc::clone(&g.active);
            let guard_delay = Rc::clone(&guard_p);
            let weak_delay = weak.clone();
            g.delay_source = Some(glib::timeout_add_local_once(
                Duration::from_millis(VKBD_REPEAT_DELAY_MS),
                move || {
                    guard_delay.borrow_mut().delay_source = None;
                    if !active_delay.get() {
                        return;
                    }
                    let active_tick = Rc::clone(&active_delay);
                    let weak_tick = weak_delay.clone();
                    let source_id = glib::timeout_add_local(
                        Duration::from_millis(VKBD_REPEAT_INTERVAL_MS),
                        move || {
                            if !active_tick.get() {
                                return glib::ControlFlow::Break;
                            }
                            if let Some(ui) = weak_tick.upgrade() {
                                ui.send_key_with_mods(code, false);
                                glib::ControlFlow::Continue
                            } else {
                                glib::ControlFlow::Break
                            }
                        },
                    );
                    guard_delay.borrow_mut().repeat_source = Some(source_id);
                },
            ));
        });

        let btn_r = btn.clone();
        let guard_r = Rc::clone(&guard);
        gesture.connect_released(move |_, _, _, _| {
            btn_r.remove_css_class("is-pressed");
            guard_r.borrow_mut().cancel();
        });
        let btn_s = btn.clone();
        let guard_s = Rc::clone(&guard);
        gesture.connect_stopped(move |_| {
            btn_s.remove_css_class("is-pressed");
            guard_s.borrow_mut().cancel();
        });
        let btn_c = btn.clone();
        let guard_c = guard;
        gesture.connect_cancel(move |_, _| {
            btn_c.remove_css_class("is-pressed");
            guard_c.borrow_mut().cancel();
        });
        btn.add_controller(gesture);
        btn
    }

    fn on_shift_tap(&self) {
        let now = Instant::now();
        let double_tap = self
            .last_shift_tap
            .get()
            .is_some_and(|prev| now.duration_since(prev) <= Duration::from_millis(VKBD_DOUBLE_TAP_CAPS_MS));
        let next = match self.shift_mode.get() {
            ShiftMode::Off => ShiftMode::Once,
            ShiftMode::Once if double_tap => ShiftMode::CapsLock,
            ShiftMode::Once | ShiftMode::CapsLock => ShiftMode::Off,
        };
        self.last_shift_tap.set(Some(now));
        self.shift_mode.set(next);
        self.sync_shift_visual();
    }

    fn send_key_with_mods(&self, code: KeyCode, consume_shift: bool) {
        let shift_mode = self.shift_mode.get();
        let shift = shift_mode != ShiftMode::Off;
        let ctrl = self.ctrl_active.replace(false);
        if ctrl {
            self.sync_ctrl_visual();
        }
        if let Err(error) = self.commands.try_send(AppCommand::VkbdKey {
            code: code.0,
            shift,
            ctrl,
        }) {
            warn!(%error, key = code.0, "发送软键盘按键失败");
        }
        if consume_shift && shift_mode == ShiftMode::Once {
            self.shift_mode.set(ShiftMode::Off);
            self.sync_shift_visual();
        }
    }

    fn sync_shift_visual(&self) {
        let mode = self.shift_mode.get();
        let upper = mode != ShiftMode::Off;
        for btn in self.shift_buttons.borrow().iter() {
            btn.remove_css_class("is-active");
            btn.remove_css_class("is-locked");
            match mode {
                ShiftMode::Off => {}
                ShiftMode::Once => btn.add_css_class("is-active"),
                ShiftMode::CapsLock => btn.add_css_class("is-locked"),
            }
        }
        for key in self.char_keys.borrow().iter() {
            key.label
                .set_text(if upper { key.shifted } else { key.normal });
        }
    }

    fn sync_ctrl_visual(&self) {
        let active = self.ctrl_active.get();
        for btn in self.ctrl_buttons.borrow().iter() {
            if active {
                btn.add_css_class("is-active");
            } else {
                btn.remove_css_class("is-active");
            }
        }
    }

    fn reset_modifiers(&self) {
        self.shift_mode.set(ShiftMode::Off);
        self.ctrl_active.set(false);
        self.last_shift_tap.set(None);
        self.sync_shift_visual();
        self.sync_ctrl_visual();
    }

    fn cancel_all_repeats(&self) {
        for guard in self.repeat_guards.borrow().iter() {
            guard.borrow_mut().cancel();
        }
    }
}

fn make_keyboard_grid() -> gtk::Grid {
    let grid = gtk::Grid::new();
    grid.add_css_class("vkbd-grid");
    grid.set_column_homogeneous(true);
    grid.set_row_homogeneous(true);
    grid.set_column_spacing(VKBD_COL_SPACING);
    grid.set_row_spacing(VKBD_ROW_SPACING);
    grid.set_hexpand(true);
    grid.set_vexpand(true);
    grid
}

fn attach_instant_press<F>(button: &gtk::Button, on_press: F)
where
    F: Fn() + 'static,
{
    let gesture = gtk::GestureClick::new();
    gesture.set_button(gtk::gdk::BUTTON_PRIMARY);
    let btn_p = button.clone();
    gesture.connect_pressed(move |_, _, _, _| {
        btn_p.add_css_class("is-pressed");
        on_press();
    });
    let btn_r = button.clone();
    gesture.connect_released(move |_, _, _, _| {
        btn_r.remove_css_class("is-pressed");
    });
    let btn_s = button.clone();
    gesture.connect_stopped(move |_| {
        btn_s.remove_css_class("is-pressed");
    });
    let btn_c = button.clone();
    gesture.connect_cancel(move |_, _| {
        btn_c.remove_css_class("is-pressed");
    });
    button.add_controller(gesture);
}

fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

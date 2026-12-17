//! Spike V2 验证用：一个带自动聚焦输入框的 GTK4 小窗口。
//! 启动后让 Entry 获焦，观察 PaPaPad 日志里的 fcitx 焦点变化。

use std::time::Duration;

use gtk4 as gtk;
use gtk4::prelude::*;

fn main() {
    let app = gtk::Application::new(
        Some("io.github.tomdan.papapad.focus-test"),
        gtk::gio::ApplicationFlags::empty(),
    );
    app.connect_activate(|app| {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("PaPaPad Focus Test"));
        window.set_default_size(420, 110);
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some("PaPaPad focus test — 点击或直接输入"));
        window.set_child(Some(&entry));
        window.present();
        let entry_for_focus = entry.clone();
        gtk::glib::timeout_add_local_once(Duration::from_millis(300), move || {
            entry_for_focus.grab_focus();
            println!("FOCUS_TEST_ENTRY_FOCUSED");
        });
    });
    let _ = app.run();
}

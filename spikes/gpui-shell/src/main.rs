fn main() {
    #[cfg(target_os = "linux")]
    spike::main();

    #[cfg(not(target_os = "linux"))]
    eprintln!("papapad-gpui-spike 需要在 Linux + Wayland（如 Surface Pro 7+ / niri）上运行。");
}

#[cfg(target_os = "linux")]
mod spike {
    use std::time::Duration;

    use chrono::Local;
    use gpui::{
        App, Bounds, Context, Global, Size, Window, WindowBackgroundAppearance, WindowBounds,
        WindowHandle, WindowKind, WindowOptions, black, div, layer_shell::*, point, prelude::*, px,
        rgba, white,
    };
    use gpui_platform::application;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ThemeMode {
        Dark,
        Light,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum DockMode {
        Desktop,
        TabletHidden,
    }

    struct SpikeState {
        theme: ThemeMode,
        dock_mode: DockMode,
        dock_handle: Option<WindowHandle<DockView>>,
        topbar_taps: usize,
        dock_taps: [usize; 4],
        active_app: usize,
    }

    impl Global for SpikeState {}

    impl Default for SpikeState {
        fn default() -> Self {
            Self {
                theme: ThemeMode::Dark,
                dock_mode: DockMode::Desktop,
                dock_handle: None,
                topbar_taps: 0,
                dock_taps: [0; 4],
                active_app: 0,
            }
        }
    }

    fn open_dock_window(cx: &mut App) {
        let task = cx.open_window(
            WindowOptions {
                titlebar: None,
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(0.), px(0.)),
                    size: Size::new(px(800.), px(56.)),
                })),
                app_id: Some("papapad-gpui-dock".to_string()),
                window_background: WindowBackgroundAppearance::Transparent,
                kind: WindowKind::LayerShell(LayerShellOptions {
                    namespace: "papapad-gpui-dock".to_string(),
                    layer: Layer::Top,
                    anchor: Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                    exclusive_zone: Some(px(64.)),
                    margin: Some((px(0.), px(0.), px(8.), px(0.))),
                    keyboard_interactivity: KeyboardInteractivity::None,
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| cx.new(|_| DockView),
        );

        cx.spawn(async move |cx| {
            match task.await {
                Ok(handle) => {
                    let _ = cx.update(|cx| {
                        let state = cx.global_mut::<SpikeState>();
                        if state.dock_mode == DockMode::Desktop {
                            state.dock_handle = Some(handle);
                        } else {
                            let _ = handle.update(cx, |_, window, _| window.remove_window());
                        }
                        cx.refresh_windows();
                    });
                }
                Err(err) => eprintln!("打开 dock 窗口失败: {err:?}"),
            }
        })
        .detach();
    }

    fn toggle_dock_mode(cx: &mut App) {
        let state = cx.global_mut::<SpikeState>();
        match state.dock_mode {
            DockMode::Desktop => {
                state.dock_mode = DockMode::TabletHidden;
                if let Some(handle) = state.dock_handle.take() {
                    let _ = handle.update(cx, |_, window, _| {
                        window.remove_window();
                    });
                }
            }
            DockMode::TabletHidden => {
                state.dock_mode = DockMode::Desktop;
                open_dock_window(cx);
            }
        }
        cx.refresh_windows();
    }

    struct TopBarView;

    impl TopBarView {
        fn new(cx: &mut Context<Self>) -> Self {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            })
            .detach();

            Self
        }
    }

    impl Render for TopBarView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let state = cx.global::<SpikeState>();
            let is_dark = state.theme == ThemeMode::Dark;
            let dock_label = match state.dock_mode {
                DockMode::Desktop => "Dock: Desktop (64px)",
                DockMode::TabletHidden => "Dock: Tablet (Hidden)",
            };
            let theme_label = if is_dark {
                "Dynamic Island · Dark"
            } else {
                "Dynamic Island · Light"
            };
            let taps = state.topbar_taps;
            let now = Local::now().format("%H:%M:%S").to_string();

            let bar_bg = if is_dark {
                rgba(0x0f172ab8)
            } else {
                rgba(0xf8fafcb8)
            };
            let fg = if is_dark { white() } else { black() };
            let pill_bg = if is_dark {
                rgba(0xffffff24)
            } else {
                rgba(0x0f172a18)
            };
            let accent_bg = rgba(0x2563ebe0);

            div()
                .size_full()
                .h(px(32.))
                .px(px(12.))
                .flex()
                .items_center()
                .justify_between()
                .bg(bar_bg)
                .text_color(fg)
                .text_xs()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(now),
                        )
                        .child(
                            div()
                                .id("topbar-tap-counter")
                                .px(px(8.))
                                .py(px(2.))
                                .rounded_full()
                                .bg(pill_bg)
                                .cursor_pointer()
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.global_mut::<SpikeState>().topbar_taps += 1;
                                    cx.notify();
                                }))
                                .child(format!("Taps: {taps}")),
                        ),
                )
                .child(
                    div()
                        .id("dynamic-island-toggle")
                        .px(px(14.))
                        .py(px(3.))
                        .rounded_full()
                        .bg(accent_bg)
                        .text_color(white())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .cursor_pointer()
                        .on_click(cx.listener(|_, _, _, cx| {
                            let state = cx.global_mut::<SpikeState>();
                            state.theme = match state.theme {
                                ThemeMode::Dark => ThemeMode::Light,
                                ThemeMode::Light => ThemeMode::Dark,
                            };
                            cx.refresh_windows();
                        }))
                        .child(theme_label),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .id("dock-mode-toggle")
                                .px(px(10.))
                                .py(px(3.))
                                .rounded_full()
                                .bg(pill_bg)
                                .cursor_pointer()
                                .on_click(cx.listener(|_, _, _, cx| {
                                    toggle_dock_mode(cx);
                                }))
                                .child(dock_label),
                        )
                        .child(
                            div()
                                .id("spike-quit")
                                .px(px(10.))
                                .py(px(3.))
                                .rounded_full()
                                .bg(rgba(0xe11d48d9))
                                .text_color(white())
                                .cursor_pointer()
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.quit();
                                }))
                                .child("退出"),
                        ),
                )
        }
    }

    struct DockView;

    impl Render for DockView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let state = cx.global::<SpikeState>();
            let is_dark = state.theme == ThemeMode::Dark;
            let active = state.active_app;
            let taps = state.dock_taps;

            let dock_bg = if is_dark {
                rgba(0x0f172aa8)
            } else {
                rgba(0xffffffa8)
            };
            let border = if is_dark {
                rgba(0xffffff28)
            } else {
                rgba(0x0f172a20)
            };
            let fg = if is_dark { white() } else { black() };
            let inactive_bg = if is_dark {
                rgba(0xffffff1a)
            } else {
                rgba(0x0f172a12)
            };
            let active_bg = rgba(0x2563ebe8);

            let labels = ["Start", "Files", "Browser", "Term"];

            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(14.))
                        .py(px(8.))
                        .rounded(px(18.))
                        .bg(dock_bg)
                        .border_1()
                        .border_color(border)
                        .text_color(fg)
                        .text_sm()
                        .children(labels.into_iter().enumerate().map(|(idx, label)| {
                            let is_active = idx == active;
                            let count = taps[idx];
                            div()
                                .id(("dock-item", idx))
                                .px(px(14.))
                                .py(px(6.))
                                .rounded(px(12.))
                                .bg(if is_active { active_bg } else { inactive_bg })
                                .text_color(if is_active { white() } else { fg })
                                .cursor_pointer()
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    let state = cx.global_mut::<SpikeState>();
                                    state.active_app = idx;
                                    state.dock_taps[idx] += 1;
                                    cx.notify();
                                }))
                                .child(format!("{label} ({count})"))
                        })),
                )
        }
    }

    pub fn main() {
        application().run(|cx: &mut App| {
            cx.set_global(SpikeState::default());

            cx.open_window(
                WindowOptions {
                    titlebar: None,
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: point(px(0.), px(0.)),
                        size: Size::new(px(800.), px(32.)),
                    })),
                    app_id: Some("papapad-gpui-topbar".to_string()),
                    window_background: WindowBackgroundAppearance::Transparent,
                    kind: WindowKind::LayerShell(LayerShellOptions {
                        namespace: "papapad-gpui-topbar".to_string(),
                        layer: Layer::Top,
                        anchor: Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
                        exclusive_zone: Some(px(32.)),
                        keyboard_interactivity: KeyboardInteractivity::None,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |_, cx| cx.new(TopBarView::new),
            )
            .detach_and_log_err(cx);

            open_dock_window(cx);
        });
    }
}

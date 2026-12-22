//! UI 入口：Phase 1 起由 TopBarSurface 接管；后续 Phase 会在 ui/ 下加 Dock / 面板等。

pub mod auth_screen;
pub mod calendar_app;
pub mod calendar_popup;
pub mod center_panel;
pub mod desktop_menu;
pub mod dock;
pub mod greeter;
pub mod island_card;
pub mod lock_screen;
pub mod metrics;
pub mod power_menu;
pub mod rotation_fade;
pub mod settings;
pub mod shutdown_splash;
pub mod start_menu;
pub mod topbar;

pub use topbar::present;

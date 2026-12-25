//! CSS 无法表达的布局常量集中在此（按需再按 FormFactor 扩展）。

/// 桌面模式底部 Dock 的高度（也是 layer-shell exclusive zone）。
pub const DOCK_HEIGHT: i32 = 56;

/// 控制中心宽度（桌面 / 平板）。
pub const CONTROL_CENTER_WIDTH_DESKTOP: i32 = 360;
pub const CONTROL_CENTER_WIDTH_TABLET: i32 = 388;

/// 通知中心宽度（桌面 / 平板）。
pub const NOTIFY_CENTER_WIDTH_DESKTOP: i32 = 360;
pub const NOTIFY_CENTER_WIDTH_TABLET: i32 = 368;

/// 通知卡片固定宽度（配合 Fixed 实现无重排横向滑动清除）。
pub const NOTIFY_CARD_WIDTH_DESKTOP: i32 = 336;
pub const NOTIFY_CARD_WIDTH_TABLET: i32 = 344;

/// 弹窗距屏幕边缘与 Dock / TopBar 的留白。
pub const PANEL_EDGE_MARGIN: i32 = 12;
pub const PANEL_DOCK_GAP: i32 = 8;
pub const TABLET_TOPBAR_GAP: i32 = 42;

/// 单条通知左右滑动清除阈值（像素）。
pub const SWIPE_DISMISS_THRESHOLD: f64 = 84.0;

/// 右键菜单列表项间距、项内图标与文字间距、图标尺寸。
pub const CONTEXT_MENU_LIST_SPACING: i32 = 2;
pub const CONTEXT_MENU_ITEM_GAP: i32 = 10;
pub const CONTEXT_MENU_ICON_SIZE: i32 = 15;

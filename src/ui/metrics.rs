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

/// Polkit 验证卡片内部横向间距（CSS 无法表达 `GtkBox` 的 `spacing`）。
pub const POLKIT_HEADER_SPACING: i32 = 16;
pub const POLKIT_ACCOUNT_SPACING: i32 = 10;
pub const POLKIT_INLINE_SPACING: i32 = 8;
pub const POLKIT_ACTIONS_SPACING: i32 = 12;
pub const POLKIT_DETAILS_SPACING: i32 = 4;

/// Polkit 卡片内可换行文本的最大字符数，避免标签的自然宽度把 400px 卡片撑宽。
pub const POLKIT_TITLE_MAX_WIDTH_CHARS: i32 = 13;
pub const POLKIT_SUBTITLE_MAX_WIDTH_CHARS: i32 = 20;
pub const POLKIT_MESSAGE_MAX_WIDTH_CHARS: i32 = 26;
pub const POLKIT_HINT_MAX_WIDTH_CHARS: i32 = 26;
pub const POLKIT_DETAILS_MAX_WIDTH_CHARS: i32 = 28;
pub const POLKIT_USERNAME_MAX_WIDTH_CHARS: i32 = 14;

/// 详情区最大内容高度；超出后由 `GtkScrolledWindow` 滚动，避免平板模式遮挡键盘。
pub const POLKIT_DETAILS_MAX_HEIGHT: i32 = 160;

/// 平板形态下验证卡片距屏幕顶部的留白（桌面形态由合成器垂直居中）。
/// 叠加 `.polkit-dialog-pad` 的 32px 后顶边位于 96px，为错误提示与详情区在 wvkbd 上方留出空间。
pub const POLKIT_TABLET_TOP_MARGIN: i32 = 64;

/// 无 layer-shell 会话中退化成的单个普通窗口尺寸，仅用于让 Smoke 遮罩可见。
pub const POLKIT_FALLBACK_WINDOW_WIDTH: i32 = 560;
pub const POLKIT_FALLBACK_WINDOW_HEIGHT: i32 = 680;

/// 统一认证界面（方案 A · Fluent Spotlight）布局间距（CSS 无法表达 `GtkBox` / `GtkGrid` 的 `spacing`）。
pub const AUTH_TOPBAR_SPACING: i32 = 12;
pub const AUTH_CURTAIN_SPACING: i32 = 8;
pub const AUTH_CENTER_SPACING: i32 = 12;
pub const AUTH_INPUT_ROW_SPACING: i32 = 6;
pub const AUTH_KEYPAD_SPACING: u32 = 6;
pub const AUTH_USER_LIST_SPACING: i32 = 4;
pub const AUTH_USER_ROW_SPACING: i32 = 10;
pub const AUTH_POWER_MENU_SPACING: i32 = 2;
pub const AUTH_POWER_ITEM_SPACING: i32 = 10;

/// 电源菜单（Fluent 2 方案 D · 主次分层卡）布局间距与图标尺寸。
pub const POWER_MENU_HEADER_SPACING: i32 = 8;
pub const POWER_MENU_HERO_SPACING: i32 = 12;
pub const POWER_MENU_STRIP_SPACING_DESKTOP: i32 = 8;
pub const POWER_MENU_STRIP_SPACING_TABLET: i32 = 10;
pub const POWER_MENU_SUB_SPACING: i32 = 7;
pub const POWER_MENU_CLOSE_ICON_SIZE: i32 = 13;
pub const POWER_MENU_HERO_ICON_SIZE_DESKTOP: i32 = 19;
pub const POWER_MENU_HERO_ICON_SIZE_TABLET: i32 = 21;
pub const POWER_MENU_HERO_CHEVRON_SIZE: i32 = 16;
pub const POWER_MENU_SUB_ICON_SIZE_DESKTOP: i32 = 18;
pub const POWER_MENU_SUB_ICON_SIZE_TABLET: i32 = 20;

/// 原生 Fluent 2 平板软键盘布局间距与交互时间常量。
pub const VKBD_PANEL_SPACING: i32 = 8;
pub const VKBD_BAR_SPACING: i32 = 6;
pub const VKBD_CAND_SPACING: i32 = 6;
pub const VKBD_ROW_SPACING: u32 = 6;
pub const VKBD_COL_SPACING: u32 = 6;
pub const VKBD_LANDSCAPE_MIN_HEIGHT: u32 = 292;
pub const VKBD_PORTRAIT_MIN_HEIGHT: u32 = 332;
pub const VKBD_REPEAT_DELAY_MS: u64 = 380;
pub const VKBD_REPEAT_INTERVAL_MS: u64 = 65;
pub const VKBD_DOUBLE_TAP_CAPS_MS: u64 = 350;

//! 跨线程协议：后台 tokio → GTK 主线程用 `AppEvent`，GTK → 后台用 `AppCommand`。
//!
//! Phase 0 只定义当前开机自检需要的子集；后续 Phase 按
//! docs/component-architecture.md §三 扩展完整词表。

/// 后台发往 GTK 主线程的事件。
#[derive(Debug, Clone)]
pub enum AppEvent {
    /// 后台运行时已启动，可以接收命令。
    BackendReady { pid: u32 },
    /// 每秒一次的心跳，仅用于展示后台存活时间。
    Uptime { seconds: u64 },
    /// `RequestStatus` 的应答，用于验证双向通道。
    StatusReport { uptime_secs: u64 },
    /// `style/main.css` 发生变化（或收到手动重载命令），需要在主线程重新加载样式。
    StyleFileChanged,
}

/// GTK 主线程发往后台的的命令。
#[derive(Debug, Clone)]
pub enum AppCommand {
    /// 请求后台回报运行状态（Phase 0 的探活通路）。
    RequestStatus,
    /// 让后台回发一次 `StyleFileChanged`，用于验证 UI → 后台 → UI 的往返。
    ReloadStyle,
}

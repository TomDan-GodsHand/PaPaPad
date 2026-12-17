//! `AppStore`：在 GTK 主线程消费 `AppEvent`，维护可渲染的 `AppState` 镜像。
//! Phase 0 的 reducer 很小；后续 Phase 会按 DirtyFlags 增量分发到各 SurfaceView。

use crate::core::state::{AppState, DirtyFlags};
use crate::protocol::AppEvent;

pub struct AppStore {
    state: AppState,
}

impl AppStore {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }

    pub fn state(&self) -> &AppState {
        &self.state
    }

    /// 应用一个后台事件并返回需要重新同步的脏位。
    pub fn apply_event(&mut self, event: &AppEvent) -> DirtyFlags {
        match event {
            AppEvent::BackendReady { .. } => {
                self.state.backend_ready = true;
                DirtyFlags::RUNTIME
            }
            AppEvent::Uptime { seconds } => {
                self.state.uptime_secs = *seconds;
                DirtyFlags::RUNTIME
            }
            AppEvent::StatusReport { uptime_secs } => {
                self.state.uptime_secs = *uptime_secs;
                DirtyFlags::RUNTIME
            }
            // 样式重载由 ThemeManager 处理，不改变 AppState；后续可写入 CssReloadStatus。
            AppEvent::StyleFileChanged => DirtyFlags::THEME,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::state::{ModePolicy, ThemeScheme};

    #[test]
    fn backend_ready_and_uptime_update_state() {
        let mut store = AppStore::new(AppState::new(ModePolicy::Auto, ThemeScheme::Auto));
        let dirty = store.apply_event(&AppEvent::BackendReady { pid: 42 });
        assert!(dirty.contains(DirtyFlags::RUNTIME));
        assert!(store.state().backend_ready);
        store.apply_event(&AppEvent::Uptime { seconds: 7 });
        assert_eq!(store.state().uptime_secs, 7);
    }

    #[test]
    fn style_change_only_marks_theme() {
        let mut store = AppStore::new(AppState::new(ModePolicy::Auto, ThemeScheme::Auto));
        let dirty = store.apply_event(&AppEvent::StyleFileChanged);
        assert_eq!(dirty, DirtyFlags::THEME);
    }
}

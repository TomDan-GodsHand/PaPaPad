//! `AppStore`：在 GTK 主线程消费 `AppEvent`，维护可渲染的 `AppState` 镜像。
//! 后续 Phase 会按 DirtyFlags 增量分发到各 SurfaceView。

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
            AppEvent::StyleFileChanged => DirtyFlags::THEME,
            AppEvent::FormFactorChanged {
                form_factor,
                policy,
            } => {
                self.state.form_factor = *form_factor;
                self.state.mode_policy = *policy;
                DirtyFlags::FORM_FACTOR
            }
            AppEvent::BatteryUpdated(battery) => {
                self.state.battery = battery.clone();
                DirtyFlags::POWER
            }
            AppEvent::WifiUpdated(wifi) => {
                self.state.wifi = wifi.clone();
                DirtyFlags::NETWORK
            }
            AppEvent::BluetoothUpdated(bluetooth) => {
                self.state.bluetooth = bluetooth.clone();
                DirtyFlags::BLUETOOTH
            }
            AppEvent::AudioChanged {
                volume_pct, muted, ..
            } => {
                self.state.audio.volume_pct = *volume_pct;
                self.state.audio.muted = *muted;
                DirtyFlags::AUDIO_MPRIS
            }
            AppEvent::BrightnessChanged { pct, .. } => {
                self.state.brightness_pct = *pct;
                DirtyFlags::BRIGHTNESS
            }
            AppEvent::AutoBrightnessChanged {
                enabled,
                has_sensor,
                lux,
            } => {
                self.state.auto_brightness = *enabled;
                self.state.has_ambient_light_sensor = *has_sensor;
                self.state.ambient_lux = *lux;
                DirtyFlags::BRIGHTNESS
            }
            AppEvent::MprisUpdated(track) => {
                self.state.mpris = track.clone();
                DirtyFlags::AUDIO_MPRIS
            }
            AppEvent::OrientationChanged {
                orientation,
                rotation_locked,
                ..
            } => {
                self.state.orientation = *orientation;
                self.state.rotation_locked = *rotation_locked;
                DirtyFlags::ORIENTATION
            }
            AppEvent::WallpaperContrastChanged { light_text } => {
                self.state.use_light_text = *light_text;
                DirtyFlags::THEME
            }
            AppEvent::SubsystemDegraded { module, reason } => {
                self.state
                    .degraded
                    .insert((*module).to_string(), reason.clone());
                DirtyFlags::RUNTIME
            }
            AppEvent::SubsystemRecovered { module } => {
                self.state.degraded.remove(*module);
                DirtyFlags::RUNTIME
            }
            AppEvent::NiriStateChanged(niri) => {
                self.state.niri = niri.clone();
                DirtyFlags::NIRI_WINDOWS
            }
            AppEvent::AppsUpdated(apps) => {
                self.state.apps = apps.clone();
                DirtyFlags::APPS
            }
            AppEvent::TextInputFocusChanged { .. }
            | AppEvent::FcitxStateChanged(_)
            | AppEvent::VkbdVisibilityChanged { .. } => DirtyFlags::empty(),
            AppEvent::NotificationPosted(entry) => {
                self.state.notifications.retain(|item| item.id != entry.id);
                self.state.notifications.insert(0, entry.clone());
                if self.state.notifications.len() > 50 {
                    self.state.notifications.truncate(50);
                }
                DirtyFlags::NOTIFICATIONS
            }
            AppEvent::NotificationClosed { id } => {
                self.state.notifications.retain(|item| item.id != *id);
                DirtyFlags::NOTIFICATIONS
            }
            AppEvent::NotificationsCleared => {
                self.state.notifications.clear();
                DirtyFlags::NOTIFICATIONS
            }
            AppEvent::DndChanged { enabled } => {
                self.state.dnd = *enabled;
                DirtyFlags::NOTIFICATIONS
            }
            AppEvent::TrayItemsChanged(items) => {
                self.state.tray_items = items.clone();
                DirtyFlags::TRAY
            }
            AppEvent::TrayMenuLoaded { .. } => DirtyFlags::empty(),
            AppEvent::FiveFingerPinch
            | AppEvent::DockEdgeSwipe
            | AppEvent::TouchNavigation(_)
            | AppEvent::DisplayResumed
            | AppEvent::TopEdgeDrag { .. }
            | AppEvent::TopEdgeDragEnd { .. }
            | AppEvent::PowerMenuRequested
            | AppEvent::ToggleStartMenu
            | AppEvent::ShutdownSplash { .. }
            | AppEvent::PinnedAppsChanged(_)
            | AppEvent::StartMenuLayoutChanged(_)
            | AppEvent::SurfaceMaterialChanged(_)
            | AppEvent::AccentColorChanged(_)
            | AppEvent::ShowBatteryPercentageChanged(_)
            | AppEvent::TrayHiddenIdsChanged(_)
            | AppEvent::TrayOrderChanged(_)
            | AppEvent::ClockFormatChanged(_)
            | AppEvent::ConfigUpdated(_) => DirtyFlags::empty(),
            AppEvent::ThemeChanged { scheme } => {
                self.state.theme_scheme = *scheme;
                DirtyFlags::THEME
            }
            AppEvent::CommandFailed { .. } => DirtyFlags::empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::state::{
        AudioState, BatteryState, FormFactor, ModePolicy, ScreenOrientation, ThemeScheme,
    };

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

    #[test]
    fn form_factor_and_system_events_update_state() {
        let mut store = AppStore::new(AppState::new(ModePolicy::Auto, ThemeScheme::Auto));
        let dirty = store.apply_event(&AppEvent::FormFactorChanged {
            form_factor: FormFactor::Tablet,
            policy: ModePolicy::Auto,
        });
        assert!(dirty.contains(DirtyFlags::FORM_FACTOR));
        assert_eq!(store.state().form_factor, FormFactor::Tablet);

        store.apply_event(&AppEvent::BatteryUpdated(BatteryState {
            pct: 86,
            charging: true,
            status: "Charging".into(),
            power_profile: "balanced".into(),
        }));
        assert_eq!(store.state().battery.pct, 86);
        assert!(store.state().battery.charging);

        store.apply_event(&AppEvent::AudioChanged {
            volume_pct: 40,
            muted: false,
            trigger_osd: false,
        });
        assert_eq!(
            store.state().audio,
            AudioState {
                volume_pct: 40,
                muted: false
            }
        );

        store.apply_event(&AppEvent::BrightnessChanged {
            pct: 55,
            trigger_osd: false,
        });
        assert_eq!(store.state().brightness_pct, 55);

        let dirty = store.apply_event(&AppEvent::AutoBrightnessChanged {
            enabled: true,
            has_sensor: true,
            lux: Some(128.5),
        });
        assert!(dirty.contains(DirtyFlags::BRIGHTNESS));
        assert!(store.state().auto_brightness);
        assert!(store.state().has_ambient_light_sensor);
        assert_eq!(store.state().ambient_lux, Some(128.5));

        store.apply_event(&AppEvent::OrientationChanged {
            orientation: ScreenOrientation::Rotate90,
            rotation_locked: false,
            sensor_claimed: true,
        });
        assert_eq!(store.state().orientation, ScreenOrientation::Rotate90);
    }

    #[test]
    fn degraded_subsystems_are_tracked_and_cleared() {
        let mut store = AppStore::new(AppState::new(ModePolicy::Auto, ThemeScheme::Auto));
        store.apply_event(&AppEvent::SubsystemDegraded {
            module: "mode",
            reason: "no permission".into(),
        });
        assert_eq!(store.state().degraded.get("mode").unwrap(), "no permission");
        store.apply_event(&AppEvent::SubsystemRecovered { module: "mode" });
        assert!(store.state().degraded.is_empty());
    }
}

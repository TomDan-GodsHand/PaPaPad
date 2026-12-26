//! 主 Shell 与独立 PaPaPad 辅助进程（例如 Polkit 认证代理）之间的只读运行时镜像。
//!
//! 主 Shell 是唯一写入者；文件放在 `$XDG_RUNTIME_DIR/papapad/surface-state.json`，
//! 以同目录临时文件 + rename 原子发布，权限尽量收紧到 0700/0600。
//! 辅助进程只读取/监听，不把它当作业务状态的事实源。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::core::config::{Config, SurfaceMaterial};
use crate::core::state::{FormFactor, ModePolicy, ThemeScheme};
use crate::core::theme::resolve_theme_class;

pub const STATE_VERSION: u32 = 1;

/// 按当前 `theme.accent` 在运行时热更新的只读快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceState {
    pub version: u32,
    pub form_factor: String,
    pub theme_class: String,
    pub material_class: String,
    pub accent: String,
}

impl SurfaceState {
    pub fn from_shell(
        form_factor: FormFactor,
        scheme: ThemeScheme,
        material: SurfaceMaterial,
        accent: &str,
    ) -> Self {
        Self {
            version: STATE_VERSION,
            form_factor: match form_factor {
                FormFactor::Desktop => "desktop",
                FormFactor::Tablet => "tablet",
            }
            .to_string(),
            theme_class: resolve_theme_class(scheme).to_string(),
            material_class: material.css_class().to_string(),
            accent: accent.to_string(),
        }
    }

    /// 代理进程启动时尚无运行时镜像时的保守回退。
    pub fn fallback_from_config(config: &Config) -> Self {
        let form_factor = match config.mode.policy {
            ModePolicy::ForceTablet => FormFactor::Tablet,
            ModePolicy::ForceDesktop | ModePolicy::Auto => FormFactor::Desktop,
        };
        Self::from_shell(
            form_factor,
            config.theme.scheme,
            config.theme.material,
            &config.theme.accent,
        )
    }

    pub fn form_factor(&self) -> FormFactor {
        if self.form_factor == "tablet" {
            FormFactor::Tablet
        } else {
            FormFactor::Desktop
        }
    }
}

pub fn state_dir() -> PathBuf {
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
        if !runtime.is_empty() {
            return PathBuf::from(runtime).join("papapad");
        }
    }
    // XDG_RUNTIME_DIR 缺失时的兜底：按 UID 隔离，避免不同用户互相读取。
    let uid = unsafe { libc::getuid() };
    std::env::temp_dir().join(format!("papapad-{uid}"))
}

pub fn state_path() -> PathBuf {
    state_dir().join("surface-state.json")
}

fn ensure_state_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| format!("创建 {} 失败：{error}", dir.display()))?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .map_err(|error| format!("设置 {} 权限失败：{error}", dir.display()))?;
    Ok(())
}

fn publish_to(path: &Path, state: &SurfaceState) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| format!("状态文件没有父目录：{}", path.display()))?;
    ensure_state_dir(dir)?;
    let tmp = dir.join(format!(".surface-state-{}.tmp", process::id()));
    let payload =
        serde_json::to_vec(state).map_err(|error| format!("序列化运行时状态失败：{error}"))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|error| format!("写入 {} 失败：{error}", tmp.display()))?;
    file.write_all(&payload)
        .map_err(|error| format!("写入 {} 失败：{error}", tmp.display()))?;
    file.flush()
        .map_err(|error| format!("刷新 {} 失败：{error}", tmp.display()))?;
    drop(file);
    fs::rename(&tmp, path).map_err(|error| {
        let _ = fs::remove_file(&tmp);
        format!("替换 {} 失败：{error}", path.display())
    })
}

/// 由主 Shell 在双态 / 主题 / 材质 / 强调色变化时调用；失败只告警，不影响 Shell 主流程。
pub fn publish(state: &SurfaceState) {
    if let Err(error) = publish_to(&state_path(), state) {
        warn!(%error, "发布 surface-state.json 失败");
    }
}

fn read_from(path: &Path) -> Option<SurfaceState> {
    let text = fs::read_to_string(path).ok()?;
    let state: SurfaceState = serde_json::from_str(&text).ok()?;
    if state.version != STATE_VERSION {
        warn!(
            version = state.version,
            expected = STATE_VERSION,
            "忽略版本不匹配的 surface-state.json"
        );
        return None;
    }
    Some(state)
}

pub fn read() -> Option<SurfaceState> {
    read_from(&state_path())
}

/// 监听运行时状态文件所在目录（原子 rename 会让监听单个文件的句柄失效）。
/// 每次可能有变化时发送 `()`，由监听者自行 `read()` 并合并重复事件。
pub fn watch(events: async_channel::Sender<()>) -> Result<RecommendedWatcher, String> {
    let dir = state_dir();
    ensure_state_dir(&dir)?;
    let mut watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
        let Ok(event) = result else {
            return;
        };
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        let _ = events.try_send(());
    })
    .map_err(|error| format!("创建运行时状态监听器失败：{error}"))?;
    watcher
        .watch(&dir, RecursiveMode::NonRecursive)
        .map_err(|error| format!("监听 {} 失败：{error}", dir.display()))?;
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_state_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "papapad-runtime-state-test-{}-{tag}",
            process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir.join("surface-state.json")
    }

    #[test]
    fn publish_and_read_round_trip() {
        let path = temp_state_path("roundtrip");
        let state = SurfaceState {
            version: STATE_VERSION,
            form_factor: "tablet".into(),
            theme_class: "theme-dark".into(),
            material_class: "material-mica".into(),
            accent: "#EB762A".into(),
        };
        publish_to(&path, &state).expect("publish");
        assert_eq!(read_from(&path), Some(state));
        let dir_perms = fs::metadata(path.parent().unwrap()).unwrap().permissions();
        assert_eq!(dir_perms.mode() & 0o777, 0o700);
        let file_perms = fs::metadata(&path).unwrap().permissions();
        assert_eq!(file_perms.mode() & 0o777, 0o600);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupt_or_old_version_is_rejected() {
        let path = temp_state_path("corrupt");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "not json").unwrap();
        assert!(read_from(&path).is_none());

        let old = SurfaceState {
            version: 0,
            form_factor: "desktop".into(),
            theme_class: "theme-light".into(),
            material_class: "material-mica".into(),
            accent: "#0078D4".into(),
        };
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(read_from(&path).is_none());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}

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

use std::time::UNIX_EPOCH;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::core::config::{Config, SurfaceMaterial};
use crate::core::state::{FormFactor, ModePolicy, ThemeScheme};
use crate::core::theme::resolve_theme_class;

pub const STATE_VERSION: u32 = 1;
pub const GREETER_SYNC_DIR: &str = "/var/lib/papapad/greeter-sync";
pub const GREETER_STATE_VERSION: u32 = 1;
const GREETER_STATE_FILE: &str = "auth-state.json";
const GREETER_WALL_LIGHT_FILE: &str = "wallpaper-light.img";
const GREETER_WALL_DARK_FILE: &str = "wallpaper-dark.img";

/// 同步给系统级 `greeter` 用户的只读镜像状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GreeterSyncState {
    pub version: u32,
    pub theme_class: String,
    pub accent: String,
    pub form_factor: String,
    pub wallpaper_enabled: bool,
    pub wallpaper_light_file: Option<String>,
    pub wallpaper_dark_file: Option<String>,
    pub light_src_mtime_secs: Option<u64>,
    pub light_src_len: Option<u64>,
    pub dark_src_mtime_secs: Option<u64>,
    pub dark_src_len: Option<u64>,
}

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

fn expand_tilde(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(sub) = trimmed.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(sub);
        }
    }
    PathBuf::from(trimmed)
}

fn file_mtime_and_len(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())?;
    Some((mtime, meta.len()))
}

fn write_atomic_0644(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| format!("路径没有父目录：{}", path.display()))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("greeter-sync");
    let tmp = dir.join(format!(".{name}-{}.tmp", process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(&tmp)
        .map_err(|error| format!("写入 {} 失败：{error}", tmp.display()))?;
    file.write_all(bytes)
        .map_err(|error| format!("写入 {} 失败：{error}", tmp.display()))?;
    file.flush()
        .map_err(|error| format!("刷新 {} 失败：{error}", tmp.display()))?;
    drop(file);
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644));
    fs::rename(&tmp, path).map_err(|error| {
        let _ = fs::remove_file(&tmp);
        format!("替换 {} 失败：{error}", path.display())
    })
}

fn sync_one_wallpaper(
    dir: &Path,
    enabled: bool,
    raw_src: &str,
    dst_name: &str,
    prev_file: Option<&str>,
    prev_mtime: Option<u64>,
    prev_len: Option<u64>,
) -> (Option<String>, Option<u64>, Option<u64>) {
    if !enabled || raw_src.trim().is_empty() {
        return (None, None, None);
    }
    let src = expand_tilde(raw_src);
    let Some((mtime, len)) = file_mtime_and_len(&src) else {
        return (None, None, None);
    };
    let dst = dir.join(dst_name);
    let unchanged = prev_file == Some(dst_name)
        && prev_mtime == Some(mtime)
        && prev_len == Some(len)
        && dst.is_file();
    if unchanged {
        return (Some(dst_name.to_string()), Some(mtime), Some(len));
    }
    match fs::read(&src) {
        Ok(bytes) => {
            if let Err(error) = write_atomic_0644(&dst, &bytes) {
                warn!(%error, src = %src.display(), "同步 greeter 壁纸副本失败");
                return (None, None, None);
            }
            (Some(dst_name.to_string()), Some(mtime), Some(len))
        }
        Err(error) => {
            warn!(%error, src = %src.display(), "读取源壁纸失败，跳过 greeter 同步");
            (None, None, None)
        }
    }
}

/// 将当前用户主题、强调色、双态与壁纸同步到共享目录；目录不存在或不可写时静默返回。
pub fn sync_greeter_mirror_to(
    dir: &Path,
    config: &Config,
    state: &SurfaceState,
) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    let state_file = dir.join(GREETER_STATE_FILE);
    let probe = dir.join(format!(".probe-{}", process::id()));
    match OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
        }
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            return Ok(());
        }
        Err(_) => {
            return Ok(());
        }
    }

    let prev = read_greeter_sync_from(dir).map(|(s, _)| s);
    let (light_file, light_mtime, light_len) = sync_one_wallpaper(
        dir,
        config.wallpaper.enabled,
        &config.wallpaper.light,
        GREETER_WALL_LIGHT_FILE,
        prev.as_ref().and_then(|p| p.wallpaper_light_file.as_deref()),
        prev.as_ref().and_then(|p| p.light_src_mtime_secs),
        prev.as_ref().and_then(|p| p.light_src_len),
    );
    let (dark_file, dark_mtime, dark_len) = sync_one_wallpaper(
        dir,
        config.wallpaper.enabled,
        &config.wallpaper.dark,
        GREETER_WALL_DARK_FILE,
        prev.as_ref().and_then(|p| p.wallpaper_dark_file.as_deref()),
        prev.as_ref().and_then(|p| p.dark_src_mtime_secs),
        prev.as_ref().and_then(|p| p.dark_src_len),
    );

    let mirror = GreeterSyncState {
        version: GREETER_STATE_VERSION,
        theme_class: state.theme_class.clone(),
        accent: state.accent.clone(),
        form_factor: state.form_factor.clone(),
        wallpaper_enabled: config.wallpaper.enabled,
        wallpaper_light_file: light_file,
        wallpaper_dark_file: dark_file,
        light_src_mtime_secs: light_mtime,
        light_src_len: light_len,
        dark_src_mtime_secs: dark_mtime,
        dark_src_len: dark_len,
    };
    let payload = serde_json::to_vec_pretty(&mirror)
        .map_err(|error| format!("序列化 greeter 镜像状态失败：{error}"))?;
    write_atomic_0644(&state_file, &payload)
}

pub fn sync_greeter_mirror_blocking(config: &Config, state: &SurfaceState) {
    if let Err(error) = sync_greeter_mirror_to(Path::new(GREETER_SYNC_DIR), config, state) {
        warn!(%error, "同步 greeter 共享镜像失败");
    }
}

pub fn sync_greeter_mirror_async(config: Config, state: SurfaceState) {
    std::thread::spawn(move || {
        sync_greeter_mirror_blocking(&config, &state);
    });
}

pub fn read_greeter_sync_from(dir: &Path) -> Option<(GreeterSyncState, PathBuf)> {
    let text = fs::read_to_string(dir.join(GREETER_STATE_FILE)).ok()?;
    let state: GreeterSyncState = serde_json::from_str(&text).ok()?;
    if state.version != GREETER_STATE_VERSION {
        warn!(
            version = state.version,
            expected = GREETER_STATE_VERSION,
            "忽略版本不匹配的 greeter auth-state.json"
        );
        return None;
    }
    Some((state, dir.to_path_buf()))
}

pub fn read_greeter_sync() -> Option<(GreeterSyncState, PathBuf)> {
    read_greeter_sync_from(Path::new(GREETER_SYNC_DIR))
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

    #[test]
    fn greeter_sync_round_trip_and_skip_unchanged_wallpaper() {
        let base = std::env::temp_dir().join(format!(
            "papapad-greeter-sync-test-{}",
            process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let sync_dir = base.join("sync");
        let src_dir = base.join("src");
        fs::create_dir_all(&sync_dir).unwrap();
        fs::create_dir_all(&src_dir).unwrap();

        let light_src = src_dir.join("light.png");
        fs::write(&light_src, b"fake-light-wallpaper-bytes").unwrap();

        let mut cfg = Config::default();
        cfg.wallpaper.enabled = true;
        cfg.wallpaper.light = light_src.to_string_lossy().into_owned();
        let state = SurfaceState {
            version: STATE_VERSION,
            form_factor: "tablet".into(),
            theme_class: "theme-light".into(),
            material_class: "material-mica".into(),
            accent: "#0078D4".into(),
        };

        sync_greeter_mirror_to(&sync_dir, &cfg, &state).expect("first sync");
        let (read_back, dir_out) =
            read_greeter_sync_from(&sync_dir).expect("read back greeter sync");
        assert_eq!(dir_out, sync_dir);
        assert_eq!(read_back.theme_class, "theme-light");
        assert_eq!(read_back.accent, "#0078D4");
        assert_eq!(read_back.form_factor, "tablet");
        assert_eq!(
            read_back.wallpaper_light_file.as_deref(),
            Some(GREETER_WALL_LIGHT_FILE)
        );
        assert!(read_back.wallpaper_dark_file.is_none());

        let state_perms = fs::metadata(sync_dir.join(GREETER_STATE_FILE))
            .unwrap()
            .permissions();
        assert_eq!(state_perms.mode() & 0o777, 0o644);
        let wall_path = sync_dir.join(GREETER_WALL_LIGHT_FILE);
        let wall_perms = fs::metadata(&wall_path).unwrap().permissions();
        assert_eq!(wall_perms.mode() & 0o777, 0o644);
        assert_eq!(fs::read(&wall_path).unwrap(), b"fake-light-wallpaper-bytes");

        // 篡改目标副本但不改 mtime/len 元数据？改用检查第二次调用不会重写文件内容（验证 unchanged 分支）
        let modified_marker = b"xxxxxxxxxxxxxxxxxxxxxxxxxx";
        assert_eq!(modified_marker.len(), b"fake-light-wallpaper-bytes".len());
        fs::write(&wall_path, modified_marker).unwrap();
        sync_greeter_mirror_to(&sync_dir, &cfg, &state).expect("second sync skips unchanged");
        assert_eq!(fs::read(&wall_path).unwrap(), modified_marker);

        // 源壁纸长度变化后应重新覆盖拷贝
        fs::write(&light_src, b"updated-light-wallpaper-content-v2").unwrap();
        sync_greeter_mirror_to(&sync_dir, &cfg, &state).expect("third sync updates changed");
        assert_eq!(
            fs::read(&wall_path).unwrap(),
            b"updated-light-wallpaper-content-v2"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn greeter_sync_ignores_missing_directory() {
        let missing = std::env::temp_dir().join(format!(
            "papapad-greeter-sync-missing-{}",
            process::id()
        ));
        let _ = fs::remove_dir_all(&missing);
        let cfg = Config::default();
        let state = SurfaceState::fallback_from_config(&cfg);
        assert!(sync_greeter_mirror_to(&missing, &cfg, &state).is_ok());
        assert!(read_greeter_sync_from(&missing).is_none());
    }
}

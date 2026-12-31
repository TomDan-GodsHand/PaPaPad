//! FormFactorEngine：双态硬件融合 + kdl 候选校验/热重载 + 有效形态唯一 owner。
//!
//! 规则见 docs/system-foundation.md §二.3、§三.3 与 component-architecture 链路 1：
//! 只有 kdl 校验通过、原子替换并收到 `ConfigLoaded { failed: false }` 后，
//! 才提交新的 `FormFactor` 并广播。

use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_channel::Sender;
use evdev::{Device, EventSummary, SwitchCode};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tracing::{info, warn};

use crate::backend::niri;
use crate::core::config::Config;
use crate::core::state::{FormFactor, ModePolicy};
use crate::protocol::AppEvent;

const INCLUDE_LINE: &str = "include \"papapad-mode.kdl\"";
const DEBOUNCE: Duration = Duration::from_millis(300);
const RELOAD_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Default)]
struct RawSignals {
    tablet_switch: Option<bool>,
    type_cover_present: bool,
    external_keyboard_count: usize,
}

pub enum ModeCommand {
    SetPolicy(ModePolicy),
}

pub fn spawn(
    events: Sender<AppEvent>,
    commands: mpsc::Receiver<ModeCommand>,
    ff_tx: watch::Sender<FormFactor>,
    config: Config,
) {
    tokio::spawn(async move { run(events, commands, ff_tx, config).await });
}

async fn run(
    events: Sender<AppEvent>,
    mut commands: mpsc::Receiver<ModeCommand>,
    ff_tx: watch::Sender<FormFactor>,
    config: Config,
) {
    let raw = Arc::new(Mutex::new(RawSignals::default()));

    match tokio::task::spawn_blocking(enumerate_keyboards).await {
        Ok(Ok((type_cover, external))) => {
            let mut snapshot = raw.lock().expect("mode raw poisoned");
            snapshot.type_cover_present = type_cover;
            snapshot.external_keyboard_count = external;
            info!(
                type_cover,
                external_keyboard_count = external,
                "ModeEngine 初始键盘枚举完成"
            );
        }
        Ok(Err(error)) => {
            warn!(%error, "ModeEngine 初始 udev 枚举失败，使用默认键盘信号");
        }
        Err(error) => warn!(%error, "ModeEngine 初始枚举任务失败"),
    }

    match tokio::task::spawn_blocking(read_tablet_switch_once).await {
        Ok(Ok(value)) => {
            raw.lock().expect("mode raw poisoned").tablet_switch = Some(value);
            info!(tablet_switch = value, "ModeEngine 初始 SW_TABLET_MODE");
        }
        Ok(Err(error)) if tablet_switch_absent(&error) => {
            info!("未检测到 SW_TABLET_MODE 设备（Type Cover 未连接），仅用 udev 键盘信号");
        }
        Ok(Err(error)) => {
            warn!(%error, "无法读取 SW_TABLET_MODE（可加入 input 组后重启）；暂用 udev 键盘信号");
        }
        Err(error) => warn!(%error, "读取 SW_TABLET_MODE 任务失败"),
    }

    let (notify_tx, mut notify_rx) = mpsc::unbounded_channel::<()>();
    spawn_udev_monitor(Arc::clone(&raw), notify_tx.clone(), events.clone());
    spawn_evdev_switch(Arc::clone(&raw), notify_tx.clone(), events.clone());

    let mut policy = config.mode.policy;
    let mut effective = FormFactor::Desktop;
    let mut last_sent_policy: Option<ModePolicy> = None;
    let mut sent_once = false;
    let mut initial_retries_left = 5u8;
    let mut pending: Option<Instant> = Some(Instant::now());
    let mut degraded_sent = false;

    loop {
        let deadline = pending;
        let timer = async move {
            match deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            _ = timer => {
                pending = None;
                let snapshot = raw.lock().expect("mode raw poisoned").clone();
                let candidate = compute(&snapshot, policy);
                let need_apply = !sent_once || candidate != effective;
                let policy_changed = last_sent_policy != Some(policy);

                if need_apply {
                    match apply_form_factor(candidate).await {
                        Ok(()) => {
                            effective = candidate;
                            last_sent_policy = Some(policy);
                            sent_once = true;
                            info!(
                                ?candidate,
                                ?policy,
                                ?snapshot,
                                "FormFactorEngine 提交有效形态"
                            );
                            let _ = ff_tx.send(candidate);
                            if events
                                .send(AppEvent::FormFactorChanged { form_factor: candidate, policy })
                                .await
                                .is_err()
                            {
                                break;
                            }
                            if degraded_sent {
                                degraded_sent = false;
                                let _ = events
                                    .send(AppEvent::SubsystemRecovered { module: "mode" })
                                    .await;
                            }
                        }
                        Err(error) => {
                            warn!(?candidate, %error, "应用 FormFactor 到 niri 失败，保留旧形态");
                            if !sent_once && initial_retries_left > 0 {
                                initial_retries_left -= 1;
                                pending = Some(Instant::now() + Duration::from_secs(2));
                            }
                            if !degraded_sent {
                                degraded_sent = true;
                                let _ = events
                                    .send(AppEvent::SubsystemDegraded {
                                        module: "mode",
                                        reason: error,
                                    })
                                    .await;
                            }
                        }
                    }
                } else if policy_changed {
                    last_sent_policy = Some(policy);
                    info!(?effective, ?policy, "ModePolicy 更新，有效形态不变");
                    if events
                        .send(AppEvent::FormFactorChanged { form_factor: effective, policy })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
            maybe_notification = notify_rx.recv() => {
                if maybe_notification.is_none() {
                    warn!("ModeEngine 硬件信号通知通道关闭");
                } else {
                    pending = Some(Instant::now() + DEBOUNCE);
                }
            }
            maybe_command = commands.recv() => {
                match maybe_command {
                    Some(ModeCommand::SetPolicy(next)) => {
                        info!(policy = ?next, "ModeEngine 收到 SetPolicy");
                        policy = next;
                        pending = Some(Instant::now() + DEBOUNCE);
                    }
                    None => break,
                }
            }
        }
    }
}

fn compute(signals: &RawSignals, policy: ModePolicy) -> FormFactor {
    match policy {
        ModePolicy::ForceDesktop => FormFactor::Desktop,
        ModePolicy::ForceTablet => FormFactor::Tablet,
        ModePolicy::Auto => {
            if signals.external_keyboard_count > 0 {
                FormFactor::Desktop
            } else if signals.tablet_switch == Some(true) {
                FormFactor::Tablet
            } else if signals.type_cover_present {
                FormFactor::Desktop
            } else {
                FormFactor::Tablet
            }
        }
    }
}

fn is_non_keyboard_button_device(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "power button",
        "sleep button",
        "video bus",
        "surfacepro3_button",
        "soc_button_array",
        "intel hid",
        "gpio-keys",
        "pc speaker",
        "lid switch",
        "consumer control",
        "system control",
        "papapad virtual keyboard",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 枚举当前键盘，过滤虚拟设备与系统按键节点；Type Cover 由 udev 的 ID_MODEL 识别。
fn enumerate_keyboards() -> Result<(bool, usize), String> {
    let mut enumerator =
        udev::Enumerator::new().map_err(|error| format!("创建 udev 枚举器失败：{error}"))?;
    enumerator
        .match_subsystem("input")
        .map_err(|error| format!("匹配 input 子系统失败：{error}"))?;
    let devices = enumerator
        .scan_devices()
        .map_err(|error| format!("扫描 input 设备失败：{error}"))?;

    let mut type_cover_present = false;
    let mut external_keyboard_count = 0usize;

    for device in devices {
        let is_keyboard = device
            .property_value("ID_INPUT_KEYBOARD")
            .and_then(|value| value.to_str())
            == Some("1");
        if !is_keyboard {
            continue;
        }
        let syspath = device.syspath().to_string_lossy();
        if syspath.contains("/virtual/") {
            continue;
        }
        let dev_name = device
            .attribute_value("name")
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if is_non_keyboard_button_device(dev_name) {
            continue;
        }
        let model = device
            .property_value("ID_MODEL")
            .and_then(|value| value.to_str())
            .unwrap_or("");
        let is_type_cover =
            model.contains("Type_Cover") || dev_name.contains("Surface Type Cover Keyboard");
        if is_type_cover {
            type_cover_present = true;
        } else {
            external_keyboard_count += 1;
        }
    }
    Ok((type_cover_present, external_keyboard_count))
}

fn spawn_udev_monitor(
    raw: Arc<Mutex<RawSignals>>,
    notify: mpsc::UnboundedSender<()>,
    events: Sender<AppEvent>,
) {
    std::thread::Builder::new()
        .name("papapad-mode-udev".into())
        .spawn(move || {
            let mut degraded = false;
            loop {
                let socket = udev::MonitorBuilder::new()
                    .and_then(|builder| builder.match_subsystem("input"))
                    .and_then(|builder| builder.listen());
                let socket = match socket {
                    Ok(socket) => {
                        if degraded {
                            degraded = false;
                            let _ = events.try_send(AppEvent::SubsystemRecovered {
                                module: "mode-udev",
                            });
                        }
                        socket
                    }
                    Err(error) => {
                        warn!(%error, "创建 udev monitor 失败");
                        if !degraded {
                            degraded = true;
                            let _ = events.try_send(AppEvent::SubsystemDegraded {
                                module: "mode-udev",
                                reason: format!("创建 udev monitor 失败：{error}"),
                            });
                        }
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                };

                loop {
                    let mut poll_fd = libc::pollfd {
                        fd: socket.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    let ready = unsafe { libc::poll(&mut poll_fd, 1, -1) };
                    if ready < 0 {
                        let error = std::io::Error::last_os_error();
                        if error.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        warn!(%error, "udev monitor poll 失败");
                        break;
                    }
                    if ready == 0 {
                        continue;
                    }
                    let mut saw_event = false;
                    while socket.iter().next().is_some() {
                        saw_event = true;
                    }
                    if saw_event {
                        match enumerate_keyboards() {
                            Ok((type_cover, external)) => {
                                let changed = {
                                    let mut snapshot = raw.lock().expect("mode raw poisoned");
                                    let changed = snapshot.type_cover_present != type_cover
                                        || snapshot.external_keyboard_count != external;
                                    snapshot.type_cover_present = type_cover;
                                    snapshot.external_keyboard_count = external;
                                    changed
                                };
                                if changed {
                                    info!(
                                        type_cover,
                                        external_keyboard_count = external,
                                        "udev 键盘信号变化"
                                    );
                                    let _ = notify.send(());
                                }
                            }
                            Err(error) => warn!(%error, "udev 键盘重枚举失败"),
                        }
                    }
                }
                warn!("udev monitor 结束，2s 后重试");
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .ok();
}

fn tablet_switch_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/class/input") else {
        return paths;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if !name.starts_with("event") {
            continue;
        }
        let event_name =
            std::fs::read_to_string(entry.path().join("device/name")).unwrap_or_default();
        if event_name.contains("Tablet Mode Switch") {
            paths.push(Path::new("/dev/input").join(name.as_ref()));
        }
    }
    paths.sort();
    paths
}

fn open_tablet_switch() -> Result<(Device, bool), String> {
    let paths = tablet_switch_paths();
    if paths.is_empty() {
        return Err("未找到名为 Tablet Mode Switch 的输入设备".into());
    }
    let mut last_error = None;
    for path in paths {
        match Device::open(&path) {
            Ok(device) => {
                let has_tablet_switch = device
                    .supported_switches()
                    .map(|switches| switches.contains(SwitchCode::SW_TABLET_MODE))
                    .unwrap_or(false);
                if !has_tablet_switch {
                    continue;
                }
                let initial = device
                    .get_switch_state()
                    .map(|switches| switches.contains(SwitchCode::SW_TABLET_MODE))
                    .unwrap_or(false);
                return Ok((device, initial));
            }
            Err(error) => last_error = Some(format!("{}: {error}", path.display())),
        }
    }
    Err(last_error.unwrap_or_else(|| "没有可用的 SW_TABLET_MODE 设备".into()))
}

fn read_tablet_switch_once() -> Result<bool, String> {
    open_tablet_switch().map(|(_, value)| value)
}

fn spawn_evdev_switch(
    raw: Arc<Mutex<RawSignals>>,
    notify: mpsc::UnboundedSender<()>,
    events: Sender<AppEvent>,
) {
    std::thread::Builder::new()
        .name("papapad-mode-switch".into())
        .spawn(move || {
            let mut degraded = false;
            loop {
                match open_tablet_switch() {
                    Ok((mut device, initial)) => {
                        if degraded {
                            degraded = false;
                            let _ = events.try_send(AppEvent::SubsystemRecovered {
                                module: "mode-evdev",
                            });
                        }
                        {
                            let mut snapshot = raw.lock().expect("mode raw poisoned");
                            snapshot.tablet_switch = Some(initial);
                        }
                        let _ = notify.send(());
                        info!(tablet_switch = initial, "已打开 SW_TABLET_MODE 设备");

                        loop {
                            match device.fetch_events() {
                                Ok(events_iter) => {
                                    for input_event in events_iter {
                                        if let EventSummary::Switch(_, code, value) =
                                            input_event.destructure()
                                        {
                                            if code == SwitchCode::SW_TABLET_MODE {
                                                let value = value == 1;
                                                let changed = {
                                                    let mut snapshot =
                                                        raw.lock().expect("mode raw poisoned");
                                                    let changed =
                                                        snapshot.tablet_switch != Some(value);
                                                    snapshot.tablet_switch = Some(value);
                                                    changed
                                                };
                                                if changed {
                                                    info!(
                                                        tablet_switch = value,
                                                        "SW_TABLET_MODE 变化"
                                                    );
                                                    let _ = notify.send(());
                                                }
                                            }
                                        }
                                    }
                                }
                                Err(error) => {
                                    warn!(%error, "读取 SW_TABLET_MODE 事件失败，重试");
                                    break;
                                }
                            }
                        }
                        raw.lock().expect("mode raw poisoned").tablet_switch = None;
                        let _ = notify.send(());
                    }
                    Err(error) => {
                        if tablet_switch_absent(&error) {
                            // Type Cover 拔掉后没有 switch 设备是正常状态，不是权限降级；
                            // 清空开关并让 udev 键盘信号单独决定形态，避免每 5 秒弹降级 toast。
                            if degraded {
                                degraded = false;
                                let _ = events.try_send(AppEvent::SubsystemRecovered {
                                    module: "mode-evdev",
                                });
                            }
                            let changed = {
                                let mut snapshot = raw.lock().expect("mode raw poisoned");
                                snapshot.tablet_switch.take().is_some()
                            };
                            if changed {
                                let _ = notify.send(());
                                info!("SW_TABLET_MODE 设备已不存在（Type Cover 未连接）");
                            }
                        } else if !degraded {
                            degraded = true;
                            warn!(%error, "无法读取 SW_TABLET_MODE（请检查 input 组权限）");
                            let _ = events.try_send(AppEvent::SubsystemDegraded {
                                module: "mode-evdev",
                                reason: error,
                            });
                        }
                    }
                }
                std::thread::sleep(Duration::from_secs(5));
            }
        })
        .ok();
}

/// 设备缺失时（例如 Type Cover 已拔掉）不是降级错误，不应反复提示用户。
fn tablet_switch_absent(error: &str) -> bool {
    error.contains("未找到名为 Tablet Mode Switch 的输入设备")
        || error.contains("没有可用的 SW_TABLET_MODE 设备")
}

fn niri_config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir).join("niri"));
        }
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config").join("niri"))
}

fn kdl_content(form: FormFactor) -> &'static str {
    match form {
        FormFactor::Desktop => {
            "// Managed by PaPaPad - DO NOT EDIT\nprefer-no-csd false\nlayout {\n    default-column-width { proportion 0.5; }\n}\n"
        }
        FormFactor::Tablet => {
            "// Managed by PaPaPad - DO NOT EDIT\nprefer-no-csd\nlayout {\n    default-column-width { proportion 1.0; }\n}\n"
        }
    }
}

fn wrapper_config(main: &str) -> Option<String> {
    if !main.contains(INCLUDE_LINE) {
        return None;
    }
    Some(main.replace(INCLUDE_LINE, "include \".papapad-mode.kdl.tmp\""))
}

fn tail(text: &str, limit: usize) -> String {
    let cleaned = text.trim();
    if cleaned.chars().count() <= limit {
        cleaned.to_string()
    } else {
        let tail: String = cleaned.chars().rev().take(limit).collect();
        tail.chars().rev().collect()
    }
}

async fn apply_form_factor(form: FormFactor) -> Result<(), String> {
    let dir = niri_config_dir().ok_or_else(|| "无法确定 niri 配置目录".to_string())?;
    let main_path = dir.join("config.kdl");
    let target = dir.join("papapad-mode.kdl");
    let tmp = dir.join(".papapad-mode.kdl.tmp");
    let wrapper = dir.join(".papapad-validate.kdl");

    let main = std::fs::read_to_string(&main_path)
        .map_err(|error| format!("读取 {} 失败：{error}", main_path.display()))?;
    let wrapper_text = wrapper_config(&main).ok_or_else(|| {
        format!(
            "{} 必须包含 `include \"papapad-mode.kdl\"`（放在配置末尾）",
            main_path.display()
        )
    })?;

    std::fs::write(&tmp, kdl_content(form))
        .map_err(|error| format!("写入候选 kdl 失败：{error}"))?;
    std::fs::write(&wrapper, wrapper_text)
        .map_err(|error| format!("写入校验包装配置失败：{error}"))?;

    let validation = Command::new("niri")
        .args(["validate", "-c"])
        .arg(&wrapper)
        .output()
        .await
        .map_err(|error| {
            let _ = std::fs::remove_file(&tmp);
            let _ = std::fs::remove_file(&wrapper);
            format!("执行 niri validate 失败：{error}")
        })?;

    if !validation.status.success() {
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&wrapper);
        let detail = format!(
            "{}{}",
            String::from_utf8_lossy(&validation.stdout),
            String::from_utf8_lossy(&validation.stderr)
        );
        return Err(format!("候选 kdl 校验失败：{}", tail(&detail, 400)));
    }

    let previous = std::fs::read_to_string(&target).ok();
    std::fs::rename(&tmp, &target)
        .map_err(|error| format!("替换 papapad-mode.kdl 失败：{error}"))?;
    let _ = std::fs::remove_file(&wrapper);

    if let Err(error) = niri::load_config_file_and_wait(RELOAD_TIMEOUT).await {
        if let Some(previous) = previous {
            let _ = std::fs::write(&tmp, previous);
            let _ = std::fs::rename(&tmp, &target);
            let _ = niri::load_config_file_and_wait(RELOAD_TIMEOUT).await;
        }
        return Err(format!("niri 热重载失败，已回滚上一版：{error}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signals(tablet: Option<bool>, cover: bool, external: usize) -> RawSignals {
        RawSignals {
            tablet_switch: tablet,
            type_cover_present: cover,
            external_keyboard_count: external,
        }
    }

    #[test]
    fn auto_form_factor_precedence() {
        assert_eq!(
            compute(&signals(Some(true), true, 1), ModePolicy::Auto),
            FormFactor::Desktop
        );
        assert_eq!(
            compute(&signals(Some(true), true, 0), ModePolicy::Auto),
            FormFactor::Tablet
        );
        assert_eq!(
            compute(&signals(Some(false), true, 0), ModePolicy::Auto),
            FormFactor::Desktop
        );
        assert_eq!(
            compute(&signals(Some(false), false, 0), ModePolicy::Auto),
            FormFactor::Tablet
        );
    }

    #[test]
    fn manual_policy_overrides_hardware() {
        assert_eq!(
            compute(&signals(Some(true), true, 3), ModePolicy::ForceDesktop),
            FormFactor::Desktop
        );
        assert_eq!(
            compute(&signals(Some(false), true, 3), ModePolicy::ForceTablet),
            FormFactor::Tablet
        );
    }

    #[test]
    fn kdl_contents_match_docs() {
        assert!(kdl_content(FormFactor::Desktop).contains("prefer-no-csd false"));
        assert!(kdl_content(FormFactor::Desktop).contains("proportion 0.5"));
        assert!(kdl_content(FormFactor::Tablet).contains("\nprefer-no-csd\n"));
        assert!(kdl_content(FormFactor::Tablet).contains("proportion 1.0"));
    }

    #[test]
    fn filters_system_buttons_and_non_keyboard_hid() {
        assert!(is_non_keyboard_button_device("Power Button"));
        assert!(is_non_keyboard_button_device("Video Bus"));
        assert!(is_non_keyboard_button_device("SurfacePro3_button"));
        assert!(is_non_keyboard_button_device("Intel HID events"));
        assert!(is_non_keyboard_button_device("USB Receiver Consumer Control"));
        assert!(!is_non_keyboard_button_device("AT Translated Set 2 keyboard"));
        assert!(!is_non_keyboard_button_device("Keychron K2 Pro"));
    }

    #[test]
    fn wrapper_rewrites_include_only_when_present() {
        let main = "layout {\n    gaps 8\n}\ninclude \"papapad-mode.kdl\"\n";
        let wrapper = wrapper_config(main).expect("should build wrapper");
        assert!(wrapper.contains("include \".papapad-mode.kdl.tmp\""));
        assert!(!wrapper.contains(INCLUDE_LINE));
        assert!(wrapper_config("layout {}\n").is_none());
    }
}

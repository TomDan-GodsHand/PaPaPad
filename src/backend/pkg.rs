//! `pkg`：对接 Arch Linux `pacman` 与 AUR 助手 `paru` 的软件包管理后台。
//!
//! 所有阻塞 CLI 调用都应在后台线程中执行，并通过 `async_channel` 回传结果与实时日志。

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use async_channel::Sender;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PkgSource {
    Official(String),
    Aur,
}

impl PkgSource {
    pub fn is_official(&self) -> bool {
        matches!(self, Self::Official(_))
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Official(repo) if !repo.is_empty() => repo.as_str(),
            Self::Official(_) => "官方仓库",
            Self::Aur => "AUR",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchSource {
    All,
    Official,
    Aur,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkgItem {
    pub id: String,
    pub source: PkgSource,
    pub version: String,
    pub latest_version: Option<String>,
    pub size: String,
    pub votes_or_info: String,
    pub desc: String,
    pub installed: bool,
    pub orphan: bool,
}

impl PkgItem {
    pub fn has_update(&self) -> bool {
        self.installed
            && self
                .latest_version
                .as_deref()
                .is_some_and(|latest| !latest.is_empty() && latest != self.version)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkgDetail {
    pub id: String,
    pub source: PkgSource,
    pub version: String,
    pub latest_version: Option<String>,
    pub desc: String,
    pub packager: String,
    pub license: String,
    pub size: String,
    pub build_date: String,
    pub url: String,
    pub deps: Vec<String>,
    pub cli_cmd: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PkgTaskKind {
    Install,
    Update,
    Remove,
    UpdateAll,
    RefreshDb,
}

#[derive(Debug, Clone)]
pub enum TaskEvent {
    Started {
        task_id: u64,
        title: String,
        cmd: String,
    },
    LogLine {
        task_id: u64,
        line: String,
    },
    Finished {
        task_id: u64,
        ok: bool,
        summary: String,
    },
}

const CURATED_PACKAGES: &[&str] = &[
    "firefox",
    "ghostty",
    "rnote",
    "obsidian",
    "btop",
    "ripgrep",
    "lazygit",
    "zed",
    "visual-studio-code-bin",
    "localsend-bin",
];

pub fn has_paru() -> bool {
    Command::new("paru")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|st| st.success())
}

fn run_lines(program: &str, args: &[&str]) -> Result<Vec<String>, String> {
    let output = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("执行 {program} 失败：{e}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}

pub fn load_installed() -> Result<Vec<PkgItem>, String> {
    let explicit: HashSet<String> = run_lines("pacman", &["-Qeq"])
        .unwrap_or_default()
        .into_iter()
        .collect();
    let foreign: HashSet<String> = run_lines("pacman", &["-Qmq"])
        .unwrap_or_default()
        .into_iter()
        .collect();
    let orphans: HashSet<String> = run_lines("pacman", &["-Qdtq"])
        .unwrap_or_default()
        .into_iter()
        .collect();

    let mut targets: Vec<String> = explicit.union(&orphans).cloned().collect();
    targets.sort();
    if targets.is_empty() {
        return Ok(Vec::new());
    }

    let mut args = vec!["-Qi".to_string()];
    args.extend(targets);
    let output = Command::new("pacman")
        .args(&args)
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("执行 pacman -Qi 失败：{e}"))?;

    let text = String::from_utf8_lossy(&output.stdout);
    let blocks = parse_info_blocks(&text);
    let mut items = Vec::with_capacity(blocks.len());
    for fields in blocks {
        let Some(name) = fields.get("Name").cloned() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let version = fields.get("Version").cloned().unwrap_or_default();
        let desc = fields.get("Description").cloned().unwrap_or_default();
        let size = fields
            .get("Installed Size")
            .cloned()
            .unwrap_or_else(|| "—".into());
        let is_aur = foreign.contains(&name);
        let is_orphan = orphans.contains(&name);
        let source = if is_aur {
            PkgSource::Aur
        } else {
            PkgSource::Official("官方".into())
        };
        items.push(PkgItem {
            id: name,
            source,
            version,
            latest_version: None,
            size,
            votes_or_info: if is_orphan {
                "孤儿包".into()
            } else {
                String::new()
            },
            desc,
            installed: true,
            orphan: is_orphan,
        });
    }

    items.sort_by(|a, b| a.id.to_lowercase().cmp(&b.id.to_lowercase()));
    Ok(items)
}

pub fn check_updates() -> Result<Vec<(String, String, String, PkgSource)>, String> {
    let foreign: HashSet<String> = run_lines("pacman", &["-Qmq"])
        .unwrap_or_default()
        .into_iter()
        .collect();
    let output = if has_paru() {
        Command::new("paru")
            .args(["-Qu", "--color", "never"])
            .env("LC_ALL", "C")
            .output()
    } else {
        Command::new("pacman")
            .args(["-Qu", "--color", "never"])
            .env("LC_ALL", "C")
            .output()
    }
    .map_err(|e| format!("检查更新失败：{e}"))?;

    let text = String::from_utf8_lossy(&output.stdout);
    Ok(parse_updates_output(&text, &foreign))
}

pub fn search_packages(
    query: &str,
    filter: SearchSource,
    installed_map: &HashMap<String, String>,
) -> Result<Vec<PkgItem>, String> {
    let q = query.trim();
    let use_paru = has_paru();

    if q.is_empty() {
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        for &pkg_name in CURATED_PACKAGES {
            let output = if use_paru {
                Command::new("paru")
                    .args(["-Ss", "--color", "never", &format!("^{pkg_name}$")])
                    .env("LC_ALL", "C")
                    .output()
            } else {
                Command::new("pacman")
                    .args(["-Ss", "--color", "never", &format!("^{pkg_name}$")])
                    .env("LC_ALL", "C")
                    .output()
            };
            if let Ok(out) = output {
                let text = String::from_utf8_lossy(&out.stdout);
                for mut item in parse_search_output(&text) {
                    if item.id == pkg_name && seen.insert(item.id.clone()) {
                        let source_ok = match filter {
                            SearchSource::All => true,
                            SearchSource::Official => item.source.is_official(),
                            SearchSource::Aur => !item.source.is_official(),
                        };
                        if source_ok {
                            if let Some(inst_ver) = installed_map.get(&item.id) {
                                item.installed = true;
                                if inst_ver != &item.version {
                                    item.latest_version = Some(item.version.clone());
                                    item.version = inst_ver.clone();
                                }
                            }
                            items.push(item);
                        }
                    }
                }
            }
        }
        return Ok(items);
    }

    let output = match (filter, use_paru) {
        (SearchSource::Official, _) | (_, false) => Command::new("pacman")
            .args(["-Ss", "--color", "never", q])
            .env("LC_ALL", "C")
            .output(),
        (SearchSource::Aur, true) => Command::new("paru")
            .args(["-Ssa", "--color", "never", "--limit", "40", q])
            .env("LC_ALL", "C")
            .output(),
        (SearchSource::All, true) => Command::new("paru")
            .args(["-Ss", "--color", "never", "--limit", "40", q])
            .env("LC_ALL", "C")
            .output(),
    }
    .map_err(|e| format!("搜索软件包失败：{e}"))?;

    let text = String::from_utf8_lossy(&output.stdout);
    let mut items = parse_search_output(&text);
    for item in &mut items {
        if let Some(inst_ver) = installed_map.get(&item.id) {
            item.installed = true;
            if inst_ver != &item.version {
                item.latest_version = Some(item.version.clone());
                item.version = inst_ver.clone();
            }
        }
    }
    if items.len() > 80 {
        items.truncate(80);
    }
    Ok(items)
}

pub fn fetch_detail(id: &str, source: &PkgSource, installed: bool) -> Result<PkgDetail, String> {
    let output = if installed {
        Command::new("pacman")
            .args(["-Qi", id])
            .env("LC_ALL", "C")
            .output()
    } else if !source.is_official() && has_paru() {
        Command::new("paru")
            .args(["-Si", "--color", "never", id])
            .env("LC_ALL", "C")
            .output()
    } else {
        Command::new("pacman")
            .args(["-Si", "--color", "never", id])
            .env("LC_ALL", "C")
            .output()
    }
    .map_err(|e| format!("读取包详情失败：{e}"))?;

    let text = String::from_utf8_lossy(&output.stdout);
    let fields = parse_info_blocks(&text)
        .into_iter()
        .next()
        .ok_or_else(|| format!("未找到 {id} 的详细信息"))?;

    let version = fields.get("Version").cloned().unwrap_or_default();
    let desc = fields.get("Description").cloned().unwrap_or_default();
    let packager = fields
        .get("Packager")
        .or_else(|| fields.get("Maintainer"))
        .cloned()
        .unwrap_or_else(|| "未知".into());
    let license = fields
        .get("Licenses")
        .cloned()
        .unwrap_or_else(|| "未知".into());
    let size = fields
        .get("Installed Size")
        .or_else(|| fields.get("Download Size"))
        .cloned()
        .unwrap_or_else(|| "—".into());
    let build_date = fields
        .get("Build Date")
        .or_else(|| fields.get("Last Modified"))
        .cloned()
        .unwrap_or_else(|| "—".into());
    let url = fields.get("URL").cloned().unwrap_or_default();
    let deps_raw = fields
        .get("Depends On")
        .map(String::as_str)
        .unwrap_or("None");
    let deps = if deps_raw.eq_ignore_ascii_case("none") || deps_raw.trim().is_empty() {
        Vec::new()
    } else {
        deps_raw
            .split_whitespace()
            .map(ToOwned::to_owned)
            .collect()
    };

    let cli_cmd = if installed {
        format!("pacman -Rns {id}")
    } else if source.is_official() {
        format!("sudo pacman -S {id}")
    } else {
        format!("paru -S {id}")
    };

    Ok(PkgDetail {
        id: id.to_string(),
        source: source.clone(),
        version,
        latest_version: None,
        desc,
        packager,
        license,
        size,
        build_date,
        url,
        deps,
        cli_cmd,
    })
}

pub fn run_pkg_task(
    task_id: u64,
    title: String,
    kind: PkgTaskKind,
    pkgs: Vec<(String, PkgSource)>,
    tx: Sender<TaskEvent>,
) {
    std::thread::spawn(move || {
        let use_paru = has_paru();
        let any_aur = pkgs.iter().any(|(_, src)| !src.is_official());
        let ids: Vec<String> = pkgs.into_iter().map(|(id, _)| id).collect();

        let (program, args): (&str, Vec<String>) = match kind {
            PkgTaskKind::RefreshDb => ("pkexec", vec!["pacman".into(), "-Sy".into()]),
            PkgTaskKind::Remove => {
                let mut a = vec!["pacman".into(), "-Rns".into(), "--noconfirm".into()];
                a.extend(ids);
                ("pkexec", a)
            }
            PkgTaskKind::UpdateAll => {
                if use_paru {
                    (
                        "paru",
                        vec![
                            "-Syu".into(),
                            "--noconfirm".into(),
                            "--skipreview".into(),
                            "--sudo".into(),
                            "/usr/bin/pkexec".into(),
                        ],
                    )
                } else {
                    ("pkexec", vec!["pacman".into(), "-Syu".into(), "--noconfirm".into()])
                }
            }
            PkgTaskKind::Install | PkgTaskKind::Update => {
                if any_aur && use_paru {
                    let mut a = vec![
                        "-S".into(),
                        "--noconfirm".into(),
                        "--skipreview".into(),
                        "--needed".into(),
                        "--sudo".into(),
                        "/usr/bin/pkexec".into(),
                    ];
                    a.extend(ids);
                    ("paru", a)
                } else {
                    let mut a = vec![
                        "pacman".into(),
                        "-S".into(),
                        "--noconfirm".into(),
                        "--needed".into(),
                    ];
                    a.extend(ids);
                    ("pkexec", a)
                }
            }
        };

        let cmd_display = format!("{program} {}", args.join(" "));
        let _ = tx.send_blocking(TaskEvent::Started {
            task_id,
            title: title.clone(),
            cmd: cmd_display,
        });

        let mut child = match Command::new(program)
            .args(&args)
            .env("LC_ALL", "C")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                let _ = tx.send_blocking(TaskEvent::LogLine {
                    task_id,
                    line: format!("启动失败：{error}"),
                });
                let _ = tx.send_blocking(TaskEvent::Finished {
                    task_id,
                    ok: false,
                    summary: format!("{title} 启动失败：{error}"),
                });
                return;
            }
        };

        let stdout_handle = child.stdout.take().map(|stdout| {
            let tx_c = tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    let _ = tx_c.send_blocking(TaskEvent::LogLine { task_id, line });
                }
            })
        });
        let stderr_handle = child.stderr.take().map(|stderr| {
            let tx_c = tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let _ = tx_c.send_blocking(TaskEvent::LogLine { task_id, line });
                }
            })
        });

        let status = child.wait();
        if let Some(h) = stdout_handle {
            let _ = h.join();
        }
        if let Some(h) = stderr_handle {
            let _ = h.join();
        }

        match status {
            Ok(st) if st.success() => {
                let _ = tx.send_blocking(TaskEvent::Finished {
                    task_id,
                    ok: true,
                    summary: format!("{title} 已完成"),
                });
            }
            Ok(st) => {
                let _ = tx.send_blocking(TaskEvent::Finished {
                    task_id,
                    ok: false,
                    summary: format!("{title} 失败（退出码 {:?}）", st.code()),
                });
            }
            Err(error) => {
                let _ = tx.send_blocking(TaskEvent::Finished {
                    task_id,
                    ok: false,
                    summary: format!("{title} 等待异常：{error}"),
                });
            }
        }
    });
}

pub fn parse_search_output(text: &str) -> Vec<PkgItem> {
    let mut items = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        if line.is_empty() || line.starts_with(' ') || line.starts_with('\t') {
            i += 1;
            continue;
        }
        let Some((repo_and_name, rest)) = line.split_once(' ') else {
            i += 1;
            continue;
        };
        let Some((repo, name)) = repo_and_name.split_once('/') else {
            i += 1;
            continue;
        };
        let rest_trim = rest.trim();
        let mut parts = rest_trim.split_whitespace();
        let version = parts.next().unwrap_or("").to_string();
        let tail = rest_trim.strip_prefix(&version).unwrap_or("").trim();

        let installed = tail.contains("[installed") || tail.contains("[Installed");
        let mut size = "—".to_string();
        let mut votes_or_info = String::new();
        if let Some(bracket_start) = tail.find('[') {
            if let Some(bracket_end) = tail[bracket_start..].find(']') {
                let inner = tail[bracket_start + 1..bracket_start + bracket_end].trim();
                if repo.eq_ignore_ascii_case("aur") {
                    votes_or_info = inner.to_string();
                } else if let Some(first_unit) = inner.split("  ").next() {
                    if !first_unit.eq_ignore_ascii_case("installed")
                        && !first_unit.starts_with("installed:")
                    {
                        size = first_unit.to_string();
                    }
                }
            }
        }

        let mut desc = String::new();
        if i + 1 < lines.len() && (lines[i + 1].starts_with("    ") || lines[i + 1].starts_with('\t'))
        {
            desc = lines[i + 1].trim().to_string();
            i += 1;
        }

        let source = if repo.eq_ignore_ascii_case("aur") {
            PkgSource::Aur
        } else {
            PkgSource::Official(repo.to_string())
        };

        items.push(PkgItem {
            id: name.to_string(),
            source,
            version,
            latest_version: None,
            size,
            votes_or_info,
            desc,
            installed,
            orphan: false,
        });
        i += 1;
    }

    items
}

pub fn parse_updates_output(
    text: &str,
    foreign: &HashSet<String>,
) -> Vec<(String, String, String, PkgSource)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // 格式：`name old_ver -> new_ver`
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() >= 4 && parts[2] == "->" {
            let name = parts[0].to_string();
            let old_ver = parts[1].to_string();
            let new_ver = parts[3].to_string();
            let source = if foreign.contains(&name) {
                PkgSource::Aur
            } else {
                PkgSource::Official("官方".into())
            };
            out.push((name, old_ver, new_ver, source));
        }
    }
    out
}

pub fn parse_info_blocks(text: &str) -> Vec<HashMap<String, String>> {
    let mut blocks = Vec::new();
    let mut current: HashMap<String, String> = HashMap::new();
    let mut last_key: Option<String> = None;

    for line in text.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(current);
                current = HashMap::new();
                last_key = None;
            }
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(ref key) = last_key {
                let entry = current.entry(key.clone()).or_default();
                if !entry.is_empty() {
                    entry.push(' ');
                }
                entry.push_str(line.trim());
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_string();
            let val = v.trim().to_string();
            current.insert(key.clone(), val);
            last_key = Some(key);
        }
    }

    if !current.is_empty() {
        blocks.push(current);
    }
    blocks
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacmanRepo {
    pub name: String,
    pub servers: Vec<String>,
    pub include: Option<String>,
    pub sig_level: Option<String>,
    pub protected: bool,
    pub managed_by_papapad: bool,
}

const PROTECTED_REPOS: &[&str] = &[
    "core",
    "extra",
    "multilib",
    "core-testing",
    "extra-testing",
    "multilib-testing",
    "linux-surface",
];

const MANAGED_MARKER: &str = "# Added by PaPaPad";
const PACMAN_CONF_PATH: &str = "/etc/pacman.conf";

pub fn parse_pacman_conf(text: &str) -> Vec<PacmanRepo> {
    let mut repos = Vec::new();
    let mut current: Option<PacmanRepo> = None;
    let mut last_non_empty = "";

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() >= 3 {
            if let Some(repo) = current.take() {
                repos.push(repo);
            }
            let name = trimmed[1..trimmed.len() - 1].trim();
            if !name.eq_ignore_ascii_case("options") && !name.is_empty() {
                let managed = last_non_empty == MANAGED_MARKER;
                let protected = PROTECTED_REPOS.contains(&name);
                current = Some(PacmanRepo {
                    name: name.to_string(),
                    servers: Vec::new(),
                    include: None,
                    sig_level: None,
                    protected,
                    managed_by_papapad: managed,
                });
            }
            last_non_empty = trimmed;
            continue;
        }
        if !trimmed.starts_with('#') {
            if let Some(repo) = current.as_mut() {
                if let Some((k, v)) = trimmed.split_once('=') {
                    let key = k.trim();
                    let val = v.trim();
                    if key.eq_ignore_ascii_case("Server") {
                        repo.servers.push(val.to_string());
                    } else if key.eq_ignore_ascii_case("Include") {
                        repo.include = Some(val.to_string());
                    } else if key.eq_ignore_ascii_case("SigLevel") {
                        repo.sig_level = Some(val.to_string());
                    }
                }
            }
        }
        last_non_empty = trimmed;
    }

    if let Some(repo) = current.take() {
        repos.push(repo);
    }
    repos
}

pub fn load_pacman_repos() -> Result<Vec<PacmanRepo>, String> {
    let text = std::fs::read_to_string(PACMAN_CONF_PATH)
        .map_err(|e| format!("读取 {PACMAN_CONF_PATH} 失败：{e}"))?;
    Ok(parse_pacman_conf(&text))
}

pub fn append_pacman_repo(
    text: &str,
    name: &str,
    server: &str,
    sig_level: Option<&str>,
) -> Result<String, String> {
    let clean_name = name.trim();
    if clean_name.is_empty() {
        return Err("源名称不能为空".into());
    }
    if !clean_name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err("源名称仅支持英文字母、数字、点、下划线和短横线".into());
    }
    if clean_name.eq_ignore_ascii_case("options") {
        return Err("源名称不能为 options".into());
    }
    if parse_pacman_conf(text).iter().any(|r| r.name == clean_name) {
        return Err(format!("软件源 [{clean_name}] 已存在"));
    }

    let clean_server = server.trim();
    if clean_server.is_empty() || clean_server.contains('\n') || clean_server.contains('\r') {
        return Err("Server URL 无效".into());
    }
    if !(clean_server.starts_with("http://")
        || clean_server.starts_with("https://")
        || clean_server.starts_with("file://"))
    {
        return Err("Server URL 必须以 http://、https:// 或 file:// 开头".into());
    }

    let mut out = text.trim_end().to_string();
    out.push_str("\n\n");
    out.push_str(MANAGED_MARKER);
    out.push('\n');
    out.push('[');
    out.push_str(clean_name);
    out.push_str("]\n");
    if let Some(sig) = sig_level.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str("SigLevel = ");
        out.push_str(sig);
        out.push('\n');
    }
    out.push_str("Server = ");
    out.push_str(clean_server);
    out.push('\n');
    Ok(out)
}

pub fn remove_pacman_repo(text: &str, name: &str) -> Result<String, String> {
    let clean_name = name.trim();
    if PROTECTED_REPOS.contains(&clean_name) {
        return Err(format!("不能删除系统内置源 [{clean_name}]"));
    }

    let lines: Vec<&str> = text.lines().collect();
    let target_header = format!("[{clean_name}]");
    let mut start_idx: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        if line.trim() == target_header {
            start_idx = Some(i);
            break;
        }
    }
    let Some(header_idx) = start_idx else {
        return Err(format!("未在 pacman.conf 中找到软件源 [{clean_name}]"));
    };

    let mut remove_from = header_idx;
    if header_idx > 0 && lines[header_idx - 1].trim() == MANAGED_MARKER {
        remove_from = header_idx - 1;
    }

    let mut remove_to = lines.len();
    for (i, line) in lines.iter().enumerate().skip(header_idx + 1) {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() >= 3 {
            remove_to = i;
            break;
        }
    }

    let mut kept: Vec<&str> = Vec::with_capacity(lines.len());
    kept.extend_from_slice(&lines[..remove_from]);
    kept.extend_from_slice(&lines[remove_to..]);

    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    let mut result = kept.join("\n");
    if !result.is_empty() {
        result.push('\n');
    }
    Ok(result)
}

pub fn run_repo_change_task(
    task_id: u64,
    title: String,
    new_conf: String,
    post_install_keyring: Option<String>,
    tx: Sender<TaskEvent>,
) {
    std::thread::spawn(move || {
        let tmp_path = format!(
            "/tmp/papapad-pacman-conf-{}-{task_id}.tmp",
            std::process::id()
        );
        if let Err(error) = std::fs::write(&tmp_path, new_conf) {
            let _ = tx.send_blocking(TaskEvent::Started {
                task_id,
                title: title.clone(),
                cmd: "写入临时 pacman.conf".into(),
            });
            let _ = tx.send_blocking(TaskEvent::LogLine {
                task_id,
                line: format!("写入临时文件失败：{error}"),
            });
            let _ = tx.send_blocking(TaskEvent::Finished {
                task_id,
                ok: false,
                summary: format!("{title} 失败：{error}"),
            });
            return;
        }

        let mut script = format!(
            "cp /etc/pacman.conf /etc/pacman.conf.papapad.bak && install -m 644 '{tmp_path}' /etc/pacman.conf && rm -f '{tmp_path}' && pacman -Sy --noconfirm"
        );
        if post_install_keyring.as_deref() == Some("archlinuxcn-keyring") {
            script.push_str(
                " && (pacman-key --lsign-key farseerfc@archlinux.org >/dev/null 2>&1 || true) && pacman -S --noconfirm --needed archlinuxcn-keyring",
            );
        }

        let _ = tx.send_blocking(TaskEvent::Started {
            task_id,
            title: title.clone(),
            cmd: "pkexec 更新 /etc/pacman.conf 并同步数据库".into(),
        });

        let mut child = match Command::new("pkexec")
            .args(["sh", "-c", &script])
            .env("LC_ALL", "C")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                let _ = std::fs::remove_file(&tmp_path);
                let _ = tx.send_blocking(TaskEvent::LogLine {
                    task_id,
                    line: format!("启动 pkexec 失败：{error}"),
                });
                let _ = tx.send_blocking(TaskEvent::Finished {
                    task_id,
                    ok: false,
                    summary: format!("{title} 启动失败：{error}"),
                });
                return;
            }
        };

        let stdout_handle = child.stdout.take().map(|stdout| {
            let tx_c = tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    let _ = tx_c.send_blocking(TaskEvent::LogLine { task_id, line });
                }
            })
        });
        let stderr_handle = child.stderr.take().map(|stderr| {
            let tx_c = tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let _ = tx_c.send_blocking(TaskEvent::LogLine { task_id, line });
                }
            })
        });

        let status = child.wait();
        if let Some(h) = stdout_handle {
            let _ = h.join();
        }
        if let Some(h) = stderr_handle {
            let _ = h.join();
        }
        let _ = std::fs::remove_file(&tmp_path);

        match status {
            Ok(st) if st.success() => {
                let _ = tx.send_blocking(TaskEvent::Finished {
                    task_id,
                    ok: true,
                    summary: format!("{title} 已完成"),
                });
            }
            Ok(st) => {
                let _ = tx.send_blocking(TaskEvent::Finished {
                    task_id,
                    ok: false,
                    summary: format!("{title} 失败（退出码 {:?}）", st.code()),
                });
            }
            Err(error) => {
                let _ = tx.send_blocking(TaskEvent::Finished {
                    task_id,
                    ok: false,
                    summary: format!("{title} 等待异常：{error}"),
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_search_output_handles_official_and_aur() {
        let sample = "\
extra/ripgrep 16.0.0-1 [1.40 MiB 4.18 MiB] [installed]
    A search tool that combines the usability of ag with the raw speed of grep
aur/ripgrep-git 15.1.0.r4.57c190d5-1 [+13 ~0.00]
    A search tool that combines the usability of The Silver Searcher
";
        let items = parse_search_output(sample);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "ripgrep");
        assert_eq!(items[0].source, PkgSource::Official("extra".into()));
        assert_eq!(items[0].version, "16.0.0-1");
        assert!(items[0].installed);
        assert_eq!(items[0].size, "1.40 MiB 4.18 MiB");

        assert_eq!(items[1].id, "ripgrep-git");
        assert_eq!(items[1].source, PkgSource::Aur);
        assert!(!items[1].installed);
        assert_eq!(items[1].votes_or_info, "+13 ~0.00");
    }

    #[test]
    fn parse_updates_output_tags_aur() {
        let sample = "\
firefox 134.0-1 -> 135.0-1
localsend-bin 1.16.1-1 -> 1.17.0-1
";
        let mut foreign = HashSet::new();
        foreign.insert("localsend-bin".to_string());
        let updates = parse_updates_output(sample, &foreign);
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0].0, "firefox");
        assert!(updates[0].3.is_official());
        assert_eq!(updates[1].0, "localsend-bin");
        assert_eq!(updates[1].3, PkgSource::Aur);
    }

    #[test]
    fn parse_info_blocks_handles_multiline_deps() {
        let sample = "\
Name            : ripgrep
Version         : 16.0.0-1
Description     : Fast grep
Depends On      : pcre2
                  gcc-libs
Installed Size  : 4.18 MiB

Name            : btop
Version         : 1.4.0-1
";
        let blocks = parse_info_blocks(sample);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].get("Name").map(String::as_str), Some("ripgrep"));
        assert_eq!(
            blocks[0].get("Depends On").map(String::as_str),
            Some("pcre2 gcc-libs")
        );
        assert_eq!(blocks[1].get("Name").map(String::as_str), Some("btop"));
    }

    #[test]
    fn parse_pacman_conf_reads_builtin_and_custom_repos() {
        let conf = "\
[options]
HoldPkg = pacman glibc

[core]
Include = /etc/pacman.d/mirrorlist

[linux-surface]
Server = https://pkg.surfacelinux.com/arch/

# Added by PaPaPad
[archlinuxcn]
SigLevel = Optional TrustAll
Server = https://mirrors.tuna.tsinghua.edu.cn/archlinuxcn/$arch
";
        let repos = parse_pacman_conf(conf);
        assert_eq!(repos.len(), 3);
        assert_eq!(repos[0].name, "core");
        assert!(repos[0].protected);
        assert_eq!(repos[1].name, "linux-surface");
        assert!(repos[1].protected);
        assert_eq!(repos[2].name, "archlinuxcn");
        assert!(!repos[2].protected);
        assert!(repos[2].managed_by_papapad);
        assert_eq!(
            repos[2].sig_level.as_deref(),
            Some("Optional TrustAll")
        );
    }

    #[test]
    fn append_and_remove_pacman_repo_roundtrip() {
        let base = "[core]\nInclude = /etc/pacman.d/mirrorlist\n";
        let added = append_pacman_repo(
            base,
            "archlinuxcn",
            "https://mirrors.tuna.tsinghua.edu.cn/archlinuxcn/$arch",
            None,
        )
        .unwrap();
        assert!(added.contains("# Added by PaPaPad\n[archlinuxcn]\n"));
        assert!(append_pacman_repo(
            &added,
            "archlinuxcn",
            "https://mirrors.tuna.tsinghua.edu.cn/archlinuxcn/$arch",
            None,
        )
        .is_err());

        let removed = remove_pacman_repo(&added, "archlinuxcn").unwrap();
        assert_eq!(removed, base);
    }

    #[test]
    fn remove_pacman_repo_blocks_protected_repos() {
        let base = "[core]\nInclude = /etc/pacman.d/mirrorlist\n[linux-surface]\nServer = https://pkg.surfacelinux.com/arch/\n";
        assert!(remove_pacman_repo(base, "core").is_err());
        assert!(remove_pacman_repo(base, "linux-surface").is_err());
    }
}

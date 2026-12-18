# 自研图形登录界面（greeter，2026-12-18）

## 目标
开机后不再停在 TTY，而是出现 PaPaPad 自研图形登录界面：用户选择、时钟/日期、密码输入；认证成功后启动 `niri-session`。

## 组件
- `src/ui/greeter.rs`：`papapad --greeter` 独立 GTK4 应用（`io.github.tomdan.papapad.greeter`，NON_UNIQUE）。
  - 渐变背景 + PaPaPad 品牌 + 96px 时钟/日期（每秒刷新）
  - 用户列表：读取 `/etc/passwd`，列出 UID 1000–64999 且有可登录 shell 的用户（当前只有 tomdan）；点击选中高亮
  - 密码输入框（GtkPasswordEntry）、登录按钮、错误/状态行、提示「niri 会话 · 由 PaPaPad 登录界面启动」
  - 认证在后台线程用 `greetd_ipc`（sync-codec）通过 greetd IPC socket（`GREETD_SOCK` 或 `/run/greetd.sock`）：
    `CreateSession{username}` → 收到 AuthMessage 后 `PostAuthMessageResponse{password}`（最多 4 次提示）→ `Success` → `StartSession{cmd:[/usr/bin/niri-session]}` → `Success` → UI 退出。
    greetd 的 Error description 写到 stderr（csh 日志），UI 显示「登录失败，请检查密码后重试」并清空/重新聚焦。
  - 样式：`style/greeter.css` 用 `include_str!` 编译时嵌入（greeter 用户无需读取 /home/tomdan 仓库文件）。
- **底层**：`greetd` + `cage -s` 作为特权会话启动器/小亭合成器（不提供 UI）；greeter UI 与认证逻辑是 PaPaPad 自研。
- `scripts/install-greeter.sh`（需要 root 一次）：
  1. `pacman -S --needed --noconfirm greetd cage`
  2. 复制二进制到 `/usr/local/bin/papapad-greeter`
  3. 创建/准备 `greeter` 系统用户（加入 video/render/input 组）
  4. 如缺失则写 `/etc/pam.d/greetd`（system-auth）
  5. 备份并写 `/etc/greetd/config.toml`：
     ```
     [terminal]
     vt = 1
     [default_session]
     command = "cage -s -- /usr/local/bin/papapad-greeter --greeter"
     user = "greeter"
     ```
  6. `systemctl disable getty@tty1.service`（仅下次启动生效，不停止当前会话）并 `systemctl enable greetd.service`
  - 不在当前 niri 会话里重启 greetd；需重启电脑验证。

## 当前验证状态（2026-12-18 11:48）
- `cargo build` 成功；`greetd_ipc` 0.10.3 编译通过（旧 `CssProvider::load_from_data` 弃用警告已改 `load_from_string`）。`cargo test` **29 passed**：新增 mock greetd Unix socket 测试 `greetd_login_handles_password_prompt_and_start`（CreateSession → AuthMessage Secret → PostAuthMessageResponse “secret” → Success → StartSession niri-session → Success）与 `greetd_login_surfaces_error_description`（Error description "Authentication failed" 正确返回）。
- 在当前 niri 会话中运行 `papapad --greeter` 真机截图 `greeter1.png`：渐变背景、大时钟/日期、选中用户 `tomdan` 蓝色高亮、密码框、登录按钮、提示均正常（第一次截图按钮白色不可读，已加 `background-image:none` 修复并重截）。
- **未安装 greetd/cage，未重启验证 from-boot greeter**：本机没有 sudo 免密；需要用户运行一次 `sudo bash /home/tomdan/PaPaPad/scripts/install-greeter.sh`（输入密码），然后手动重启。当前安装脚本尚未执行。
- 已知风险：Arch `greetd` + `cage` 在 greeter 用户下的 DRM/logind 访问可能需要 seatd 或组权限；脚本先尝试把 greeter 加入 video/render/input；若日志报 DRM permission error，再加 `seatd` / 调整 greetd 配置。
- 目前只有 tomdan 一个真人用户（`/etc/passwd`），用户选择列表只有一项；多用户逻辑已按 UID 枚举实现。

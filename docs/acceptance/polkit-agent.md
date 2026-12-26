# PaPaPad 自研 Polkit 认证代理 · 实现与验收记录

> 日期：2026-12-25（真机验证延伸至 2026-12-26）
>
> 设计文档：[docs/polkit-agent.md](../polkit-agent.md) · 界面稿：`docs/mockups/13..17-polkit-agent-*`

## 1. 交付内容

| 文件 | 内容 |
|---|---|
| `src/backend/polkit.rs` | System bus 代理对象、logind 显示会话注册/重注册、FIFO 请求队列与 `QueueUpdated`、多身份 `AuthIdentity`、惰性 PAM helper socket 会话（防取消/超时误计 faillock）、文本清洗截断、调用者校验、`SIGTERM`/`SIGINT` 优雅注销、单测 |
| `src/ui/polkit_agent.rs` | 独立 `GtkApplication` + 双 Layer Shell surface（Smoke Top / Acrylic Overlay）、状态机、多身份 `GtkDropDown`、标准密码提示本地化、错误态 `.is-error` 高亮、实时队列数、动态主题/accent、CSS 热重载、`wvkbd` 去重与点击重唤、退出联动 |
| `src/core/runtime_state.rs` | `surface-state.json` 原子发布/读取/父目录监听；2 个单测 |
| `src/ui/topbar.rs` | 初始化、`FormFactorChanged`、`ThemeChanged`、`SurfaceMaterialChanged`、`AccentColorChanged`、`ConfigUpdated` 时发布运行时镜像 |
| `src/main.rs` / `src/*/mod.rs` | `papapad --polkit-agent` 入口与模块接线 |
| `style/main.css` | 追加 `.polkit-*` 样式（Smoke / Acrylic / 4-8-12 圆角 / Accent 焦点底线 / 亮暗 token） |
| `src/ui/metrics.rs` | Polkit 卡片布局常量 |
| `scripts/papapad-polkit-agent.sh` | systemd 用户服务入口；会话环境、`umask 077`、禁 core dump、exec agent |
| `config/papapad-polkit-agent.service` | systemd --user 服务（`Restart=always`，`PartOf=niri.service`，`WantedBy=graphical-session.target`） |
| `scripts/install-polkit-agent.sh` | 安装/启用用户服务，并提示移除 niri 中的 polkit-gnome 启动项 |
| `src/protocol.rs` / `src/backend/control.rs` / `src/backend/vkbd.rs` | 新增 `SetAuthKeyboardVisible` 与 `vkbd-auth-show`/`vkbd-auth-hide` 控制命令；VkbdBridge 在 Tablet 且允许自动弹键盘时强制显示/收回 wvkbd |

## 2. 本地已验证（2026-12-25，Windows 同步目录／沙箱环境）

- `cargo check --offline`：通过。
- `cargo test --offline`（2026-12-26 补全后）：**100 passed, 0 failed**；覆盖 helper 行解析与 `g_strcompress` 语义、用户名/cookie 握手、取消前零连接（faillock 绕过）、惰性提交失败重试与成功、多身份切换、socket 缺失 Fatal、接口 introspection 参数顺序、`org.freedesktop.PolicyKit1.Error.*` 错误名、身份收集与管理员判断、details 过滤与文本清洗截断、队列 FIFO/去重/上限/实时刷新、队列取消、当前请求取消、shutdown 清理，以及 UI `normalize_prompt_label`。
- UI 冒烟：在隔离的（不存在的）`DBUS_SYSTEM_BUS_ADDRESS` 下运行 `target/debug/papapad --polkit-agent` 约 4 秒：
  - 日志出现 `Polkit 认证代理后端启动`、`Polkit 验证框界面已就绪（无请求时不映射任何窗口）`；
  - 日志出现 `Polkit 认证代理使用 layer-shell：backdrop(Top) + dialog(Overlay)`；
  - 无 CSS 解析错误、无 panic；后端按设计退避重连。
- 运行时镜像热更新冒烟：用可写临时 `XDG_RUNTIME_DIR`（含实际 Wayland socket 的符号链接）启动 `release` 二进制，先写 `desktop/theme-light/#EB762A`，约 2 秒后原子替换为 `tablet/theme-dark/#0078D4`；日志顺序出现 `Polkit 验证框强调色已热更新（未重建窗口/控件）` 与 `Polkit 验证框主题/双态已热更新 form="tablet" theme=theme-dark`，无 panic。
- `style/main.css` 由 UI 进程实际加载；上述两次冒烟均无 CSS 解析错误。
- 沙箱默认的 `/run/user/1000` 为只读，直接用它会触发“主题/双态保持启动值”的降级路径；改用可写的临时 `XDG_RUNTIME_DIR` 后，运行时镜像监听与热更新已验证通过（见上）。
- 真实 system bus 注册探测（未修改 niri/systemd 会话配置）：最初暴露并修复了 `User.Display` 实际为 `(so)` 而不是 `o` 的签名问题；修复后 `RegisterAuthenticationAgent(subject=unix-session:3, locale, agent path)` 已到达本机 polkitd，返回 `An authentication agent already exists for the given subject session_id=3`。这证明显示会话查找与 subject 序列化/匹配正确；旧代理随后在 §2.1 中被停止并完成成功注册。

### 2.1 真机会话部署与冒烟（2026-12-25 16:43 – 2026-12-26 12:09 CST）

- 备份 `/home/tomdan/.config/niri/config.kdl` → `config.kdl.bak-polkit-agent-20261225`，注释 `spawn-at-startup "/usr/lib/polkit-gnome/polkit-gnome-authentication-agent-1"`；`niri validate` 通过。
- 运行 `scripts/install-polkit-agent.sh`，`papapad-polkit-agent.service` 已启用并运行；重启 `papapad.service` 使用新 release 二进制后，`/run/user/1000/papapad/surface-state.json` 写入 `desktop/theme-light/material-glass/#EB762A`。
- 结束旧 `polkit-gnome` 进程并重启代理服务后，代理日志出现 `已向 polkitd 注册认证代理 session_id=3`。
- 以 `pkcheck --action-id org.freedesktop.policykit.exec --process $$ --allow-user-interaction` 触发请求：代理日志出现 `收到认证请求 id=1`、`显示 Polkit 认证请求 id=1 queued=0`；`niri msg --json layers` 出现 `papapad-polkit-backdrop`（Top / None）与 `papapad-polkit-dialog`（Overlay / Exclusive）；现场截屏确认卡片正常显示在当前桌面（包含系统 Polkit 英文消息与中文副标题、账户行、密码框、取消/验证按钮）。
- 等待 pkcheck 超时退出后，请求被关闭、两层 surface 均从 `niri msg --json layers` 消失，代理日志出现 `后端关闭 Polkit 验证请求 id=1`。
- 再触发一次请求（id=2），在弹窗保持打开时临时把 `config.toml` 的 `theme.accent` 从 `#EB762A` 改为 `#0078D4` 并发送 `reload-config`：`surface-state.json` 变为 `#0078D4`，代理日志出现 `Polkit 验证框强调色已热更新（未重建窗口/控件）`；随后恢复 `#EB762A` 并 reload，再次出现同一条热更新日志；弹窗全程未关闭。脚本退出时已恢复 `accent = "#EB762A"`。未做真实键盘输入，因此“输入到一半内容保持”与视觉截图仍需用户现场确认。
- 真实 `pkcheck` 成功（正确密码）：16:54:29 的请求 id=3 在约 7.6 秒后完成，`pkcheck` 返回 0 且输出 `polkit\56result=auth_admin`，代理日志出现 `Polkit 验证成功，收起验证框 id=3`；用户已确认这次是现场输入的正确密码，正确密码成功路径真机通过。
- 用户取消（Esc）：用 uinput 虚拟键盘向当前焦点发送 Esc 后，`pkcheck` 返回 3 并输出 `polkit\56dismissed=true`，代理日志出现 `用户取消 Polkit 验证请求 id=4`，两层 surface 立即消失。
- 错误密码重试：用 uinput 虚拟键盘输入 `wrongpass` + Enter 后，弹窗显示红色 `密码不正确，请重试。`，密码框清空并重新开放输入，请求保持打开；随后 Esc 关闭。输入字符串未出现在代理 journal（`grep wrongpass` 无结果）。
- 点击“取消”按钮：17:27:42 的请求 id=4 由用户现场点击取消按钮关闭，`pkcheck` 返回 `dismissed=true`，代理日志出现 `用户取消 Polkit 验证请求 id=4`。
- 并发队列：同时启动两个不同 action 的 `pkcheck`，17:28:27 首个请求 id=6 显示；17:28:28 第二个 id=7 到达但未显示；17:28:32 id=6 超时关闭后 id=7 立即显示并标 `queued=0`；17:28:43 id=7 超时关闭。单卡片 FIFO 顺序真机验证。
- **polkitd 重启重注册**：2026-12-26 12:06 代理服务重建后重新注册；12:09:09 用户执行 `sudo systemctl restart polkit` 后 polkitd 新 PID 968771，代理日志依次出现 `polkitd owner 变化...重新注册` 与 `已向 polkitd 注册认证代理 session_id=3`，当前服务 active、无残留弹窗。
- **wvkbd 真实触控第一次尝试失败**：12:27 强制平板模式并弹出验证框，`wvkbd` 层正常出现；用户触摸屏幕后，系统 `papapad-touch-watchdog` 于 12:29:31 记录 `BTN_TOUCH 持续为 1 且无新事件 ... last_btn_touch=Some(1) last_tracking_id=Some(0) elapsed_ms=1501`，并重启 `iptsd@dev-hidraw0.service`（新 PID 997167）。用户于 12:29:34 取消验证框，`pkcheck` 返回 dismissed。**注意**：watchdog 目前只看“BTN_TOUCH 按下且 1.2 秒无事件”，正常的久按/手指停留也会触发同样条件，因此尚不能确定这次是 iptsd/ithc 真卡死，还是 watchdog 误判杀掉了 iptsd；需要按住测试确认。无论哪种原因，都不是 Polkit 弹窗或 wvkbd 进程自身崩溃。随后已恢复 `policy=auto`、桌面模式并 reset faillock，iptsd 当前 active。真实 wvkbd 触控输入仍需重测。
- **12:38 再次复现（非长按测试）**：用户“随便划了一下”后，watchdog 于 12:38:06 再次记录 `BTN_TOUCH 持续为 1 且无新事件 ... events_in_touch=15 elapsed_ms=1501` 并重启 iptsd（新 PID 1012545）。重启后 `IPTSD Virtual Touchscreen` 的 BTN_TOUCH 已恢复 false；但原始 `/dev/input/event9`（Intel Touch Host Controller，仍被 libinput 忽略）在 >1 分钟后仍读到 `BTN_TOUCH=true`。这使“纯粹是 1.2s 长按误判”的可能性下降，指向更深的 `ithc`/固件或内核 raw 输入状态问题；但需确认该 raw 节点在 iptsd 接管后的语义。`iptsd` 当前 active，桌面/auto 配置未变。
- **12:40 轻触即复现**：用户按请求轻触后，watchdog 于 12:40:51 在仅 `events_in_touch=4` 后再次触发（`elapsed_ms=1501`），重启 iptsd 至 PID 1017325；之后虚拟触摸屏 BTN_TOUCH=false，原始 event9 仍为 true。连续三次触发（12:29 / 12:38 / 12:40）已排除“只是偶尔久按”；当前证据更偏向触摸控制器/HID 帧流或固件层停在按下状态。之后用户未再重启桌面/Polkit，iptsd active。
- **PAM faillock 发现**：本轮未输入密码的取消/超时（16:55:23、16:56:06、16:59:13 等）被系统记录为 `polkit-1` 认证失败，三次后触发锁定，提示 `(8 minutes left to unlock)`。这是 polkit 127+ socket helper 的已知上游问题（polkit-org/polkit issue #713，修复 PR #719），不是代理的 PAM 校验逻辑；每次测试后已用 `faillock --user tomdan --reset` 清空，最终 `faillock --user tomdan` 为空。代理端目前尚未绕过；需要时可在第一步输入前不启动 helper。
- 平板模式与 wvkbd：
  - 首次强制 `mode.policy = tablet` 后，运行时镜像切到 `tablet`，弹窗以平板布局出现，但 `wvkbd` 层未出现；现场日志中 `VkbdBridge` 未收到来自密码框的焦点变化事件，说明不能仅依赖 fcitx5 焦点桥。
  - 新增 `vkbd-auth-show` / `vkbd-auth-hide` 与 VkbdBridge `SetAuthVisible(bool)` 后重建并重启服务；复测后 `niri msg --json layers` 同时出现 `papapad-polkit-backdrop`(Top)、`papapad-polkit-dialog`(Overlay) 与 `wvkbd`(Overlay)，主 Shell 日志出现 `VKBD 认证输入请求切换 visible=true`、`wvkbd-mobintl 信号已发送 visible=true`。
  - 超时退出并恢复 `policy = "auto"` 后表单回桌面、wvkbd 被收回/结束，状态恢复 `desktop/theme-light/#EB762A`。真实触摸输入与卡片/键盘的现场视觉避让仍需用户确认。
- **2026-12-26 15:03–15:07 新版部署与真机复测（`target/release/papapad`）**：
  - `systemctl --user restart papapad-polkit-agent.service` 切换至新版（PID `1227283`），成功注册 `session_id=3`；期间无 CSS 解析错误（旧进程于 `14:56:59` 已热重载新版 `style/main.css`）。
  - **`SIGTERM` 优雅注销实测通过**：`15:06:24` 再次执行 `systemctl --user restart`，日志依次出现 `收到 SIGTERM，开始优雅关闭 Polkit 认证代理` → `退出前已注销认证代理 session_id=3` → `Polkit 认证代理后端已退出` → `Polkit 事件通道关闭，界面退出`；新 PID `1231514` 立即重新注册 `session_id=3`。
  - **连续 3 次取消/超时 + 并发队列 2 次取消 = 5 次取消，零 `faillock` 计数**：
    - `15:06:56`–`15:07:10` 连续 3 轮 `pkcheck --action-id org.freedesktop.policykit.exec --allow-user-interaction` 超时终止（id=1/2/3）：弹窗期间 `niri msg --json layers` 均出现 `[('papapad-polkit-backdrop', 'Top'), ('papapad-polkit-dialog', 'Overlay')]`，关闭后均为 `[]`；
    - `15:07:31`–`15:07:35` 并发启动两个不同 action 的 `pkcheck`（`org.freedesktop.policykit.exec` id=4 与 `org.freedesktop.systemd1.manage-units` id=5）：id=4 期间 id=5 排队，id=4 关闭后 `15:07:33` 立即提升显示 id=5（`queued=0`），id=5 终止后两层消失（`after_all: []`）；
    - 测试前后 `faillock --user tomdan` **均为空**（旧版 3 次未输入取消即触发 10 分钟锁定，证明惰性连接 helper 已在真机消除 polkit 128-2 issue #713 误锁）。
  - **Smoke 遮罩全屏覆盖修复与截屏复验**：`15:11` 真机截屏发现 `papapad-polkit-backdrop` 因误设 `window.set_resizable(false)` 而停留在左上角默认 `200×200` 区域（GTK4 忽略了合成器四边锚定下发的全屏 `configure` 尺寸）；移除 `backdrop_window` 的 `set_resizable(false)` 并重建/重启后，`15:12` 复截确认 Smoke 遮罩已 100% 覆盖整块屏幕（含四周边缘与左侧 Dock），`faillock --user tomdan` 仍为空。
  - **平板模式截屏复验（`15:15`）**：临时切至 `policy = "tablet"` 触发 `pkcheck` 后立即恢复 `auto` / `desktop`；`niri msg --json layers` 依次出现 `papapad-polkit-backdrop`(Top / None)、`papapad-polkit-dialog`(Overlay / Exclusive) 与 `wvkbd`(Overlay / None)；截屏确认 Smoke 全屏覆盖（含平板顶栏区域）、卡片靠上锚定（避开顶栏且在 `wvkbd` 上方留出充裕空间，无重叠）、`wvkbd` 位于遮罩之上未被压暗；关闭后 `papapad-polkit-*` 与 `wvkbd` 均已收回，`surface-state.json` 恢复 `desktop`，`faillock --user tomdan` 为空。
  - 注：`15:07:31` 并发切换时 journal 出现 1 条 GTK 上游 runtime check（`gdk_frame_timings_throttling_hint: self->result != GDK_FRAME_PREPARING`），未影响弹窗显示与退出。
- 当前会话已从 `polkit-gnome` 切换为自研代理；以上结果已构成真实 `polkitd` 注册成功 + 弹窗映射 + 优雅注销 + 并发队列 + 零 faillock 误锁的证据。

## 3. 尚未在真机验证（必须按以下清单补）

本记录不把以下项目视为已验证：

1. **弹窗打开且已输入一半密码时切换 `theme.accent` / 亮暗**：已实测打开弹窗时 accent→运行时镜像→代理热替换 provider 的日志链路（见 §2.1）；仍未实测真实输入文本/焦点保持与现场视觉截图；
2. 平板模式 wvkbd 已能弹出/收回且视觉上与卡片不重叠；真实 `wvkbd` 触摸输入第一次尝试被 watchdog 的 iptsd 重启打断，12:38 划动测试再次复现且原始 ithc 节点残留 BTN_TOUCH=true；需进一步确认 iptsd/ithc/固件根因并重测；
3. 重启 niri/重新登录后的服务自启与只保留一个代理的回归；
4. 真实输入密码（正确/错误重试、多身份切换）、弹窗打开中输入中途切换 `theme.accent`/亮暗的现场视觉截图确认（惰性连接防 faillock 误锁、`SIGTERM` 优雅注销与并发队列已于 15:06–15:07 真机复测通过）。

## 4. 其余真机验证步骤（待用户交互/系统权限）

```sh
# 当前设备已完成服务安装、niri 启动项注释与旧 polkit-gnome 停止。
# 1) 查看代理日志
journalctl --user -u papapad-polkit-agent -f

# 2) 在另一终端触发一次需要交互授权的 Polkit 检查（不要用 pkexec，它有内置文本代理）
pkcheck --action-id org.freedesktop.policykit.exec --process $$ --allow-user-interaction

# 3) 其他设备首次部署时执行
#    cargo build --release
#    ./scripts/install-polkit-agent.sh
#    并手动注释 niri config 中的 polkit-gnome 启动项、结束旧 polkit-gnome 进程。
```

逐项确认后，在本文件补充实际日志、截图与结论；未通过项保持未勾选，并记录原因。仓库脚本不会自动修改 niri 配置；本机迁移由主代理手动完成并保留了配置备份。

## 5. 回滚（恢复旧 polkit-gnome）

```sh
systemctl --user disable --now papapad-polkit-agent.service
cp ~/.config/niri/config.kdl.bak-polkit-agent-20261225 ~/.config/niri/config.kdl
niri validate
# 重新登录 niri 会话后旧代理会回归；或当前会话手动启动：
# /usr/lib/polkit-gnome/polkit-gnome-authentication-agent-1 >/tmp/polkit-gnome.log 2>&1 &
```

注意：一次只能有一个会话认证代理；手动启动旧代理前先确认 `papapad-polkit-agent.service` 已停止。

## 6. 已知边界

- 仅支持 `/run/polkit/agent-helper.socket` 的 socket 激活 helper（本机 polkit 128 没有 setuid helper）；启动请求前仅以 `metadata` 检查 socket 存在性而不发起连接，不可用时进入 Fatal 并 fail-closed，不 spawn helper。
- 已实现 `UiEvent::QueueUpdated` 实时刷新当前卡片的排队剩余数、多可用身份 `GtkDropDown` 选择、`details`/PAM 文本清洗截断，以及 `tokio::signal::unix` 捕获 `SIGTERM`/`SIGINT` 优雅注销代理并联动退出 UI。
- 已实现惰性连接 helper（用户提交输入前不连接 socket、失败/异常后不自动重连），从代理侧避免本机 polkit 128-2 将“未回答即取消/超时”误计为 `pam_faillock` 失败；已于 2026-12-26 15:06–15:07 真机连续 5 次取消复测确认 `faillock --user tomdan` 为空。
- `systemd` 用户服务与 niri 的 polkit-gnome 迁移由 `scripts/install-polkit-agent.sh` 和人工步骤完成；本机已完成迁移，备份为 `~/.config/niri/config.kdl.bak-polkit-agent-20261225`。

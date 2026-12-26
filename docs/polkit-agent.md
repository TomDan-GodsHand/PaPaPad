# PaPaPad 自研系统认证代理（Polkit Agent）设计

> 状态：**已实现（本地编译/单测/冒烟通过；真机集成验收待执行）**
>
> 关联文档：[系统底层与运行时底座](system-foundation.md) · [组件架构](component-architecture.md) · [界面规范](ui-spec.md)

## 1. 目标与边界

用 PaPaPad 自带的 **GTK4 Polkit 认证代理**替换 `polkit-gnome-authentication-agent-1`，负责“系统需要管理员/用户身份认证时弹窗、收集密码并交给系统验证”。外观沿用 PaPaPad 的 Fluent 2、亮暗主题、桌面/平板双态与触控尺寸。

**这不是重写 Polkit 或 PAM**：

- 授权策略、动作定义、会话/临时授权仍由系统 `polkitd` 决定；
- 密码校验仍由系统 PAM 完成；
- 我们只实现 **认证代理协议 + 界面 + 与 PAM helper 的会话**；
- 认证代理进程**永远以当前用户权限运行**，自身不需要 root、setuid 或 capabilities。

成功标准：装好以后，任何需要 Polkit 交互授权的操作都会弹出 PaPaPad 风格的验证框；正确密码可完成授权，错误密码可重试，取消会正确结束请求，平板模式可输入，系统日志里不会出现密码。

### 非目标（第一版不做）

- 不修改 `/etc/polkit-1/rules.d`、不提供“永久允许”按钮（临时/永久授权由 Polkit 的 action 策略决定）；
- 不替代 `pkexec` 的内置文本代理，也不做终端里的 `sudo` 密码框；
- 不保存、记住或同步密码；
- 不支持指纹/OTP 等专用 PAM 交互界面以外的花活（PAM 文本提示会如实显示，由系统 PAM 模块驱动）；
- 不处理跨用户、跨会话的认证请求。

## 2. 结论摘要

| 决策 | 结论 |
|---|---|
| 进程形态 | 独立进程，复用主二进制：`papapad --polkit-agent` |
| 启动方式 | `systemd --user` 服务 `papapad-polkit-agent.service`（自动重启；沿用 `papapad.service` 的会话环境包装思路） |
| 认证后端 | 只连接 polkit 128 的 socket 激活 helper `/run/polkit/agent-helper.socket`；不自行 spawn helper |
| 界面 | 全屏 Smoke 遮罩 + Fluent 2 **Acrylic** 卡片（宽 400px、卡片 12px 圆角；桌面居中 / 平板靠上；强调色跟随 `theme.accent`），见 [§6 设计稿](#6-界面与交互) |
| 平板输入 | 密码框显式请求 `VkbdBridge` 显示 `wvkbd`（主 Shell 控制 socket：`vkbd-auth-show` / `vkbd-auth-hide`），不依赖 `fcitx5` 焦点桥；遵循 `auto_popup_in_tablet`，关闭时自动收回 |
| 双态/主题同步 | 主 Shell 原子发布运行时镜像文件，代理进程监听其父目录；文件缺失时回退读 `config.toml` |
| 密码处理 | `GtkPasswordEntry`，不落日志、不进环境变量/命令行、不写剪贴板；交给 helper 后立即清空并尽量清零内存 |

## 3. 已确认的系统事实（设计前提）

### 3.1 D-Bus 接口

- 系统总线 `org.freedesktop.PolicyKit1`，对象 `/org/freedesktop/PolicyKit1/Authority`。
- 代理向 Authority 调用：

```
RegisterAuthenticationAgent(IN Subject subject, IN String locale, IN String object_path)
UnregisterAuthenticationAgent(IN Subject subject, IN String object_path)
```

- 代理在系统总线上导出对象，实现 `org.freedesktop.PolicyKit1.AuthenticationAgent`：

```
BeginAuthentication(IN s action_id, IN s message, IN s icon_name,
                    IN a{ss} details, IN s cookie,
                    IN a(sa{sv}) identities)
CancelAuthentication(IN s cookie)
```

- `BeginAuthentication` 的 D-Bus 调用**必须等认证结束（成功、失败或取消）后才返回**；成功时返回空，用户取消时返回 `org.freedesktop.PolicyKit1.Error.Cancelled`。
- 认证成功由 helper 自己向 polkitd 调用 `AuthenticationAgentResponse*`（带 cookie 与被认证身份），**代理不能伪造这个响应**；代理只需等待 helper 输出 `SUCCESS` 后结束 `BeginAuthentication`。
- `polkitd` 会调用 `CancelAuthentication(cookie)` 撤回请求（如调用方退出或超时）。代理必须同时支持“用户主动取消”和“polkitd 取消”。
- Arch Linux `polkit 128-2` 的 D-Bus 策略只允许 `polkitd` 用户向 AuthenticationAgent 接口发消息；代理仍应做防御性校验：**调用者唯一总线名必须等于当前 `org.freedesktop.PolicyKit1` 的 owner**，否则拒绝。
- Subject / Identity 均采用 `(sa{sv})` 结构；`unix-user` 身份的 key 为 `uid`（`u32`）。

### 3.2 注册主体与“显示会话”回退（关键约束）

`polkitd` 在注册代理时要求 **`session_for_caller == subject`**，否则会报 `Passed session and the session the caller is in differs. They must be equal for now.` 或 `Cannot determine session the caller is in`。

当前设备上 niri 本身由 `niri.service`（systemd --user）启动（`/usr/lib/systemd/user/niri.service` 的 `ExecStart=niri --session` + `niri.service.d` 覆盖），其启动的子进程（包括旧 `polkit-gnome`）和 `papapad.service` 都不在独立 login session 内：

- 对它们调用 logind `GetSessionByPID` 会得到“无已知会话”；不能以此判断失败并退出；
- polkit 的 systemd session monitor 在 `sd_pid_get_session()` 失败后，会经 `sd_pid_get_owner_uid()` → `sd_uid_get_display()` 回退到该用户的**显示会话（display session）**；
- 代理应查询当前用户显示会话（等价于 `sd_uid_get_display`，如 logind `User.Display`/`Manager.ListSessions` 中活跃的 wayland 会话），用其 id 注册 `unix-session` subject；若显示会话尚未就绪则定时重试；
- 该回退是 polkit 对“user bus / systemd --user 服务”场景的既有行为，因此代理可以由 `systemd --user` 服务承载；**不要**再把“必须在 niri 的 cgroup 内”当成前提。

副作用：当用户有多个会话（TTY、SSH、图形）时，`sd_uid_get_display` 选出的 display session 可能变化；代理注册的 subject 应跟随该值并在显示会话变化时重新注册。

### 3.3 PAM helper 会话协议（polkit 128 观察结果）

- 目标机 `polkit 128-2` 的 helper 为 `/usr/lib/polkit-1/polkit-agent-helper-1`，由 `polkit-agent-helper.socket` 套接字激活；该文件为 `0755` 且**没有 setuid 位**，systemd 单元也不允许 agent 直接以 root 运行它。
- 因此第一版**只支持 socket 激活路径**：连接 `/run/polkit/agent-helper.socket`（本机 `0666`），之后先写 `用户名\n`，再写 `cookie\n`。socket 不存在或连接失败时不做 spawn 回退，直接判为“系统认证服务不可用”。
- helper 的 stdout 是逐行协议，文本经过 `g_strescape()` 转义，代理需按 `g_strcompress()` 语义反转义：

```
PAM_PROMPT_ECHO_OFF <text>   隐藏输入提示（密码）
PAM_PROMPT_ECHO_ON <text>    可见输入提示（如用户名）
PAM_ERROR_MSG <text>         错误信息
PAM_TEXT_INFO <text>         普通提示
SUCCESS                      认证已成功，helper 已通知 polkitd
FAILURE                      本次认证失败
```

- 代理把用户输入作为一行写回 helper（自动补 `\n`）。
- 认证失败（`FAILURE`）后，界面可以提示错误并允许重试；重试通过**重新建立一次 helper 会话**完成，同时保持同一个 `BeginAuthentication` 调用未返回（与 GNOME Shell 的“密码错误，请重试”行为一致）。
- 取消时关闭 socket 连接；socket 激活的 helper 无法由代理 kill，这是上游已知行为（关闭连接后 helper 的读端会 EOF），不伪造密码响应、不向 PAM 注入假输入。

## 4. 进程与模块边界

### 4.1 启动方式

- `main.rs` 在加载主 Shell 之前识别 `--polkit-agent`，走独立的 `ui::polkit_agent::run()`，不启动 Shell 的其余后台引擎。
- 新增 `scripts/papapad-polkit-agent.sh`：设置 `XDG_RUNTIME_DIR`、`DBUS_SESSION_BUS_ADDRESS`、`WAYLAND_DISPLAY`/`NIRI_SOCKET`（沿用 `papapad-service.sh` 的探测逻辑），`umask 077`、`ulimit -c 0`，`exec ./target/release/papapad --polkit-agent`。
- 新增 `config/papapad-polkit-agent.service`（用户服务，`Restart=always`，`PartOf=niri.service`，`After=`/`WantedBy=graphical-session.target`），stdout/stderr 交给 journald。这样认证代理与 `papapad.service` 一样可以自动重启。
- 代理使用独立的 `GtkApplication` ID（例如 `io.github.tomdan.papapad.polkit`，`NON_UNIQUE`），启动时清洗 `--polkit-agent` 参数并调用 `run_with_args`；**不能复用主 Shell 的 `APP_ID`**，否则主 Shell 已运行时该进程无法成为 primary，参数也可能被 GtkApplication 当作未知选项。
- 在设备的 `~/.config/niri/config.kdl` 中删除/注释原有的 `polkit-gnome-authentication-agent-1` 启动项，不要让两个认证代理并存。**只保证不启动 polkit-gnome，不强制卸载其软件包。**
- 开发/应急时也可从 niri 会话内手动运行该脚本；日常由 systemd 用户服务承载。

### 4.2 模块划分

| 位置 | 职责 |
|---|---|
| `src/main.rs` | 增加 `--polkit-agent` 分派 |
| `src/backend/polkit.rs`（新） | tokio 侧：系统总线注册/重注册、`BeginAuthentication`/`CancelAuthentication` 对象、请求队列、helper 会话、凭据清零、与 UI 的通道 |
| `src/ui/polkit_agent.rs`（新） | GTK 主线程：Layer Shell 窗口、Fluent 卡片、密码输入、按钮/快捷键、状态渲染、主题/双态切换 |
| `src/core/runtime_state.rs`（新） | 主 Shell 原子发布 `form_factor / theme_class / material_class / accent`；代理进程读取并监听 |
| `src/core/theme.rs` | 复用 `build_accent_css` / `resolve_theme_class`；代理的 main.css 加载与热重载在 UI 内自行实现（本文件未改） |
| `style/main.css` | 新增 `.polkit-*` 组件样式，全部使用现有/new CSS Token，不在 Rust 中写颜色/圆角 |
| `src/ui/metrics.rs` | 如需 CSS 无法表达的布局间距，新增命名常量并按双态取值 |
| `scripts/papapad-polkit-agent.sh`（新） | 用户服务入口脚本（会话环境探测，exec 代理进程） |
| `config/papapad-polkit-agent.service`（新） | `systemd --user` 服务，自动重启认证代理 |
| `scripts/gen-polkit-agent-mockups.py`（新） | 本次界面设计稿的 SVG/PNG 生成脚本 |
| `docs/acceptance/polkit-agent.md`（实现后） | 真机验证记录与截图 |

### 4.3 线程模型（遵守 GTK4 / tokio 隔离）

- 代理进程主线程运行 GTK 主循环；在启动时创建独立 tokio 运行时线程负责系统总线、helper 读写与请求队列。
- tokio → GTK：`UiEvent`（请求展示、PAM 提示、错误、忙碌状态、关闭、队列数量）；
- GTK → tokio：`UiAction`（提交输入、取消、关闭）；
- 密码只通过 `UiAction` 单向通道传递，类型不实现 `Debug`，不放日志；helper 写完后立即释放并尽量清零。
- 不在 GTK 回调里做任何 D-Bus/进程/文件阻塞操作；不在 tokio 线程里直接碰 GTK 控件。
- **并发与取消**：每个 `BeginAuthentication` 由独立 task 持有自己的状态与 helper 会话，等待认证期间不得持有全局 `&mut self`/互斥锁；`CancelAuthentication` 必须能在该请求挂起时立即进入并中断 helper 读取/等待，避免 zbus 对象被单个 await 锁死。

## 5. 注册、请求与取消

### 5.1 注册与重注册

1. 连接系统总线，查询当前用户的**显示会话**（`User.Display` / 等价 `sd_uid_get_display`）；若无显示会话，记录原因并退避重试，**不要**因 `GetSessionByPID` 失败而退出。
2. 在系统总线上导出对象路径 `/io/github/tomdan/PaPaPad/PolkitAgent`，实现 `AuthenticationAgent`。
3. 调用 `RegisterAuthenticationAgent(subject, locale, object_path)`；`locale` 取 `LC_ALL/LC_MESSAGES/LANG`，缺省 `en_US.UTF-8`。
4. 注册失败（包括“已有代理已注册”）不崩溃，定时重试；日志写清原因。
5. 监听 `org.freedesktop.PolicyKit1` 的 `NameOwnerChanged`：`polkitd` 重启或重新出现时重新注册；显示会话变化时（logind 会话信号/定时复核）也重新注册到新的 subject。
6. 收到 SIGTERM/退出时尽力 `UnregisterAuthenticationAgent` 并取消所有挂起请求；连接断开时 polkitd 也会清理注册。

### 5.2 请求数据结构与校验

每个 `BeginAuthentication` 转成内部请求：`cookie`、`action_id`、`message`、`icon_name`、`details`、`identities`、调用者标识、取消信号、完成应答通道。

- 只接受并展示 `unix-user` 身份；用 `uid` 查 `/etc/passwd` 得到用户名。无可用身份 → 直接拒绝（fail-closed）。
- 多个可用身份时提供选择器，默认当前用户（若在其中），否则第一个；只有一个时直接显示固定用户。
- `details` 中所有以 `polkit.` 开头的保留键**不得显示给用户**；其余键值可在“详情”里以纯文本展示并截断。
- 文本一律按纯文本渲染（不解析 markup、不执行命令、不写 HTML）。
- 重复/未知 cookie：拒绝并返回错误，不影响当前活跃请求。

### 5.3 队列与状态机

同一时刻只显示一个验证卡片；其余请求按 FIFO 排队（上限保护，超限返回错误），当前请求完成/取消后自动展示下一个。

```
Idle
  └─ BeginAuthentication ─▶ Queued ─▶ Prompting（等待 PAM 提示/用户输入）
                                  │
                                  ├─ 用户提交 ─▶ Verifying（等待 helper）
                                  │                  ├─ 新的 PAM 提示/信息 ─▶ Prompting
                                  │                  ├─ SUCCESS ─▶ 短暂成功态 ─▶ Idle
                                  │                  └─ FAILURE ─▶ Error（可重试）─▶ Prompting
                                  ├─ 用户取消/Esc ─▶ Cancelled ─▶ Idle
                                  └─ CancelAuthentication ─▶ Cancelled ─▶ Idle
```

- 用户取消或 polkitd 取消：关闭 helper、清空密码框，`BeginAuthentication` 返回 `Error.Cancelled`；队列中的请求被取消则直接从队列移除并返回取消。
- 密码错误：保持 `BeginAuthentication` 挂起，显示错误文案，允许再次提交（每次提交重建 helper socket 会话）；不自动重试。
- helper 不可用/启动失败/异常 EOF：不挂死，显示错误并允许关闭；最终返回 `Error.Failed`（不是放行）。
- 不设置很短的“认证超时”：PAM 可能有多步交互或较长等待；只跟随用户取消与 polkitd 的取消。
- 当前 polkit helper 的 systemd 单元带 `PrivateDevices=yes`/`ProtectHome=yes` 等沙箱限制；指纹、FIDO 等依赖设备的 PAM 模块可能无法工作。本代理不额外承诺这些认证方式，只如实呈现 PAM 的提示/错误。
- 不提供“记住选择/永久允许”；成功后由 polkitd 按 action 策略决定是否缓存授权。

## 6. 界面与交互

### 6.0 界面设计稿

桌面亮色、桌面暗色、平板亮色（密码错误重试 + wvkbd）三张高保真稿见下方；静态快照按当前配置 `theme.accent = #EB762A` 生成，**运行时强调色是动态的，切换后不重启代理、已打开的弹窗即时重绘**（见 [§6.3](#63-主题强调色accent的应用)）。SVG 源文件与 PNG 位于 `docs/mockups/`，可由 `scripts/gen-polkit-agent-mockups.py` 重新生成（`--accent #0078D4` 可换主题色）。

![Polkit 验证框 · 桌面亮色](mockups/13-polkit-agent-desktop-light.png)

![Polkit 验证框 · 桌面暗色](mockups/14-polkit-agent-desktop-dark.png)

![Polkit 验证框 · 平板亮色 + wvkbd](mockups/15-polkit-agent-tablet-light.png)

主题强调色变体（同一组件仅切换 `theme.accent`）：

![主题强调色 5 组预设 · 亮/暗](mockups/16-polkit-agent-accent-variants.png)

运行时动态预览（可点击 HTML 原型，直接切换 accent / 亮暗）：[polkit-agent-prototype.html](mockups/polkit-agent-prototype.html)

![运行时原型 · 亮色 + #EB762A（右上角切换 accent/亮暗）](mockups/17-polkit-agent-prototype.png)

设计要点：

- 卡片主体：盾牌徽章 + “PaPaPad 系统验证”小字 + Polkit 本地化标题 + 账户行 + 密码框 + 安全提示 + 详情入口 + 取消/验证；
- **按 `docs/ui-spec.md` 的圆角/控件规范**：模态宽 `400px`，卡片大对话框 `12px` 圆角；账户行/徽章 `8px`；输入框/按钮 `4px`；主按钮为 Accent 实心按钮，输入框获焦时只在底边显示 `2px` Accent 焦点线；不引入液态玻璃；
- **背景用 Smoke 遮罩，前景卡片用 Acrylic 亚克力**（半透明 + 背景模糊，不是不透明 Card）；
- 强调色全部来自 `theme.accent` 生成的 token（详见 [§6.3](#63-主题强调色accent的应用)）；错误文案用 semantic-critical，不占用强调色；
- 平板稿展示错误重试态与 wvkbd 布局；wvkbd 的实际控件与高度由 `wvkbd-mobintl` 决定，设计稿只示意占位。

### 6.1 窗口与材质

- 采用**两个 Layer Shell surface**，让遮罩永远不盖住 wvkbd：
  - `papapad-polkit-backdrop`：全屏 Smoke 遮罩，放 `Layer::Top`（位于 `wvkbd` 的 `Layer::Overlay` 之下），`KeyboardMode::None`，只负责压暗与拦住遮罩点击；不因点击遮罩而取消。
  - `papapad-polkit-dialog`：只包住卡片的紧凑窗口，放 `Layer::Overlay`，`KeyboardMode::Exclusive`（隐藏时 `None`）；桌面上居中，平板靠上锚定，窗口高度只到卡片底部，因此与屏幕底部键盘区不重叠。两张 surface 使用独立 namespace，并同时挂 `.mode-*` / `.theme-*` / 材质类。
- 代理窗口不映射时两个 surface 都保持隐藏；显示顺序为先 backdrop 后 dialog。同层内顶栏/Dock（也属 Top 层）与遮罩的相对顺序由合成器决定，不依赖它保证安全，只保证可读性。
- 没有 layer-shell 的会话退化为单个普通居中窗口 + 遮罩，不崩溃。
- 全屏 **Smoke** 遮罩：亮色 `rgba(0, 0, 0, 0.30)`、暗色 `rgba(0, 0, 0, 0.50)`，在 `style/main.css` 新增 `@define-color papapad_smoke_light/dark` token 统一引用；
- **Acrylic** 卡片：复用现有 `@papapad_f2_acrylic_light`（`rgba(249, 249, 249, 0.85)`）/`@papapad_f2_acrylic_dark`（`rgba(44, 44, 44, 0.82)`）+ `backdrop-filter: blur(24px)`，白边/顶部高光与柔和阴影（视口内 `Gtk 4.24` 通过 `ext-background-effect-v1` 由合成器完成真实模糊；`blur(24px)` 为语义/回退参数，niri 关闭 blur 或合成器不支持时自动退化为半透明底板）。**带 `backdrop-filter` 的节点其祖先不得设置 `opacity < 1`**，否则模糊不生效；不要把它放进淡入淡出的 `opacity` 容器。`theme.material`（Mica/LiquidGlass）只影响主窗口等常驻表面，本瞬态弹窗固定 Acrylic；
- 内层账户行、输入框、取消按钮使用半透明白层（暗色为低透明度白层），延续 Acrylic 的通透感；主按钮强调色保持不透明以保证可读性；
- 所有颜色/圆角/字体/可 CSS 化尺寸进 `style/main.css`；GTK 布局间距进 `src/ui/metrics.rs`。圆角遵循 `4 / 8 / 12` 阶梯：输入框/按钮 `4px`、账户行/图标徽章 `8px`、大对话框 `12px`；`管理员` 胶囊为 `999px`。
- 模态宽度 `400px`（遵循 `ui-spec` 的居中模态规范）；按钮/输入框高度 ≥ `44px`（平板最小触控热区）。

### 6.2 卡片内容（自上而下）

1. 图标徽章：优先 Polkit 传入的 `icon_name`，无则 `dialog-password-symbolic`/盾牌；旁边是“PaPaPad 系统验证”小字；
2. 标题：Polkit 的 `message`（已按注册 locale 本地化），空则用“此操作需要验证您的身份”；下方是“输入账户密码以确认此项系统操作”的副标题；
3. 身份行：头像首字母/用户图标 + 用户名 + 账户说明 + “管理员”标签（按用户是否属管理员组计算，非管理员显示“本机账户”）；
4. “密码”标签 + `GtkPasswordEntry`（默认隐藏，提供 Fluent 风格的显示/隐藏眼睛图标）；沿用 `control-fill` token，4px 圆角；获得焦点时底部显示 2px Accent 焦点线（不是整圈蓝框）；PAM 的提示文本显示在输入框标签/上方，`PAM_PROMPT_ECHO_ON` 用可见输入框；
5. 错误/信息区：`PAM_ERROR_MSG`、`FAILURE` 后的“密码不正确，请重试。”、队列剩余数（“还有 N 个验证请求”）；
6. 安全提示：“密码仅用于本次系统授权，不会被保存。”；
7. 可展开“详情”：操作标识 `action_id` + 非 `polkit.*` 的 details，均纯文本；
8. 操作区：左侧“取消”（Standard/描边，control-fill），右侧主按钮“验证”（Accent 实心填充，文字色取 `papapad_accent_fg_*` 对比色）；4px 圆角；提交中显示“正在验证…”并禁用输入；成功后短暂停留再关闭。

### 6.3 主题强调色（accent）的应用

- 来源唯一：`config.theme.accent`（已在运行时镜像 `surface-state.json` 中同步）。Shell 现有 `build_accent_css()` 负责生成 `papapad_accent_light` / `papapad_accent_dark` / `papapad_accent_fg_*` / `papapad_accent_soft_*` 等 token；代理进程直接复用，**不在 Rust 或新 CSS 中写死 `#0078D4` / `#EB762A` 等值**。
- 应用范围（与设计稿一致）：
  - 主按钮“验证”：填充 `papapad_accent_light/dark`，前景 `papapad_accent_fg_light/dark`；
  - 密码输入框：获焦时底部 `2px` 强调色焦点线；
  - 盾牌徽章：盾牌 `accent`，徽章底为 `papapad_accent_soft_*`；
  - 账户头像：`accent` 填充；`管理员` 标签：`papapad_accent_soft_*` 底 + `accent` 文字；
  - “PaPaPad 系统验证”小字与“查看详情”文字链接：`accent`；
  - 平板 wvkbd 的 Enter 键示意取 accent（真实 wvkbd 配色若不可控，不强行改）。
- 错误/危险信息使用 `semantic-critical`（亮 `#C42B1C` / 暗 `#FF99A4`），不混用 accent；取消按钮、副标题、安全提示保持中性色。
- 亮/暗区分沿用现有算法：亮色直接用配置值；暗色由 `build_accent_css()` 提亮（如 `#EB762A` → `#F5A470`），并据亮度计算按钮前景色。当前 Mockup 生成脚本复现了同一算法；[16 号变体板](mockups/16-polkit-agent-accent-variants.png) 展示 Fluent 蓝/暖橙/翡翠绿/暮光紫/玫瑰粉在亮暗两态的应用。

#### 6.3.1 运行时动态更新（必须实现）

强调色不是设计稿里的固定值：用户改 `theme.accent` 后，**无需重启代理或重新打开弹窗**，所有强调元素立刻换色。

```mermaid
flowchart LR
    A["设置页 / 配置写入 theme.accent"] --> B["主 Shell：ConfigUpdated / AccentColorChanged"]
    B --> C["原子写 surface-state.json（含 accent 原值）"]
    C --> D["代理 notify 监听父目录"]
    D --> E["build_accent_css(accent) 生成亮/暗两套 token"]
    E --> F["gtk::CssProvider 热替换（新 provider 安装成功后才移除旧 provider）"]
    F --> G["已打开的 Polkit 弹窗即时重绘"]
```

- 主题色变更只更新**样式 provider**，不重建窗口/控件；正在输入的密码、焦点、PAM 提示、队列状态全部保持不变。
- 一次设置变更只重建一次 provider；连续快速调节（例如拖动颜色选择器）做合并/防抖，避免无意义的全量重排。
- 亮/暗主题切换不会重启代理：`.theme-light` / `.theme-dark` 根容器类更新，两套 Accent token 同时由 `build_accent_css()` 提供，因此两态都能跟随同一个 accent。
- 新 accent 无效时回退 Fluent 蓝（与现有 `build_accent_css()` 一致）；新 CSS 解析失败时保留上一版 provider，不影响当前认证流程。
- 代理启动时若 `surface-state.json` 还不存在，先读 `config.toml` 的 `theme.accent`；文件出现后立即接管，随后每次变化都热更新。
- 设计稿里的 `#EB762A` 只是当前配置的快照；同一套 CSS 可以驱动任意 `theme.accent`（[16 号变体板](mockups/16-polkit-agent-accent-variants.png)）。

### 6.4 键盘、焦点与无障碍

- 请求到达时自动聚焦密码框；桌面端不弹虚拟键盘。
- `Enter`：提交当前输入（输入框内）；`Esc`：取消当前请求；按钮支持键盘焦点遍历；窗口关闭请求等同取消。
- 成功后短暂停留（约 250–400ms）再关闭，避免闪现；此时禁用输入。
- 所有控件有可读的 accessible name/description；错误用文字 + 颜色双通道提示；聚焦环清晰。
- 输入不写入 shell history / 命令行 / 环境变量；不提供“复制密码”。

### 6.5 平板软键盘（实现与真机验证）

- 真机实测中，`GtkPasswordEntry` 获焦后 `VkbdBridge` 未收到来自 `papapad-fcitx-bridge` 的焦点变化事件，wvkbd 不会自动弹出，因此不能仅依赖现有自动链路。实现采用**显式控制通道**：代理在平板 + 输入阶段（`Prompting/Busy`）且请求活跃时，经主 Shell 控制 socket 发送 `vkbd-auth-show`；隐藏/成功/Fatal/非平板发送 `vkbd-auth-hide`。
- `VkbdBridge` 增加 `SetAuthVisible(bool)`：只在 `Tablet` 且 `auto_popup_in_tablet = true` 时强制显示 `wvkbd`，离开 Tablet 或 `auto_popup` 关闭时自动收回；代理进程仍不自行启动第二个 `wvkbd`，其他应用的焦点桥链路保持不变。
- 平板模式下卡片靠上锚定，dialog surface 只包住卡片，不覆盖底部键盘区；backdrop 在 Top 层，wvkbd 在 Overlay 层，理论上不会被遮罩盖住、也不会与卡片重叠（见上）。数字/字母输入均交给 wvkbd。
- 若 `[vkbd] auto_popup_in_tablet = false`，遵循配置不自动弹键盘（用户可用 Type Cover）。
- 真机验证：强制 `mode.policy = tablet` 后打开验证框，`niri msg --json layers` 出现 `papapad-polkit-backdrop`（Top）、`papapad-polkit-dialog`（Overlay）与 `wvkbd`（Overlay）；验证超时后 `wvkbd` 随表单回桌面而收回。真实触摸输入仍需用户现场确认。
- 桌面模式绝不自动弹 wvkbd。

## 7. 主题、双态与跨进程同步

独立的代理进程拿不到 Shell 的 `AppEvent`，因此新增只读运行时镜像：

- 路径：`$XDG_RUNTIME_DIR/papapad/surface-state.json`（目录 0700，原子写：同目录临时文件 + rename）；
- 内容：`{"version":1,"form_factor":"desktop|tablet","theme_class":"theme-light|theme-dark","material_class":"...","accent":"#RRGGBB"}`；
- **唯一写入者**：主 Shell 的 UI 镜像层（TopBar）在初始化及 `FormFactorChanged`/`ThemeChanged`/`SurfaceMaterialChanged`/`AccentColorChanged`/`ConfigUpdated` 后写入；`FormFactorEngine` 仍是双态的唯一事实源；
- **读取者**：代理进程启动时读一次，并用 `notify` 监听**父目录**（原子 rename 后文件句柄会变化，监听单个文件不可靠）；缺失/损坏时回退到 `config.toml` 的 `mode.policy`（强制档用其值，否则默认桌面）与 `resolve_theme_class(theme.scheme)`（Auto 走 GTK 的暗色偏好，不自造“当前时段”逻辑）。拿到运行时文件后以它为准；`accent` 保持配置原值，代理热替换 CSS provider（见 [§6.3.1](#631-运行时动态更新必须实现)），不重启、不重建控件；
- 样式文件仍为 `style/main.css`；代理进程自建 provider 并监听文件变化，解析失败保留上一版（与主 Shell 一致）；
- 强调色通过现有 `build_accent_css` 生成 provider，不在 Rust 里硬编码颜色。

## 8. 安全边界与威胁模型

| 风险 | 处理 |
|---|---|
| 普通应用伪造调用代理 D-Bus 接口 | 系统总线策略限制 + 方法内校验 sender 唯一名 == polkitd 当前 owner；否则拒绝并记录 |
| 其他 Wayland 客户端用同层 surface 伪造/遮挡验证框 | Overlay 层 + 独占键盘 + 遮罩 + 固定 namespace；仍无法完全阻止同层客户端叠放，列为残余风险；界面固定显示 PaPaPad 身份验证样式 |
| 密码泄露到日志/环境/命令行 | 只写 helper socket；不记日志、不进 argv/env、不写剪贴板；通道类型禁止 Debug；用后清空并尽量 `zeroize`；启动时显式禁 core dump；日志目录 0700/日志文件 0600 或交给 journald |
| 替换 helper / PATH 劫持 | 连接固定 socket 路径 `/run/polkit/agent-helper.socket`，不通过 shell、不从环境读取 helper 路径，也不自行 spawn helper；socket 不可用即失败关闭 |
| 代理被攻破后窃取密码 | 代理以用户权限运行、代码面尽量小、与主 Shell 进程隔离；这是所有桌面代理的固有边界 |
| 认证绕过 | 代理不调用 `AuthenticationAgentResponse*`、不伪造成功；只认 helper 的 `SUCCESS`；失败/错误一律拒绝 |
| PAM 提示注入/异常文本 | 纯文本、截断、不解析标记；输入按单行处理，拒绝含换行的输入 |
| 重试暴力破解 | 依赖 PAM/faillock 的策略；代理不绕过、不延迟限制之外的额外逻辑 |
| 锁屏期间弹窗 | 由 ext-session-lock 合成器层序自然屏蔽/延迟；不主动在锁屏上抢占；极端情况下解锁后可能出现挂起请求，列为后续加固项（观察 `LockedHint`） |
| 其它用户会话 | 只注册当前用户的显示会话 `unix-session` subject，不接受跨会话请求 |

辅助 helper 仍会自行完成 PAM 认证并向 polkitd 回传结果；我们不实现、不接触 PAM 密码库，也不调用 `pkexec` 做认证。

## 9. 降级与故障矩阵

| 场景 | 行为 |
|---|---|
| polkitd 未启动/重启 | 定时重试 + `NameOwnerChanged` 重注册；不 panic、不影响日志外功能 |
| 无独立 login session（systemd --user 服务场景） | 按 [§3.2](#32-注册主体与显示会话回退关键约束) 取用户显示会话注册；显示会话未就绪时退避重试，不退出 |
| 已有其它认证代理注册 | 注册失败后定时重试；文档要求移走 polkit-gnome；不篡改其它代理 |
| `/run/polkit/agent-helper.socket` 不存在/连接失败 | 不 spawn helper；卡片显示“系统认证服务不可用”，请求失败关闭 |
| helper 中途退出/协议行无法识别 | 当前认证失败，卡片显示错误，可重试或取消；不挂死 |
| 用户取消 / polkitd 取消 | 关闭 helper、清缓冲、返回 `Error.Cancelled` |
| 主题/状态文件缺失或损坏 | 回退 config + 默认桌面；日志警告，不崩溃 |
| CSS 解析失败 | 保留上一版样式（复用现有回滚策略） |
| layer-shell 不可用 | 退化为单个普通居中窗口 + 遮罩；没有显示服务器则退出重试 |
| wvkbd 未弹出/被遮挡 | 已通过显式 `vkbd-auth-show/hide` 控制修复；若不弹出，检查 `auto_popup_in_tablet`、平板形态与主 Shell 控制 socket |

## 10. 测试与验收

### 单元测试（`cargo test`）

- helper 协议解析：四类 PAM 行、`g_strcompress` 转义（`\n`、`\t`、八进制等）、SUCCESS/FAILURE、未知行、EOF；
- 输入写入：补换行、拒绝内嵌换行、密码不出现在错误信息/Debug 输出中；
- 身份提取：`unix-user` uid → 用户名、多身份排序/默认选择、无身份拒绝；
- `details` 过滤：以 `polkit.` 开头键不进入 UI 数据；
- 队列状态机：单活动请求、FIFO、取消排队项、重复 cookie、polkitd 取消活动项；
- 并发/取消：`BeginAuthentication` 挂起期间 `CancelAuthentication` 能立即到达并打断等待；等待中不持全局锁；
- 显示会话解析：`GetSessionByPID` 失败时回退到用户显示会话；显示会话变化时重新注册；
- GtkApplication 独立 ID 与 `--polkit-agent` 参数清洗（不复用主 Shell 的 `APP_ID`）；
- 运行时镜像文件：原子写/损坏回退；
- 动态主题：`build_accent_css` 在亮/暗 token 上正确派生；accent 变化时仅热替换 CSS provider（先装新、成功后移除旧）；新 CSS 解析失败保留旧 provider；切换过程中不重建控件、不清空输入/焦点；连续快速变化可合并。
- 主题类解析与 accent CSS 生成复用。

### 真机 Spike 与验收（Surface Pro 7+ / niri）

1. 在 niri 会话内的终端用 `pkcheck --action-id org.freedesktop.policykit.exec --process $$ --allow-user-interaction` 触发（不要用 `pkexec`，它会用自己的文本代理）；
2. 正确密码 → 请求成功，认证框关闭；
3. 错误密码 → 显示错误，可重试；
4. 取消（按钮/Esc）→ 调用方得到取消/失败，不授权；
5. 并发两个 `pkcheck` → 单卡片队列依次处理；
6. `systemctl restart polkit` → 自动重新注册，下一次请求仍弹出；
7. `polkit-gnome` 不运行（`pgrep -af polkit` 确认）时链路完全可用；
8. 以 `systemd --user` 服务运行时（进程无独立 login session）仍能注册/收到请求，证明显示会话回退路径可用；
9. 桌面/平板、亮/暗切换与 CSS 热重载均正确；平板聚焦密码框时 wvkbd 弹出、可输入、且不被遮罩或卡片遮挡；
10. **弹窗已打开且输入了一半密码时**，在设置里改 `theme.accent`：主按钮、焦点底线、徽章、头像/管理员标签与链接立即换色，输入框内容、焦点和 PAM 状态不变；改亮/暗同理；代理进程未重启；
11. 检查 journalctl（或运行时日志）不含密码；
12. `cargo check` / `cargo test` 通过，功能提交附带 `docs/acceptance/polkit-agent.md` 与截图。

**通过标准**：第 1–11 项全部通过；`cargo check` / `cargo test` 通过；卸载/停用 polkit-gnome 后没有任何授权功能回退。

## 11. 落地阶段与改动清单

- **A. 协议 Spike（先做，最快验证）**：`--polkit-agent` 骨架 + 显示会话注册 + socket helper + 最小 GTK 窗口，用 `pkcheck` 跑通成功/失败/取消；重点验证 systemd --user 进程中 `GetSessionByPID` 失败后的显示会话回退、polkit 128 helper socket、独立 GtkApplication ID。
- **B. 认证逻辑完善**：队列、重试、polkitd 取消、重注册、降级、密码内存清理。
- **C. 界面与双态**：Fluent 2 卡片、Focused 状态、主题/双态镜像、**动态 accent provider 热更新**、CSS 热重载、无障碍、平板布局。
- **D. 集成与验收**：wvkbd Spike、移走 polkit-gnome、启动脚本、真机验收记录；更新 `component-architecture.md`（新增组件）、`system-foundation.md`（替换 polkit-gnome 描述）、`ui-spec.md`（组件规范）。

### 实际改动

- 新增：`src/backend/polkit.rs`、`src/ui/polkit_agent.rs`、`src/core/runtime_state.rs`、`scripts/papapad-polkit-agent.sh`、`scripts/install-polkit-agent.sh`、`config/papapad-polkit-agent.service`、`scripts/gen-polkit-agent-mockups.py`、`docs/mockups/polkit-agent-prototype.html`、`docs/acceptance/polkit-agent.md`（验收时）。
- 修改：`src/main.rs`、`src/backend/mod.rs`、`src/backend/control.rs`、`src/backend/vkbd.rs`、`src/protocol.rs`、`src/ui/mod.rs`、`src/core/mod.rs`、`src/ui/metrics.rs`、`src/ui/topbar.rs`（发布运行时镜像）、`style/main.css`。
- 设备侧（不在仓库自动写入）：`~/.config/niri/config.kdl` 中移除 `polkit-gnome` 启动项；安装并启用 `papapad-polkit-agent.service`。

## 12. 待确认事项

1. **进程形态**：按推荐使用独立进程 `papapad --polkit-agent` + `systemd --user` 服务（注册用户显示会话，主 Shell 重启时继续工作）。是否接受？
2. **跨进程状态镜像**：接受主 Shell 额外写一个只读 `surface-state.json` 来同步双态/主题/强调色吗？（否则代理进程只能按 `config.toml` 静态显示，双态联动会不一致。）
3. **复用系统 PAM helper**：是否可以接受“自研界面与代理协议，但只连接 polkit 128 的 socket helper，密码校验交给系统 PAM”？（这是安全上强烈推荐的做法；不建议自写 PAM 验证。）
4. **界面与交互**：按 [§6 设计稿](#60-界面设计稿) 的“Smoke 遮罩 + Acrylic 卡片 / 独立遮罩与卡片双 surface、密码重试/取消、平板靠上 + wvkbd、accent 跟随主题色”实现是否 OK？多身份时提供下拉选择、密码显示/隐藏切换是否保留？

以上决策已按推荐方案实现；见 [实现与验证记录](#13-实现与验证记录2026-12-25)。

## 13. 实现与验证记录（2026-12-25）

### 已落地

- **后端**（`src/backend/polkit.rs`）：systemd --user 进程中向 logind 取用户显示会话并注册；`org.freedesktop.PolicyKit1.AuthenticationAgent` 的 `BeginAuthentication` 挂起到结束、`CancelAuthentication` 可并发取消；FIFO 队列、重复 cookie 拒绝、UI 动作按请求 id 路由；`QueueUpdated` 实时刷新排队数；**多可用身份（`AuthIdentity`）**收集与切换；**惰性连接** `/run/polkit/agent-helper.socket`（用户提交前绝不连接 helper，失败/异常后亦不自动重连，避免 polkit 128-2 将取消/超时误计为 `pam_faillock` 锁定）；启动前仅以 `metadata` 检查 socket 存在性（不触发 systemd 激活）；帮助文本与 `details` 过滤 `polkit.*` 后清洗/截断；D-Bus 错误名使用 `org.freedesktop.PolicyKit1.Error.*`；调用者校验为 polkitd 当前 owner；通过 `tokio::signal::unix` 监听 `SIGTERM`/`SIGINT` 优雅注销代理并通知 UI 退出。
- **运行时镜像**（`src/core/runtime_state.rs`）：`$XDG_RUNTIME_DIR/papapad/surface-state.json` 原子写（目录 0700、文件 0600），包含双态/主题/材质/强调色；主 Shell 在初始化、双态、主题、材质、强调色与 `ConfigUpdated` 变化时发布；代理监听父目录，accent 变化只热替换 CSS provider（不重建窗口/控件、不丢输入/焦点）。
- **界面**（`src/ui/polkit_agent.rs` + `style/main.css` 追加样式 + `metrics.rs`）：独立 `GtkApplication` ID + `NON_UNIQUE`；Smoke 遮罩（Top 层）与 Acrylic 卡片（Overlay 紧凑 surface）双 surface；无 layer-shell 时退化为普通窗口；400px 模态、12/8/4 圆角阶梯、输入框 2px 底部 Accent 焦点线、错误态 `.is-error` 底边高亮、主题强调色 token 动态热替换；单身份静态展示、多身份 `GtkDropDown` 选择器；标准英文 `Password:` 提示本地化为“密码”，自定义 PAM 提示原样保留；错误/信息/Fatal/Success/实时队列状态；详情展开；密码提交后立即清空输入；平板顶部锚定（`margin_top = 64px`）并给 wvkbd 让位；`auth_vkbd_requested` 控制去重与点击输入框重唤软键盘。
- **启动集成**：`scripts/papapad-polkit-agent.sh`（会话环境、`umask 077`、禁 core dump、exec `--polkit-agent`）、`config/papapad-polkit-agent.service`（用户服务、自动重启）、`scripts/install-polkit-agent.sh`（安装/启用用户服务并提示移除 polkit-gnome 启动项）。
- **平板键盘联动**：真机发现 `GtkPasswordEntry` 不触发 fcitx5 焦点桥，改为代理经控制 socket 显式发送 `vkbd-auth-show` / `vkbd-auth-hide`，`VkbdBridge` 新增 `SetAuthVisible(bool)`，只在 Tablet 且 `auto_popup_in_tablet` 开启时显示/收回 wvkbd；用户手动收起软键盘时同步清除 `auth_visible`。

### 本地验证（2026-12-25）

- `cargo check --offline`：通过。
- `cargo test --offline`：**100 passed, 0 failed**（含后端惰性连接/取消零连接/重试/多身份切换/socket 缺失/队列刷新/文本清洗截断等单测 + UI `normalize_prompt_label` 单测 + 运行时镜像 2 个单测）。
- `target/debug/papapad --polkit-agent` 在隔离/不存在的 `DBUS_SYSTEM_BUS_ADDRESS` 下启动冒烟：界面就绪、识别 layer-shell、无 CSS 解析错误、无 panic；后端连接不到总线时按设计退避重试。
- 运行时镜像热更新冒烟（可写临时 `XDG_RUNTIME_DIR` + 真实 Wayland socket 符号链接）：从 `desktop/theme-light/#EB762A` 原子切换到 `tablet/theme-dark/#0078D4`，日志出现 `强调色已热更新（未重建窗口/控件）` 与 `主题/双态已热更新`，无 panic。
- 真实系统总线部署：先修复了 logind `User.Display` 实际为 `(so)`（会话 id + 对象路径）而不是 `o` 的问题；随后按验收记录备份并注释 niri 的 polkit-gnome 启动项、安装 `papapad-polkit-agent.service`、重启 Shell 发布运行时镜像并停止旧代理，代理成功日志 `已向 polkitd 注册认证代理 session_id=3`。`pkcheck` 触发后 `niri msg --json layers` 出现 backdrop(Top)/dialog(Overlay) 两层，现场截屏确认弹窗内容正常；超时退出后两层消失、请求关闭。2026-12-26 12:09 `polkitd` 重启后自动重新注册也已验证。详见 [验收记录](acceptance/polkit-agent.md)。
- 设计稿/原型位于 `docs/mockups/`；本地证据与真机验收步骤见 [docs/acceptance/polkit-agent.md](acceptance/polkit-agent.md)。

### 仍需真机确认（不能以本地单测替代）

- 弹窗打开时切换 `theme.accent` / 亮暗的现场视觉重绘与真实输入/焦点保持（accent 的映射→运行时镜像→provider 热更新日志链路已实测，见验收记录）；
- 平板顶部锚定、Acrylic 背景模糊、wvkbd 的真实触控输入（wvkbd 层出现/收回、卡片与键盘不重叠已真机验证；12:29 触控、12:38 划动测试均被 watchdog 的 iptsd 重启打断，原始 ithc 节点还残留 BTN_TOUCH=true，需进一步确认 iptsd/ithc/固件根因后重测）；
- 重启 niri/重新登录后仅保留一个认证代理的服务回归。
- polkit 128-2 的 faillock 上游问题：代理侧已实现惰性连接 helper（未提交前不连接、失败后不自动重连），已于 2026-12-26 15:06–15:07 真机连续 5 次取消实测确认 `faillock --user tomdan` 为空；`SIGTERM` 优雅注销与重启重注册也已真机验证。

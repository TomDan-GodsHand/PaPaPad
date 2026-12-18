# Phase 4 验收记录草稿（CP4 · 进行中）

- 日期：2026-12-17（真机夜间）
- 当前状态：**原生通知服务已接通 mako 替换；通知历史 + 灵动岛横幅已真机验证；旋转动画/主题/视觉与手势仍未完成**

## 1. 原生 org.freedesktop.Notifications 服务

新增 `src/backend/notify.rs`：用 zbus 6.6（开启 `tokio`/`proxy`/`service` features）注册 session bus 名称 `org.freedesktop.Notifications` 与对象 `/org/freedesktop/Notifications`，interface 名 `org.freedesktop.Notifications`：

- `GetCapabilities` → `["body", "body-markup"]`
- `Notify(app_name, replaces_id, app_icon, summary, body, actions, hints, expire_timeout)` → 生成/复用 id，发 `AppEvent::NotificationPosted(NotificationEntry)`，写日志 `收到 D-Bus 通知 id=… app_name=… summary=…`
- `CloseNotification(id)` → 发 `AppEvent::NotificationClosed { id }`
- `GetServerInformation` → `("PaPaPad","PaPaPad","0.1.0","1.2")`

`AppState` 新增 `notifications: Vec<NotificationEntry>`（最多 50 条，新的在前）与 `dnd: bool`；`TopBarUi` 收到 `NotificationPosted` 时：无勿扰 → 通过现有灵动岛 `show_transient("toast", …)` 预览约 2.8 秒，并刷新通知中心；`CloseNotification`/`ClearNotifications`/`SetDnd` 通过 `AppCommand` 回写状态。

### 验证结果（真机）

1. 停掉 mako（`pkill -x mako`）后用环境变量自动打开通知中心；日志：`通知服务已注册 org.freedesktop.Notifications`。
2. `notify-send -a "PaPaPad 测试" "你好，PaPaPad" "这是一条原生通知（第一阶段最简测试）"` exit 0；日志：`收到 D-Bus 通知 id=1 app_name=PaPaPad 测试 summary=你好，PaPaPad`；通知中心出现一条卡片（摘要/应用+时间/正文/×），同时灵动岛顶部出现短暂预览。
3. `gdbus call … GetServerInformation` 返回 `('PaPaPad', 'PaPaPad', '0.1.0', '1.2')`，`pgrep mako` 为空。
4. `gdbus call … CloseNotification 1` 成功；随后整屏截图触发的 niri 通知（"Screenshot captured"）作为新行进入列表 → 说明关闭旧条目 + 新的真实通知都工作。

![原生通知进入通知中心与灵动岛](phase-4-notification-center.png)

### mako 替换与自启动

- 新增 `scripts/papapad-launch.sh`（写日志到 `/tmp/papapad-run.log`）。
- Surface `~/.config/niri/config.kdl` 第 79 行：`spawn-at-startup "mako"` → `spawn-at-startup "/home/tomdan/PaPaPad/scripts/papapad-launch.sh"`；备份 `config.kdl.bak-papapad-notify`；`niri validate` exit 0。
- 当前会话已 `pkill mako`，没有 mako 进程；**下次完整重启后需复核 PaPaPad 自启并接管通知**（当前是手动从 niri 拉起验证）。

### 已知限制 / 待办

- 未实现 D-Bus 信号（`NotificationClosed`、`ActionInvoked`）、`replaces_id` 的“替换同一通知”语义只复用 id、`expire_timeout` 忽略（历史常驻），`actions`/`hints` 忽略（无操作按钮/图标），正文按纯文本显示不解析 markup。
- 勿扰 `SetDnd` 的控制中心按钮逻辑已接（`TopBarUi` 在 dnd 时不弹横幅），但还没有点击验证；清空全部、单条 × 也未实际点击（`CloseNotification` 通过 D-Bus 实测过）。
- 视觉细化（旋转动画、主题切换、通知卡片/UI 细节）未做；手势引擎（五指/边缘）未完成。

## 2. 后续

- 完成 Phase 3 手势引擎与 VKBD 收尾；补齐控制中心磁贴与电源栏；通知动画/信号完善；最终 CP3/CP4 验收包。

## 3. 旋转过渡（最简“旋转动画”原型）

- 新增 `src/ui/rotation_fade.rs`：一个全屏 overlay 黑幕窗口（namespace `papapad-rotation-fade`，默认不 present，keyboard None，exclusive zone -1）。`TopBarUi` 在 `OrientationChanged` 且方向真的变化时调用 `play()`：全屏黑色不透明度从 0.92 按 16ms 一帧在约 320ms 内淡出到 0，然后隐藏 surface。
- 这是输出 transform 切换后的**淡入淡出过渡**，不是真正的旋转位移动画。
- 已构建，`cargo test` 23 passed；尚未用物理旋转确认视觉效果。控制中心也新增了「主题：跟随系统/亮色/暗色」循环磁贴（`ThemeChanged` → 重新套用 `.theme-light/.theme-dark` 到 TopBar/Dock/StartMenu/CenterPanel），已构建、截图展示了按钮，未实际点击验证。

## 4. mako D-Bus activation 抢名修复（2026-12-18 上午）

实测 PaPaPad 重启的空档里若有通知请求 `org.freedesktop.Notifications`，D-Bus activation 会再次拉起 mako 并占住 well-known name；PaPaPad 的注册重试因此永远失败。现 `backend/notify.rs` 在启动和每次注册重试前执行 `pkill -x mako`（无进程时忽略）。重启后确认日志 `通知服务已注册 org.freedesktop.Notifications`、owner 查询返回 PaPaPad、`mako=0`。

## 5. NotificationClosed 信号（2026-12-18 10:03）

- `Notifications` 接口新增 `#[zbus(signal)] async fn notification_closed(context: &SignalEmitter<'_>, id: u32, reason: u32)`；`CloseNotification` 改为 async 方法并使用 `#[zbus(signal_emitter)] emitter`，发 `AppEvent::NotificationClosed { id }` 后调用 `Self::notification_closed(&emitter, id, 3).await`（reason 3 = closed by CloseNotification）。
- 真机验证：重启到新二进制后 `timeout 5 dbus-monitor --session "type='signal',interface='org.freedesktop.Notifications'"` 捕获到 `path=/org/freedesktop/Notifications; interface=org.freedesktop.Notifications; member=NotificationClosed  uint32 <id>  uint32 3`（测试脚本从 `uint32 1` 误提取了 32，传给 CloseNotification 的是 32，信号也返回 32，说明参数透传正确）。
- 仍未做：UI 侧 × / 清空全部 不向 D-Bus 发 NotificationClosed（仅 CloseNotification 调用路径发）；expire_timeout 到期不自动关闭；actions / ActionInvoked / hints 尚未实现。

### 5.1 通知语义扩展（2026-12-18 10:44）

- **replaces_id 校验**：`ACTIVE: Mutex<HashMap<u32,u64>>` 记录活跃 id + token；只有 replaces_id 仍在活跃表才复用，否则分配新 id。
- **expire_timeout**：`>0` 时 tokio 定时，到期确认 token 仍是当前（未被替换/关闭）后移除活跃记录、发 `AppEvent::NotificationClosed { id }` 从历史消失、并发 D-Bus `NotificationClosed(id, 1)`（reason 1=expired）。`<=0` 暂不自动关闭；上限 24h。
- **UI × 关闭**：`AppCommand::CloseNotification` 发 AppEvent 后调 `notify::notify_closed(id, 2)`（reason 2=dismissed by user），移除活跃记录并回 D-Bus 信号。
- **清空全部**：`AppCommand::ClearNotifications` 先 `notify::clear_all(2)` 收集并清空活跃 id、逐个 emit reason 2，再发每条 AppEvent::NotificationClosed 与 NotificationsCleared。
- **GetCapabilities** 改为只声明 `body`（当前不解析 body-markup）。
- 真机验证（dbus-monitor）：`Notify("A-Long", expire 5000) → id=1`；`Notify(replaces_id=1,"A-Replaced") → 返回 id=1`；`Notify("C-Expire", expire 700) → id=2`；`CloseNotification(1)` 捕获 `NotificationClosed 1 reason 3`；约 700ms 后捕获 `NotificationClosed 2 reason 1`。日志三次 `收到 D-Bus 通知`（id 1,1,2）。`cargo test` 27 passed、构建无 warning。
- 仍未做/未点测：UI 的 × 与清空全部按钮发 reason 2 信号（代码已接，未实际点击验证）；actions / ActionInvoked / hints；markup；`expire_timeout=-1` 的默认超时语义。

## 6. 重启后自启 / 通知接管复核（2026-12-18 11:08）

- 用户开机后登录 `niri-session`，PaPaPad 由 niri `spawn-at-startup` **自动启动**：pid 952（`./target/debug/papapad`），fcitx5 pid 964；`/tmp/papapad-run.log` 显示 `通知服务已注册 org.freedesktop.Notifications`、`NiriAdapter 已连接`、`触屏手势引擎已启动 y_min=0 y_max=7200 x_min=0 x_max=9600`（重启后触屏 evdev 节点变为 `/dev/input/event31`，引擎自动发现成功）。
- 通知接管：`gdbus GetServerInformation` 返回 `('PaPaPad','PaPaPad','0.1.0','1.2')`；`pgrep -x mako` 为空；服务名未被 mako 抢走（mako 保护已生效）。
- **发现并修复 waybar 重叠**：niri config 第 78 行仍在 `spawn-at-startup "waybar"`，重启后 waybar 出现在 Top 层、压在 PaPaPad TopBar 上面，截图可见两条顶栏。已备份 `config.kdl.bak-papapad-waybar-1110`，把该行注释为 `// spawn-at-startup "waybar"`；`niri validate` 通过；`pkill -x waybar` 后 `niri layers` 仅剩 `awww-daemon`、`papapad-topbar`、`papapad-dock`，截图 `postboot.png` 只有一条 PaPaPad 顶栏。
- 本次日志没有任何 `顶边拖拽` 记录，当前 layers 也没有 `papapad-center-panel`；重启后没有卡在通知中心。上一次“卡在通知中心”原因未定位（当时无法 SSH），可能与 waybar 恢复重叠/操作残留有关；继续观察。
- 当前 `swayidle`（含 gtklock 定时锁屏）仍由 niri 自启，未改动。

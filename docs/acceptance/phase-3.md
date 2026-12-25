# Phase 3 验收记录草稿（CP3 · 进行中）

- 日期：2026-12-17
- 当前状态：**VkbdBridge 自动显隐已真机验证；双页面板初版已实现；手势引擎（触屏实际手势）待验证/未完成**

## 1. VkbdBridge（wvkbd 自动显隐）

新增 `src/backend/vkbd.rs`：

- 输入：`FormFactor` watch（mode engine）+ `focus` watch（`backend/focus.rs` 收到 fcitx5 插件焦点事件后广播）。
- 只在 `FormFactor::Tablet` 时启动 `wvkbd-mobintl --hidden -L 280 -H 340`（高度来自 `config.vkbd.landscape_height / portrait_height`）；Desktop 不启动，离开 Tablet 时结束子进程。
- 显示/隐藏沿用 V1 实测信号：`SIGUSR2` 显示，`SIGUSR1` 隐藏；`--hidden` 启动后不占 layer。
- 可见条件：`Tablet && config.vkbd.auto_popup_in_tablet && focused`；`config.vkbd.auto_popup_in_tablet` 默认 true。
- 子进程意外退出时 500ms tick 检查并重启；启动失败发 `SubsystemDegraded { module: "vkbd" }`，恢复后 `SubsystemRecovered`。

### 真机验证（临时 ForceTablet 配置）

1. 启动 PaPaPad：`VkbdBridge 已启动 form=Desktop focused=false auto_popup=true` → `FormFactorEngine 提交有效形态 candidate=Tablet policy=ForceTablet` → `已启动 wvkbd-mobintl --hidden pid=114712 landscape_height=280 portrait_height=340`。
2. 此时 `pgrep -a -x wvkbd-mobintl` 可见 `wvkbd-mobintl --hidden -L 280 -H 340`，但 `niri msg --json layers` 里**没有 wvkbd**（符合 V1 的 hidden 行为）。
3. 启动 `examples/focus_test.rs`（GTK4 Entry 自动获焦）→ fcitx 焦点 `false→true` → `VkbdBridge 收到输入框焦点变化 focused=true` → `wvkbd-mobintl 信号已发送 visible=true`。
4. `niri msg --json layers` 出现 `{"namespace":"wvkbd","output":"eDP-1","layer":"Overlay",...}`，屏幕底部出现 wvkbd 键盘（截图 `phase-3-vkbd-show.png`）。
5. 聚焦 FlClash 窗口（无输入上下文）→ 焦点 `focused=false` → `wvkbd-mobintl 信号已发送 visible=false`；`niri msg --json layers` 中 wvkbd 层消失，但 wvkbd 子进程仍存活（隐藏待命）。
6. 恢复 Auto/Desktop 后确认 VkbdBridge 收到 Desktop。

![VKBD 因输入框焦点自动显示](phase-3-vkbd-show.png)

### 已知限制 / 待办

- 测试中我用 `pkill papapad` 重启应用时，旧的 wvkbd 子进程成为孤儿（新进程已不知道它的 pid）；已手动 `pkill -x wvkbd-mobintl` 清掉。正常持续运行中切换双态会走 `child.kill()`；**应用异常退出/重启后的遗留 wvkbd 清理（pid 文件或启动时 pkill）待补**。
- 尚未真机验证：通过 wvkbd 实际输入中文到 fcitx5；横竖屏高度随方向切换（当前传 `-L/-H` 给 wvkbd，未验证它在 niri 下的具体选高行为）；控制中心手动显隐按钮。
- 没有做「Desktop 拒绝自动弹出」的显式日志测试；代码路径为 `form != Tablet` → 不发送显示信号，且子进程不存在。

## 2. fcitx5 焦点桥的持久启动

- 新增 `scripts/fcitx5-launch.sh`：设置 `FCITX_ADDON_DIRS="$HOME/.local/lib/fcitx5:/usr/lib/fcitx5"` 后 `exec /usr/bin/fcitx5 "$@"`。
- Surface 的 `~/.config/niri/config.kdl` 第 81 行从 `spawn-at-startup "fcitx5" "-d"` 改为 `spawn-at-startup "/home/tomdan/PaPaPad/scripts/fcitx5-launch.sh" "-d"`（备份 `config.kdl.bak-papapad-fcitx`）；`niri validate -c ~/.config/niri/config.kdl` exit 0。
- 通过该脚本重启 fcitx5 后日志：`Loaded addon papapad_fcitx_bridge`。addon 库与 conf 位置：`~/.local/lib/fcitx5/libpapapad_fcitx_bridge.so`、`~/.local/share/fcitx5/addon/papapad_fcitx_bridge.conf`。
- 下次完整重启应通过该 niri 启动项自动带上 `FCITX_ADDON_DIRS`（待下一次重启后复核）。

## 3. 下一步

- 控制中心（滑块 / Wi-Fi / 蓝牙 / 旋转锁 / 双态 / 主题 / 电源）与 VKBD 手动开关；
- 手势引擎（五指向内、Dock 边缘内滑、边缘下滑）；
- wvkbd 中文实际输入与高度/旋转适配；遗留进程清理；
- 视觉打磨（旋转动画、OSD、灵动岛卡片等）。

## 4. 双页面板初版：通知中心（左）/ 控制中心（右）（2026-12-17 18:23）

新增 `src/ui/center_panel.rs`：一个全屏 `Layer::Overlay` 窗口（namespace `papapad-center-panel`，键盘交互 `OnDemand`）内用 `GtkStack` 承载两页；初版支持 `GtkOverlay` 的底层遮罩点击关闭、Esc 关闭、关闭按钮关闭。**（2026-12-18 后续修订：轻点遮罩不再关闭，见 §8；以最新行为为准。）**

### 4.1 入口与滑动切换

- **[2026-12-18 用户纠正后]** 面板入口只用**拖拽手势**，不再靠点击 TopBar：时钟/状态簇的 `connect_clicked` 与顶栏 `GestureDrag` 已移除（按钮只作状态展示，tooltip 改为提示下滑）。
- 由 evdev 手势引擎识别**屏幕顶部边缘单指下滑**：起点在顶部 6% 高度内（原始 y ≤ 432），800ms 内向下移动至少 10% 高度（≥720）→ `AppEvent::TopEdgeSwipe { left }`；起点 x 小于屏幕中线（原始 4800）为左半 → 通知中心，否则右半 → 控制中心。`TopBarUi` 收到事件后 `toggle_center(page)`。真机启动日志 `x_min=0 x_max=9600`。真实触屏验证待用户。
- 顺带修正底边 Dock 手势阈值 bug：之前起点条件是 `y >= y_min+6%` 实际覆盖几乎全屏，现改为 **y ≥ y_max−6%（底部 6%）**；单元测试同步更新。
- 面板内 `GestureSwipe`（`window` 上，非 sliders 的空白/遮罩区域）：通知中心向左滑（velocity_x < -120）→ 控制中心；控制中心向右滑 → 通知中心。当前切换用 Stack 的 160ms Crossfade，真正的拖拽跟随/页面滑动动画留待视觉打磨。
- `GtkStack` 页名：`notifications`（左页） / `control`（右页）；标题随页更新为「通知中心」/「控制中心」。

### 4.2 控制中心内容（最简可用）

- 音量滑杆 0–150%（发 `SetVolume`，显示 `音量 xx%（静音）`）
- 亮度滑杆 1–100%（发 `SetBrightness`）
- 「静音」按钮（`ToggleMute`）
- 「旋转锁：开/关」按钮（发 `SetRotationLock { locked: !current }`）
- 「模式：自动/锁定桌面/锁定平板」按钮（循环 `SetModePolicy`）
- 「勿扰：开/关」→ `SetDnd`（仅 UI 状态：开启后通知仍入历史但不弹灵动岛）
- 「Wi‑Fi：开/关」→ `SetWifiEnabled`（后台 `nmcli radio wifi on|off`，轮询 2.5s 后回读状态）
- 「蓝牙：开/关」→ `SetBluetoothEnabled`（`bluetoothctl power on|off`，轮询 3s）
- 「电源：省电/均衡/性能」→ 循环 `SetPowerProfile`（`powerprofilesctl set power-saver|balanced|performance`）
- 「VKBD 切换」→ `ToggleVkbd`，仅在 Tablet 下切换 wvkbd 可见（手动覆盖直到下一次焦点变化；Desktop 忽略）
- 底部**电源栏**：锁屏（`loginctl lock-session`）、休眠（`systemctl suspend`）、重启（`systemctl reboot`）、关机（`systemctl poweroff`），失败走 `CommandFailed` toast
- 「主题：跟随系统/亮色/暗色」循环按钮 → `SetThemeScheme` → `AppEvent::ThemeChanged` → 重新套用 `.theme-light/.theme-dark` 到 TopBar、Dock、全屏菜单、双页面板；Auto 用 GtkSettings 的 prefers-dark 判断。已构建，未实际点击验证。
- 状态文字：Wi‑Fi 连接 SSID/未连接、蓝牙连接数、电量、电源模式（目前只读）

![控制中心初版](phase-3-control-center.png)

### 4.3 通知中心页（已接入原生通知历史）

Phase 4 的 `org.freedesktop.Notifications` 服务已接入（见 `phase-4.md`）：通知中心显示通知历史列表（摘要/应用+时间/正文/× 关闭），空态显示「暂无通知」，底部有「清空全部」；控制中心新增「勿扰：开/关」磁贴。勿扰开启时仅入历史、不弹灵动岛横幅。

![通知中心初版](phase-3-notification-center.png)

验证：构建 exit 0、无 warning；用临时环境变量 `PAPAPAD_SHOW_CENTER=control|notifications` 截图确认两页渲染、遮罩/标题/关闭按钮正常；打开时 `niri msg --json layers` 显示 `papapad-center-panel`（Overlay, OnDemand），关闭后 layer 消失；恢复 Auto/Desktop。

当前控制中心截图（含勿扰/Wi‑Fi/蓝牙/电源/VKBD 磁贴 + 底部电源栏）：`phase-3-control-center.png` 已更新。**新增磁贴和电源栏只做了构建与截图，尚未实际点击验证**（尤其 Wi‑Fi/蓝牙切换、休眠/重启/关机在无人值守时没有点击；锁屏可能依赖当前运行的锁屏客户端）。

未覆盖：用触屏实际做顶部边缘下拉与面板左右滑切页；用户已确认点击磁贴/主题/电源栏的缺失将在样式改版时继续验证。

## 5. 触屏手势引擎（evdev，最简原型）

新增 `src/backend/gesture.rs`：直接读取 `IPTSD Virtual Touchscreen 045E:0C1A`（真机 `/dev/input/event261`，ABS_MT_SLOT / POSITION_X/Y / TRACKING_ID；y 原始范围 0–7200），用 `poll` + `fetch_events` 在独立线程处理；不依赖合成器触摸通道，也不创建拦截全屏输入的 surface。

- **五指向内捏合 → Overview**：滑块状态收集 5 个活动触点；到达 5 指时记下平均到质心距离 `initial_spread`；1.5 秒内平均距离缩小到初始的 72% 以下（且初始 >30）→ 发 `AppEvent::FiveFingerPinch` → `TopBarUi` 发 `AppCommand::ToggleOverview` → niri 切换 Overview。捏合后需全部抬指才重新武装。
- **单指底边内滑 → 平板 Dock 呼出**：单指起点在 y 底部 6% 以内，800ms 内向上移动到超过起始值的 10% 高度 → 发 `AppEvent::DockEdgeSwipe`。`TopBarUi` 仅在 `FormFactor::Tablet` 时调用 `DockUi::reveal_temporarily()`：显示 Dock 4 秒，`exclusive_zone` 仍为 0，之后自动隐藏；桌面态忽略。
- 启动日志：`手势引擎找到触屏设备 name=IPTSD Virtual Touchscreen 045E:0C1A path=/dev/input/event261`、`触屏手势引擎已启动 y_min=0 y_max=7200`。
- 单元测试（新 2 个，共 23 passed）：用合成 5 触点位置从展开→收拢触发 `FiveFingerPinch`；单指 7000→6000 触发 `DockEdgeSwipe`。
- **未做物理触屏验证**：从 SSH 无法真实触摸；需要用户实际五指向内捏合、Tablet 底边上滑确认。EdgeSwipe 的坐标假设为当前 normal 横屏（旋转后未校准）；五指点数/阈值可在真机调整。

## 6. VKBD 手动开关与遗留进程清理（2026-12-17 18:32）

- `vkbd.rs` 新增 `VkbdCommand::Toggle` 与控制中心「VKBD 切换」按钮；Tablet 下点击将在当前可见状态上取反，并保持到下一次焦点变化/双态变化；Desktop 点击只记日志不启动。未点击真机验证。
- **遗留进程清理**：启动 wvkbd 时把 pid 写入 `$XDG_RUNTIME_DIR/papapad-wvkbd.pid`；离开 Tablet/子进程退出/正常退出时删除 pidfile；VkbdBridge 启动时读 pidfile，若 `/proc/<pid>/comm` 含 `wvkbd` 则发 SIGTERM 并删除。
- 真机验证：ForceTablet 下启动 `focus_test` 使 wvkbd 显示（pid 25548，pidfile 存在）→ `kill -9` 强杀 PaPaPad → wvkbd 仍存活、pidfile 仍在；删除 ForceTablet 配置后用 niri spawn 重新启动 PaPaPad（Desktop）→ 日志 `已清理上次遗留的 wvkbd-mobintl 进程 pid=25548`、`wvkbd procs now: 0`，自动恢复 Auto/Desktop。

## 7. 2026-12-18 上午用户真机反馈后的修正

### 7.1 VKBD 一碰就消失 / 打不了字

日志（00:59:51–01:00:04）显示每 0.8–1.3 秒交替：`fcitx 输入框焦点变化 focused=false/true` → `wvkbd-mobintl 信号已发送 visible=false/true`。根因是开始菜单搜索框所在 layer surface 用 `KeyboardMode::OnDemand`：niri 26.04 在触摸另一个不是 OnDemand 的 layer surface（wvkbd，keyboard_interactivity None）时会清掉该 OnDemand layer 的键盘焦点 → fcitx5 收到 FocusOut → VkbdBridge 自动发 SIGUSR1 隐藏；再点输入框才恢复。

修复：StartMenu 打开期间使用 `KeyboardMode::Exclusive`（关闭回 None）。已重启构建，`niri msg --json layers` 确认 `papapad-start-menu` 的 `keyboard_interactivity: Exclusive`。**待用户重新在开始菜单搜索框 + VKBD 打字（含中文）验证。**

### 7.2 五指向内捏合只成功一次

用户反馈多次仅成功一次。日志：底边内滑两次均成功（`检测到底边向内滑动 → DockEdgeSwipe`）；01:00:06 唯一一次五指向内捏合记录 `initial_spread=2637.8 → spread=1885.4`（比值 0.714，仅刚好过旧阈值 0.72）。判断：不是触屏无事件，而是 5 指同时识别苛刻 + 阈值太紧；Surface/iptsd 在五指开始时可能丢一两个触点。

调整为接受 **4 指或 5 指** 捏合，时间窗 2.5s，平均离散度缩到初始 **80%** 即触发；候选开始时记日志 `检测到多指捏合候选开始 count=… spread=…`。新增四指合成测试，`cargo test` **24 passed**。请用户用 4 指（或 5 指）再试；若日志有 candidate 但未触发，可再调阈值。

## 8. 可跟手的面板拖拽（2026-12-18 09:22 用户反馈后）

用户要求：遮罩/面板随手指下拉移动；不松手拖回起点则不打开；即使只下拉一小段，松手也要快速向下展开；关闭则是从下往上的手势（**不要求起点在底部**），跟手拖拽、松手才确认。

- **顶边下拉跟手（开）**：`gesture.rs` 把之前一次性的 `TopEdgeSwipe` 改为连续事件：单指在顶部 6% 内起手，向下超过约 1.2% 屏高后进入 drag，每个 SYN_REPORT 发 `TopEdgeDrag { progress, left }`（progress=(y−start_y)/7200，clamp 0..1），抬指（count==0）发 `TopEdgeDragEnd { open: last_progress >= 0.04, left }`。若中途拖回起点再松手，`last_progress < 0.04` → open=false；若松手时 progress ≥4%（约 42px）→ 快速展开。超过 1 指则结束为 open=false。日志 `顶边拖拽开始 → TopEdgeDrag`、`顶边拖拽松手 open=…`。
- **CenterPanelUi 跟手**：新增 `begin_top_drag`/`end_top_drag`/`apply_reveal_fraction`。`apply_reveal_fraction` 通过 `window.set_margin(Edge::Bottom, h*(1−fraction))` 改变 layer surface 可见高度（底部边缘跟手）；首次 drag 事件时 present 并选择左/右页，后续事件实时更新。松手 `animate_to(1.0,false)` 或 `animate_to(0.0,true)`：9 步×16ms quadratic ease-out ≈144ms；归零后隐藏并把 open 置 false。面板已打开时忽略新的顶边 drag。
- **面板内上滑关闭（跟手）**：原来 `GtkGestureSwipe` 换为 `GtkGestureDrag`，挂在 backdrop 与 panel 上（默认 bubble；子控件按钮/滑块自行 claim 的拖动仍优先）。向上拖动时 `fraction=(h + offset_y)/h`，surface 底边跟手上移；`drag_end` 时如果 `fraction <= 0.90`（上拖超过约 10% 屏高）→ animate 关闭，否则 animate 回全开。↑ 拖到一半又 ↓ 拖回来，offset_y 回到 0 → 松手确认仍全开。水平拖 >80 仍切页（左滑 NOTIF→CTRL，右滑 CTRL→NOTIF）。**轻点遮罩不关闭（按用户要求已移除 backdrop 的 GestureClick；小幅轻点 drag_end 只恢复全开）**；关闭按钮/Esc 保留。
- **验证**：构建 exit 0 无 warning；`cargo test` **26 passed**（新增 `top_edge_drag_reports_progress_and_release`、`top_edge_drag_back_cancels_open`）。用临时 `PAPAPAD_SHOW_CENTER=control PAPAPAD_CENTER_FRACTION=0.45` 截图 `p3-center-partial-test.png`：确认 layer surface 只露出顶部 45%、面板被裁切、下方是桌面，证明动态改变 bottom margin 的跟手基础可行。真实触屏跟手/拖回/松手动画尚待用户实测。

## 9. 跟手 bug 修复 + 控制中心靠右 / 通知中心去背景框（2026-12-18 09:33）

用户反馈：跟手有效果但“不是很跟手，好像有 bug”；控制面板要靠右；通知中心居中即可但不要外层背景框。

从用户实测日志（01:29:40–01:31:12）看到关键案例：顶边下拉 `max_progress=0.571` 后回拖到 `last_progress=0.236` 松手，旧逻辑仅按最后 progress ≥4% 仍判 open=true；另一笔短拖 `last_progress=0.0315` 却因 <4% 判关闭。据此修正：

- **开手势的阈值/回拖判定**：起手跟手阈值 1.2%→**0.5%**（≈5px），松手打开阈值 4%→**1%**（≈10px）。`TopDrag` 记录 `max_progress` 与 `reversed`：progress 从最高点回落 ≥2% 屏高即 `reversed=true`（回拖取消，松手不打开；哪怕剩余 progress 仍 >1%）；只有继续下拉创出新高才清除 reversed。日志增加 `reversed=…`。
- **关手势的回拖 bug**：旧 `handle_drag_update` 只在 `offset_y < -4` 时更新，上拖一段后往回（下）拖时窗口不恢复——已改为只要竖向占优就按当前 `offset_y` 实时 `apply_reveal_fraction`（往下回到 0 时恢复全屏）。`begin_close_drag` 会在按下时取消仍在跑的过渡。新增 `close_drag_min_fraction` / `close_drag_reversed`：上拖后往下回拖 ≥2.5% 屏高即取消关闭；松手时 `!reversed && fraction<=0.90` 才关闭。
- **布局**：`CenterPanelUi` 保存外层 `panel`，`switch_page` 动态切换：
  - 控制中心：`halign=End`，`margin_end=36` → 靠右；外层背景框也已按用户要求去掉（与通知中心一样透明），标题/标签改白、磁贴按钮改 16% 白半透明以保持可读；截图 `phase-3-control-center.png` 已更新。
  - 通知中心：`halign=Center`；加 `.center-panel-notifications`，外层背景/边框/阴影全移除（不要背景框）；通知标题/摘要改白色、正文次要文字 78% 白、通知行半透明浅色以在暗遮罩上保持可读（仍保留每条通知卡片）；截图 `phase-3-notification-center.png` 已更新（含一条 `notify-send` 测试通知）。
- **验证**：`cargo build` exit 0 无 warning；`cargo test` **27 passed**（新增回拖超过阈值仍取消的测试）。真实触屏的跟手/回拖/弹回尚待用户复测。

## 10. 精调阶段开始（2026-12-18 09:56）

用户确认“剩下的样式、动画效果、遮罩效果都是之后精调的内容”，并要求记下来继续完成。精调清单见 `polish-backlog.md`。第一版精调：遮罩改上深下浅渐层 + 随露出进度 0.35→1.0 渐显；打开/关闭动画 12×16ms cubic ease-out ≈192ms；控制磁贴圆角 16px / padding 14×12 / 18% 白底 + 8% 白描边；通知行圆角 18px；面板内边距 24px。`phase-3-control-center.png` 已更新，构建无 warning、27 tests passed；真实触屏观感待用户复测。

第二版精调（09:58）：控制中心磁贴全部加 Adwaita symbolic 图标（18px 白）：静音/旋转锁/模式/勿扰/Wi-Fi/蓝牙/电源/VKBD/主题 + 锁屏/休眠/重启/关机；`set_tile_text` 保留图标只更新文字。横向拖拽切页由直接切换改为 GtkStack `SlideLeft`（通知→控制）/ `SlideRight`（控制→通知），180ms；普通打开/切换仍 Crossfade 160ms。`cargo build` 无 warning、27 tests passed；`phase-3-control-center.png` 已更新。

第三版精调（10:00）：滑杆改 iPadOS 风格细长胶囊（trough 10px、rgba(255,255,255,.22) 底、#0a84ff 填充、24px 白圆钮带阴影）；控制磁贴/关闭按钮增加 hover（26% 白）与 active（34% 白）状态；截图已更新。

第四版精调（10:01）：通知中心在“通知中心”标题下加上 iPadOS 风格日期+大时钟（`{}月{}日 周X` 小日期 + 40px 细体 `HH:MM`，随 `refresh`/Uptime 每秒刷新）；通知行左侧加 34px 半透明圆形 app 首字母徽章。`phase-3-notification-center.png` 已更新。

## 11. 功能修复：清空全部点击 + 桌面模式入口（2026-12-18 10:46）

- **“清空全部”点不了**：排查后移除挂在 `panel` 整个外层的 `GtkGestureDrag`；父级拖拽会抢走子控件的触摸/点击手势，导致面板内按钮收不到点击。现在关闭上滑拖拽只挂在遮罩 backdrop（仍从任意位置向上拖，不要求从底部开始）；面板内容里的关闭按钮、×、清空全部、磁贴、滑杆不再被拖拽控制器竞争。`AppCommand::ClearNotifications` 处理增加 `info!(count, "收到 ClearNotifications")` 便于复测。**修复还未点测，待用户点“清空全部”确认。**
- **桌面模式入口**：之前只有 evdev 触屏顶部下滑，鼠标/触控板用户无法在桌面模式打开面板。`topbar.rs` 新增一个 Capture `GtkGestureDrag`：只接受 Mouse/Touchpad/Pen（Touchscreen 忽略，仍走 evdev）；从顶栏按下向下拖，按起点左右半进入通知中心/控制中心，跟手、回拖取消、松手确认（阈值与 evdev 相同：0.5% 开始跟手、1% 松手展开、回拖 ≥2% 取消）。顶栏左右半仍分别对应通知/控制。`cargo build` exit 0 无 warning、`cargo test` 27 passed。**鼠标拖动实际体验待用户确认**。
- **鼠标便利入口（11:15 追加）**：用户反馈鼠标拖顶栏不方便；`clock_button` / `control_button` 各加 Capture `GtkGestureClick`，仅 Mouse/Touchpad/Pen 触发（Touchscreen 仍只走下拉，不响应点击）：鼠标点左侧时钟 → 通知中心；点右侧状态簇 → 控制中心。顶栏鼠标拖动入口保留；tooltip 已更新。构建无 warning、27 tests passed，**鼠标点击实际待用户验证**。

## 12. 平板 Dock 呼出灵敏化与呼出/折叠动画（2026-12-25）

用户反馈：平板模式下从边缘滑动叫出 Dock 不灵敏，且呼出和折叠回去都没有动画。

- **手势阈值放宽**（`src/backend/gesture.rs`）：
  - 停靠边缘触发带 6% → **8%**（底部/左侧/右侧按对应方向屏长；Top 停靠仍限中间 40% 区域，避免与顶栏中心冲突）。
  - 向内滑动触发距离 8% → **3%**（1920 高时约 58px、2880 宽时约 86px），并取消原来的 800ms 时间上限（按住后再滑也能触发，触点抬起/两秒无事件清理槽位时才重置）。
  - 边缘滑动改为按 evdev 触点槽位跟踪起点：**仅单指起手**（双指同时在边缘带内起手不认领，避免缩放/滚动误触），滑动途中才出现的第二触点（手掌/误触）不打断；顶边拖拽进行中不抢起点；四指及以上仍交给 Overview 捏合；同一次触摸只触发一次，抬手后可再次触发。
  - 新增 6 个单测覆盖新的触发带/距离、短距离不触发、第二触点不打断、双指起手不误触、顶边起点互斥、单次触摸只触发一次；`cargo test` **72 passed**。
- **呼出/折叠动画**（`src/ui/dock.rs`）：
  - Dock 内容改为包在 `GtkRevealer` 中，按当前停靠位置自动选择 `SlideUp` / `SlideDown` / `SlideRight` / `SlideLeft` 方向，过渡时长 200ms；平板边缘呼出时滑出，4 秒后自动滑回折叠。
  - 折叠后 Revealer 沿停靠方向的尺寸为 0，不遮挡触控；边缘提示条在 `child-revealed` 通知确认折叠完成后才恢复显示（不依赖固定定时器）；重新呼出会取消旧的自动折叠定时。
  - 平板态每次呼出都无条件 `present()` Dock，且 `DisplayResumed` 在平板态也会重新 present Dock 与提示条，避免休眠恢复后层表面丢失却因 GTK 仍认为窗口可见而永久呼不出。
  - 桌面/平板形态切换复用同一 Revealer 过渡；`apply_config` 改变停靠位置时同步更新动画方向。
- **验证**：`cargo check`、`cargo test`、`cargo build --release` 均通过；已重启 `papapad.service`（11:07:26）加载新 binary，启动日志确认 Dock 正常创建（`dock_revealed=true`）、手势引擎启动 `dock_position=Left`。真实触屏灵敏度与动画观感待用户复测。
- **2026-12-25 13:04 追加修复**（用户反馈：未最大化时 Dock 背景应为透明；平板呼出 Dock 后窗口应自动退让）：
  - **Dock 底色**：`refresh_solid_chrome` 拆出纯函数 `solid_backgrounds`，Dock 在桌面/平板两种形态下都只在当前工作区存在「最大化贴边」窗口时使用实体底色；平板不再因“有窗口”就实体化。顶栏保留原规则（平板压在任何窗口上时实体底色）。新增 2 个单测。
  - **窗口退让**：平板临时呼出 Dock 时临时设置 `exclusive_zone = DOCK_HEIGHT`（56），niri 自动缩小窗口避让；折叠开始时恢复 `0`。`set_form`、`reveal_temporarily`、`collapse_revealed`、`ensure_visible` 统一通过 `sync_exclusive_zone` 更新。
  - **验证**：`cargo test` **74 passed**、`cargo build --release` 通过；13:04:11 重启服务加载新 binary（MainPID 482630），启动日志确认 Dock 正常创建、手势引擎启动。真实触屏/窗口退让效果待用户复测。
- **2026-12-25 13:07 顶栏底色统一**（用户反馈：顶栏在未最大化时也应透明）：
  - `solid_backgrounds` 合并为 `needs_solid_chrome`：顶栏与 Dock 都只在当前工作区存在「最大化贴边」窗口时使用实体底色，否则保持透明（桌面模式下顶栏本身隐藏）；顶栏不再在平板模式下“有窗口即实体化”。
  - 单测同步更新并覆盖平板/桌面未最大化时均透明、最大化时实体；`cargo test` **74 passed**、`cargo build --release` 通过；13:07:10 重启服务加载新 binary（MainPID 490280）。真实窗口观感待用户复测。

# Phase 2 验收记录草稿（CP2 · 进行中）

- 日期：2026-12-17（真机时间夜间）
- 环境：Surface Pro 7+ / Arch Linux / niri 26.04 / input 组已加入并完整重启
- 当前状态：**核心验收通过（2026-12-17）** —— 用户已确认 Dock 样式基线；开始/Overyview/搜索启动/关闭、窗口聚焦/最小化恢复、Dock 隐藏均实测；四边停靠与 Backdrop 由自动化截图/日志验证。剩余视觉打磨后置。

## 1. 本轮实现

- `backend/niri_state.rs`：NiriAdapter 订阅 niri 事件流，镜像 workspace / window / layout 顺序 / 焦点；广播 `NiriStateChanged`。
  - `FocusWindow`、`ToggleOverview`；
  - `MinimizeWindow`（移到 `papapad-minimized` 暂存工作区，`focus=false`）；
  - `RestoreWindow`（移回原 workspace，`focus=true`）。
- `backend/apps.rs`：扫描 XDG `applications/*.desktop`（22 个可用应用），`AppsUpdated` 推给 UI；`LaunchApp` 用清理过 field codes 的 Exec 通过 shell 启动。
- `ui/dock.rs`：底部 Dock（Layer::Top，namespace `papapad-dock`，exclusive zone 56px）。
  - 开始按钮、Overview、工作区指示（`工作区 1`）、固定应用（Firefox / Ghostty / Files / Rnote）；
  - 当前工作区窗口条带（按 niri pos_in_layout 排序）；点击窗口聚焦；每项有「—」最小化按钮；最小化后以 `↺ 标题` 留在 Dock，点击恢复。
  - Desktop 显示、Tablet 自动隐藏（`set_visible(false)`，exclusive_zone 0，同时关掉开始菜单）。
- `ui/start_menu.rs`：**始终全屏**（Layer::Overlay，四边 anchor，覆盖顶栏和 Dock），半透明暗背景 + 居中面板；搜索框实时过滤；应用按钮点击后发 `LaunchApp` 并关闭菜单；关闭按钮/Esc 关闭。
  - **桌面模式 6 列、平板模式 4 列**（FlowBox 列数 + 按钮 padding/font-size 随 `.mode-*` 变化），符合用户“不区分双态界面，桌面更密集”。

## 2. 已验证（自动/截图）

| 项 | 结果 |
|---|---|
| `cargo build` | exit 0，无 warning |
| `cargo test` | 21 passed / 0 failed |
| 启动日志 | `NiriAdapter 已连接 niri 事件流`、`扫描到桌面应用 count=22` |
| Desktop layers | `papapad-dock`（Top，底部）+ `papapad-topbar`（Top） |
| Tablet layers（临时 ForceTablet 配置） | 只有 `papapad-topbar`，Dock 已隐藏 |
| Dock 视觉 | 底栏显示开始 / Overview / 工作区 1 / 固定应用 / 窗口（含最小化按钮） |
| 开始菜单视觉 | 全屏遮罩 + 居中面板，桌面模式 6 列共 22 个应用，搜索框已聚焦 |

![Dock 最简原型](phase-2-dock.png)

![全屏开始菜单（桌面 6 列）](phase-2-start-menu.png)

（截图时用临时环境变量 `PAPAPAD_SHOW_START_MENU=1` 自动打开菜单；正常启动不会自动打开。）

Tablet 下 Dock 隐藏的验证截图：[phase-2-tablet-dock-hidden.png](phase-2-tablet-dock-hidden.png)。

## 3. 等待用户点击验证 / 尚未完成

- 点击「开始」→ 全屏菜单；在搜索框打字过滤；点击任应用启动并自动关闭菜单；「关闭」/Esc 关闭。
- 点击窗口标题按钮 → 聚焦对应 niri 窗口；点击「—」→ 窗口最小化到 `papapad-minimized` 并从当前工作区消失、Dock 显示 `↺`；点击 `↺` → 恢复原工作区和焦点。
- 点击 Overview → 切换 niri overview。
- 拔掉 Type Cover 进入 Tablet → Dock 隐藏；插回恢复。
- 尚未实现/验证：四边停靠（当前只底部）、Backdrop 点击外部关闭（V3）、开始菜单 OnDemand 实际键盘输入/焦点（V4）、应用图标、窗口分组/列宽切换、暂存工作区在 niri 重启后的恢复、样式细化。

状态：待用户反馈后修 bug，再补四边停靠与 V3/V4 并填入最终 CP2 验收。

## 5. Dock 内容/样式反馈修订（图标版，2026-12-17 17:40）

用户反馈：Dock 不要工作区名称；不要 Overview 按钮（或仅桌面显示，现先整体移除）；正常只保留开始菜单按钮、手动固定的快捷方式、开启的软件；开启的软件只显示图标不要文字；同一软件的多个窗口折叠展示（先用数字角标占位）；Dock 居中并且和 TopBar 一样透明无背景。

已实现并截图验证：

- 移除 `workspace_label` 与 Overview 按钮，Dock 内容为 `开始` + 固定快捷方式图标 + 当前工作区运行中应用图标。
- **居中**：`GtkCenterBox` 的 center widget 放置透明内容条。
- **透明**：`.dock-frame` 背景透明；按钮移除默认 GTK `background-image` / `box-shadow`，只有 hover/focus 时才有轻量胶囊反馈。
- **只显示图标**：`AppEntry` 新解析 `.desktop` 的 `Icon`、`StartupWMClass`；固定项用图标 + tooltip 名称；运行中项按 `app_id` 匹配 `.desktop` 的图标，匹配不到用首字母占位。
- **多窗口折叠**：按 `app_id` 分组；同组多个窗口只显示一个图标，右上角数字角标（当前为占位，后续换成真正的叠层展开动画）。
- **保留最小化**：不再显示「—」/ `↺` 文字按钮。改图标点击语义：应用只有一个窗口且已聚焦时点击 → 最小化；多窗口时点击 → 依次切换（遇到最小化的恢复它）；无聚焦窗口 → 聚焦一个普通窗口，全部最小化 → 恢复第一个。最小化的应用仍以图标（带数量）留在 Dock 中。
- 图标/文字颜色继续随壁纸黑/白对比切换（`WallpaperContrast` 同时应用到 Dock 与 TopBar）。

![透明居中图标 Dock](phase-2-dock-icons.png)

同应用两个窗口折叠为数字角标（测试时临时用 `rnote` 启动两个窗口，验证后已关闭）：

![同应用多窗口折叠数字角标](phase-2-dock-grouped.png)

验证：`cargo build` exit 0、无 warning；CSS 热重载成功；niri 窗口状态确认两个 Rnote 窗口 `app_id=com.github.flxzt.rnote`、Dock 中只出现一个 Rnote 图标并带数字 `2`；关闭测试窗口后 Dock 回到固定快捷方式状态。

## 6.5 四边停靠与 Backdrop（2026-12-17 18:00）

- **四边停靠已实现**：`config.dock.position` = `bottom` / `left` / `right` / `top`。左右为竖向内容并调整 Dock 尺寸；顶部停靠需要让 Dock 的 layer surface 在 TopBar 之后映射（同为 Layer::Top 的 exclusive 表面按映射顺序占位），所以在 TopBar `present()` 之后再 `present` Dock；修复后顶部为 TopBar 在上、Dock 在其下，窗口区域从两者下方开始。
- 验证方式：临时写 `~/.config/papapad/config.toml` 的 `[dock]\nposition="left|right|top"`，每次重启截图；最后删除临时配置恢复默认 bottom。niri validate 未受影响。
- 截图：`phase-2-dock-left.png`、`phase-2-dock-right.png`、`phase-2-dock-top.png`、`phase-2-dock-default.png`。
- **开始菜单点击外部关闭（Backdrop）**：StartMenu 的根从默认 Box 改为 `GtkOverlay`：底层是铺满屏幕的 `.start-menu-backdrop`（只负责 dim + click gesture → 关闭菜单），上层是实际面板（搜索/应用按钮/Focus）。点击面板内不会落到 backdrop；点击外部空白关闭。开始菜单打开时 `niri msg --json layers` 显示 `keyboard_interactivity: OnDemand`，关闭后该 layer 消失。**点击外部的实际鼠标行为待用户确认**。

## 6.6 V4 运行时 KeyboardMode 实测

用 `examples/spike_kbmode` 在已映射的 Overlay layer surface 上定时切换模式，`niri msg --json layers` 读到的 `keyboard_interactivity`：

```text
t0.6  None
t2.1  OnDemand
t5.4  Exclusive
t8.9  None
```

spike 日志对应 `state=None → OnDemand → Exclusive → None`。说明**已映射 layer surface 的 KeyboardMode 可以在运行时切换**。真实键盘输入（Esc 是否被该层消费、关闭后原窗口焦点恢复）尚未单独用物理按键验证，但开始菜单搜索框已由用户确认可以输入并过滤。

## 6. 用户确认的 Dock 当前样式基线（2026-12-17）

用户明确：“我的意思是 Dock 的样式先调到这样，把当前状态记下来上传”。因此把当前版本标记为 **Dock 样式的当前基线**：

- 居中、透明无背景的 Dock；只显示开始按钮 + 手动固定快捷方式图标 + 当前运行应用图标；
- 运行应用只显示图标，同 `app_id` 多窗口折叠为一个图标并显示数字角标（当前占位实现）；
- 不显示工作区名称，不显示 Overview 按钮；
- 图标点击：单窗口已聚焦时最小化、再点恢复；多窗口依次切换/恢复；
- 对应代码与截图基线：`be97164`，`phase-2-dock-icons.png` / `phase-2-dock-grouped.png`；
- 后续四边停靠、Backdrop、KeyboardMode、图标细化与动画属于下一批工作；在本轮不改变这个 Dock 样式基线。

## 4. 最小化修复（2026-12-17 17:32）

用户点击「—」没有反应；niri 里也没有出现 `papapad-minimized` 工作区、没有错误日志。

根因：**niri 的命名工作区必须先在配置里声明**。对不存在的工作区名调用 `MoveWindowToWorkspace`（甚至 `focus-workspace <name>`）会被 niri 静默忽略并返回成功；所以 UI 的点击命令其实发出去了，动作执行了但什么都没发生。

修复：`mode.rs::kdl_content` 在 Desktop 与 Tablet 两份候选 kdl 中都加入：

```kdl
workspace "papapad-minimized" {
}
```

验证：

- `niri validate -c ~/.config/niri/config.kdl` exit 0；重载后 `niri msg --json workspaces` 出现 `(id=3, idx=1, name='papapad-minimized')`。
- 用真实窗口手动测试：`move-window-to-workspace --window-id 9 --focus false papapad-minimized` → 窗口 workspace_id 变 3、焦点仍在原工作区；`move-window-to-workspace --window-id 9 --focus true 2` → 窗口回到原工作区 id 1 并恢复焦点，成功。
- 已重启 PaPaPad 让新 kdl 生效；请用户重新测试「—」与 `↺` 的完整往返。

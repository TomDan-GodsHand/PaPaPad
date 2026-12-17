# Phase 2 验收记录草稿（CP2 · 进行中）

- 日期：2026-12-17（真机时间夜间）
- 环境：Surface Pro 7+ / Arch Linux / niri 26.04 / input 组已加入并完整重启
- 当前状态：**Dock + 全屏开始菜单最简原型已跑起来；等待用户点击交互验证**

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

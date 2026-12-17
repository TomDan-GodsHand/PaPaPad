# Phase 3 验收记录草稿（CP3 · 进行中）

- 日期：2026-12-17
- 当前状态：**VkbdBridge 自动显隐已真机验证；手势引擎与控制中心尚未开始**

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

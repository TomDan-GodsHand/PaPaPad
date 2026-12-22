# 顶栏微调（2026-12-21）

## 改动
- **默认屏蔽网络/蓝牙托盘**：`topbar.tray_hidden_ids` 默认 `["nm-applet", "blueman"]`，TopBar 按 StatusNotifierItem 的 `Id`（去空白、忽略大小写）过滤；`reload-config` 发出的 `TrayHiddenIdsChanged` 即时生效。
- **托盘/消息极细分隔线**：顶部左簇在托盘与消息图标之间新增 `.topbar-cluster-separator`，1px 宽、12px 高、低透明度竖线；只有托盘簇与消息簇都有内容时显示。
- **电池图标加宽 2px**：`battery_area` 宽度 30 → 32px，电池主体 24.5 → 26.5px；内部电量填充与百分比数字随主体宽度自适应。

## 验证（2026-12-21 16:59，Surface Pro 7+，scale 1.75）
- `cargo check`、`cargo test`（35 passed）、`cargo build` 均通过。
- 重启主程序后左上只剩 Fcitx（键盘）和 FlClash 两个托盘项：`nm-applet`、`blueman` 默认已隐藏。
- 发送 D-Bus 测试通知后：FlClash 与 P 消息图标之间出现竖向细分隔线；关闭全部通知后分隔线隐藏（`papapad-final-no-notif.png` 的像素检测只剩两个托盘图标）。
- 截图像素测量：电池主体宽度 45 → 49 物理像素（约 +2 逻辑像素）；分隔线约 2 物理像素宽（1 逻辑像素抗锯齿）。
- 截图：[topbar-tweaks-2026-12-21.png](topbar-tweaks-2026-12-21.png)（含测试通知）。

## 追加修复：充电标识（2026-12-21 17:13）
- **问题**：`draw_battery_icon` 只在 `show_percentage == false` 时画闪电；默认显示百分比且充电时只剩绿色填充，没有充电标识。
- **修复**：显示百分比时把闪电（沿用原路径）画在数字左侧，闪电 + 间距 + 数字作为一组居中，仍能容纳 `100` 三位数；`show_percentage == false` 的居中闪电保持不变。
- **满电接电**：`backend/battery.rs` 增加 `external_power_online()` 读取非 BAT `power_supply` 的 `online`；`charging = status == "Charging" || 外接电源在线`，覆盖 `Full` / `Not charging`。新增单元测试 `external_power_online_detects_non_battery_online_node`。
- **验证**：Surface 当前 `AC offline`，用临时 `charging=true` 构建截图确认绿色电池内显示「⚡100」，闪电与数字均完整、居中；恢复真实代码重新构建并重启（`cargo test` 36 passed、`cargo check` / `cargo build` 通过）；放电态截图仍是原来的「100」无闪电。详见 [battery-charging-indicator-2026-12-21.png](battery-charging-indicator-2026-12-21.png)。
- **未验证**：真实插入充电器的物理充电瞬间（当前 `ADP1/online=0`）；后端在线检测逻辑由单元测试覆盖。

# PaPaPad GPUI Wayland LayerShell Spike

独立的 `gpui 0.3` + `gpui_platform 0.3` (`wayland`) 最小验证工程，用来在 **Surface Pro 7+ (Arch Linux + niri)** 上实测关键风险点，**不修改主程序 `Cargo.toml` 与 GTK4 实现**。

## 运行步骤

```bash
git fetch origin
git checkout spike/gpui-layershell
cd spikes/gpui-shell
cargo run --release
```

> 若提示缺少系统依赖，确认已安装 `wayland`、`libxkbcommon`、`fontconfig`、`vulkan-icd-loader` / `mesa` 开发包。

## 4 项重点验证

1. **`1.75x` 分数缩放清晰度 & 透明 Alpha 混合**
   - 运行 `niri msg layers`，确认出现 `papapad-gpui-topbar` 与 `papapad-gpui-dock`。
   - 观察顶栏、Dock 圆角玻璃底板和文字在 `1.75x` 下是否发虚、有没有黑边或 alpha 异常。
   - 点击顶部中央 **Dynamic Island** 在暗/亮主题之间切换，确认两个 surface 同步刷新。

2. **Desktop ↔ Tablet `exclusive_zone` 动态切换 / 闪烁**
   - 点击顶部右侧 **Dock: Desktop (64px)** 按钮（通过关闭/重开 Dock `WindowHandle` 切换 `exclusive_zone`）。
   - 观察窗口重排与 Dock 出现/消失是否闪烁或卡顿。

3. **触屏点击响应**
   - 用手指分别点击顶部 `Taps: N`、中央 `Dynamic Island`、以及底部 Dock 的 4 个胶囊按钮（`Start` / `Files` / `Browser` / `Term`），确认计数与高亮响应及时准确。

4. **空闲内存/资源占用与休眠唤醒稳定性**
   - 查看常驻内存：
     ```bash
     ps -o pid,rss,vsz,comm -p $(pgrep papapad-gpui-spike)
     ```
   - 执行一次 `systemctl suspend-then-hibernate` 唤醒后，确认两个 GPUI LayerShell surface 的 Vulkan 渲染是否正常恢复、有无白屏/黑屏/崩溃。

点击顶部右侧红色 **退出** 按钮即可退出 Spike。

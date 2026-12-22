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

## 实机测试结论（2026-12-22，Surface Pro 7+ / niri）

**结论：当前时间点暂时不适合从 `gtk4-rs` 迁移到 `gpui`，继续在 `main` 上维护 `gtk4-rs` 实现。**

在 Surface Pro 7+（`eDP-1` `2736x1824` @ `1.75x`）上实测了三个方案：

| 方案 | `wl_touch` 触屏 | 稳定性 | 稳态 RSS（2 空壳 surface） | 说明 |
| --- | --- | --- | ---: | --- |
| 上游 `gpui 0.3.0` | 无 | 稳 | ~122 MB | LayerShell、`1.75x` 缩放清晰度、透明混合、电源键熄屏/唤醒均通过，但 `gpui_platform_linux 0.3.0` 未绑定 `wl_touch`，触屏完全无效 |
| `xuckless/parallax`（`parallax-gpui 0.3.16-parallax.8`，Patch 0022） | 有 | **差** | ~127 MB | 点击有效，但 `velocity_tracker.rs:100` 对毫秒级时间戳抖动直接 `panic!`，栈展开销毁 EGL surface 时触发 `SIGSEGV`，不适合常驻外壳 |
| `denialwm/gpui-touch`（Zed monorepo fork） | 有 | 稳 | ~146 MB | 触屏稳定不崩、日志零报错；但需维护完整 Zed monorepo fork，仍缺少 `ext-session-lock-v1` 锁屏支持，且内存高于同期 GTK4 完整外壳（~121 MB） |

> 注：以上 RSS 均为 debug 构建实测值，仅供参考。


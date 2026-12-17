<p align="center">
  <img src="assets/logo.png" alt="PaPaPad" height="80" />
</p>

<h1 align="center">PaPaPad · 帕帕平板</h1>

<p align="center">
  <strong>专为 Surface Pro 7+ 打造的 Arch Linux + niri 原生平板系统桌面</strong><br>
  基于 Rust + GTK4 Layer Shell 从零演进一整套平板桌面界面，极低占用、原生触控、事件驱动。你的平板你做主。
</p>

<p align="center">
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-GTK4--rs-ea580c?logo=rust" alt="Rust" /></a>
  <img src="https://img.shields.io/badge/Wayland-niri-1793d1?logo=wayland" alt="niri" />
  <img src="https://img.shields.io/badge/UI-GTK4%20Layer%20Shell-4a86cf?logo=gtk" alt="GTK4" />
  <img src="https://img.shields.io/badge/OS-Arch%20Linux%20%2B%20linux--surface-1793d1?logo=archlinux" alt="Arch Linux" />
</p>

---

## 愿景与定位

`PaPaPad` 不只是一个状态栏或零散脚本，而是面向平板形态的**一整套自研桌面系统界面（Desktop Shell & System UI）**。

底层驱动与系统守护进程充分复用 Linux 成熟生态，所有用户直接触碰的桌面交互层都由 Rust + GTK4 按需自由生长、持续演进——不预先写死功能边界，随着日常平板使用场景逐步补全与重构。

---

## 技术底座

- **操作系统与内核**：Arch Linux + `linux-surface` + `iptsd`（触屏与 Surface Pen）+ `thermald`
- **Wayland 合成器**：`niri`（横向无限滚动平铺）+ `xwayland-satellite`
- **桌面界面框架**：`Rust` + `gtk4-rs` + `gtk4-layer-shell`（支持独立 CSS 样式热重载）
- **异步事件总线**：`tokio` + `niri-ipc`（窗口/工作区/显示输出）+ `zbus`（D-Bus 对接全部系统服务）
- **复用的成熟后台**：`NetworkManager`、`PipeWire + WirePlumber`、`BlueZ`、`UPower`、`iio-sensor-proxy`、`power-profiles-daemon`、`fcitx5` 等

---

## 演进方向（开放式，按需扩展）

- **系统桌面外壳（Shell Surfaces）**：状态栏、悬浮 Dock / 灵动岛、应用启动器、快捷控制中心、通知中心、OSD 浮窗、锁屏与电源菜单等一切系统级界面
- **平板原生交互**：触控手势、屏幕重力自动旋转、虚拟键盘联动、手写笔与高分屏自适应布局
- **系统设置与控制**：网络、蓝牙、音频、亮度、电源模式、显示与主题等统一管理界面
- **模块化自由生长**：按独立模块解耦，随时增减、替换或重构任意桌面子系统

---

## 文档

- [完整产品设计与技术架构规格书](docs/design.md)
- [架构底座与分阶段落地计划](docs/plan.md)
- [Surface Pro 7+ 完整安装与上手指南（实测验证）](docs/install.md)

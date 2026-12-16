<p align="center">
  <img src="assets/logo.png" alt="PaPaPad" height="80" />
</p>

<h1 align="center">PaPaPad · 帕帕平板</h1>

<p align="center">
  <strong>专为 Surface Pro 7+ 打造的 Arch Linux + niri 原生平板桌面 Shell</strong><br>
  纯 Rust + GTK4 Layer Shell 驱动，极低占用、原生触控、事件驱动。你的平板你做主。
</p>

<p align="center">
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-GTK4--rs-ea580c?logo=rust" alt="Rust" /></a>
  <img src="https://img.shields.io/badge/Wayland-niri-1793d1?logo=wayland" alt="niri" />
  <img src="https://img.shields.io/badge/UI-GTK4%20Layer%20Shell-4a86cf?logo=gtk" alt="GTK4" />
  <img src="https://img.shields.io/badge/OS-Arch%20Linux%20%2B%20linux--surface-1793d1?logo=archlinux" alt="Arch Linux" />
</p>

---

## 技术栈

- **操作系统与内核**：Arch Linux + `linux-surface` + `iptsd`（触屏与 Surface Pen）+ `thermald`
- **Wayland 合成器**：`niri`（横向无限滚动平铺）+ `xwayland-satellite`
- **自研 Shell 前端**：`Rust` + `gtk4-rs` + `gtk4-layer-shell`（CSS 样式热重载）
- **异步后端通信**：`tokio` + `niri-ipc`（窗口/工作区/旋转）+ `zbus`（D-Bus 对接系统服务）
- **复用系统后台**：`NetworkManager`、`PipeWire + WirePlumber`、`BlueZ`、`UPower`、`iio-sensor-proxy`、`power-profiles-daemon`、`fcitx5`、`wvkbd`

---

## 规划特性

<table>
<tr><td width="50%">

### 平板触控状态栏
- **实时工作区与窗口** — 通过 `niri-ipc` 事件流驱动，零轮询低功耗
- **一键平板入口** — 顶栏大按钮拉起/收起 `wvkbd` 虚拟键盘与 `niri` Overview
- **系统状态** — 电量、充电状态、Wi-Fi、蓝牙、音量与时间一览

### 下拉平板控制中心
- **大按钮快捷开关** — Wi-Fi、蓝牙、屏幕旋转锁、省电/平衡/性能档位
- **触控滑条** — 粗滑块调节屏幕亮度与系统音量
- **主题热重载** — 独立 GTK4 CSS 文件，改配色和圆角无需重编译

</td><td width="50%">

### 自动旋转与手势联动
- **重力感应自动旋转** — 通过 `zbus` 监听 `iio-sensor-proxy`，自动调用 `niri-ipc` 旋转屏幕
- **旋转锁定** — 控制中心一键锁定横屏/竖屏方向
- **OSD 浮窗** — 音量/亮度变化时自动弹出并淡出提示

### 极简低占用架构
- **单进程事件驱动** — `tokio` 后台监听 `niri-ipc` 与 `zbus`，通过 `async_channel` 推送到 GTK4 主线程
- **不重复造轮子** — 底层硬件、网络、音频、蓝牙、输入法全部交给成熟系统守护进程

</td></tr>
</table>

---

## 文档

- [完整架构设计与分阶段实施计划](docs/plan.md)

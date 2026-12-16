# PaPaPad — Surface Pro 7+ 平板化方案（Arch + `niri` + Rust/GTK4 自研 Shell）

> **项目仓库**：`https://github.com/TomDan-GodsHand/PaPaPad.git`

## 一、项目定位

**`PaPaPad`**（延续个人 `MyMyMyself`、`LeLeLedger`、`TaTaTask`、`ConConConfig`、`OvOvOvertime` 命名体系）：专为 Surface Pro 7+ 打造的 Arch Linux + `niri` + Rust/GTK4 原生平板桌面 Shell 与系统配置项目。

---

## 二、系统整体架构

后台脏活累活全交给成熟守护进程，前台交互与平板联动全部收敛到 **单进程 Rust Shell** 中：

```mermaid
flowchart TD
    HW["Surface Pro 7+ 硬件层 (Intel 11th Gen / AX201 / 触屏与笔 / 重力感应)"]
    KERN["内核与驱动层: Arch Linux + linux-surface + iptsd + thermald"]

    subgraph DAEMONS["成熟后台守护层 (直接复用，不重复造轮子)"]
        NM["NetworkManager (Wi-Fi / VPN)"]
        PW["PipeWire + WirePlumber (音频)"]
        BT["BlueZ (蓝牙)"]
        UP["UPower + power-profiles-daemon (电量/性能)"]
        IIO["iio-sensor-proxy (重力感应)"]
        PORTAL["xdg-desktop-portal-gnome/gtk + polkit-gnome + fcitx5"]
    end

    COMP["Wayland 合成器: niri + xwayland-satellite + swayidle + gtklock + wvkbd"]

    subgraph SHELL["PaPaPad 自研 Rust 平板 Shell (单进程低占用)"]
        TOKIO["tokio 异步运行时 (后台事件循环)"]
        IPC["niri-ipc (窗口 / 工作区 / 屏幕旋转)"]
        DBUS["zbus (D-Bus 监听网络 / 电量 / 蓝牙 / 重力)"]
        CH["async_channel (线程安全状态推送)"]
        GTK["GTK4 主线程: gtk4-rs + gtk4-layer-shell"]
        UI["平板 UI: 顶栏 / 下拉控制中心 / 虚拟键盘按钮 / OSD / 自动旋转"]
    end

    HW --> KERN
    KERN --> DAEMONS
    KERN --> COMP
    COMP <--> IPC
    DAEMONS <--> DBUS
    IPC --> TOKIO
    DBUS --> TOKIO
    TOKIO --> CH
    CH --> GTK
    GTK --> UI
```

---

## 三、分阶段实施路线

### 阶段 1：Arch 基础骨架安装（Ventoy Live）
1. **UEFI 设置**：关机 → 按住音量加（+）+ 电源键进 UEFI → 关闭 `Secure Boot` → 从 Ventoy U 盘启动 Arch ISO（Normal mode，失败则 GRUB2 mode）。
2. **连网与调字体**：
   ```bash
   setfont ter-132b
   iwctl
   # 在 iwd 中依次执行：
   # station wlan0 scan
   # station wlan0 get-networks
   # station wlan0 connect "你的WiFi名"
   ```
3. **运行 `archinstall`**（全盘清空单系统）：
   - **Disk**：全盘自动分区（推荐 `btrfs` + 默认子卷，或 `ext4`）
   - **Bootloader**：`systemd-boot`（简单轻量）或 `GRUB`
   - **Profile**：选 `Minimal`（保持最干净）
   - **Audio**：`PipeWire`
   - **Network**：`Use NetworkManager`
   - **Additional packages**：`git base-devel vim network-manager-applet intel-ucode linux-firmware`

---

### 阶段 2：Surface 硬件适配与 `niri` 最小桌面启动
重启进新系统后，依次完成硬件与图形底座：

1. **安装 `linux-surface` 内核与触屏服务**：
   ```bash
   curl -s https://raw.githubusercontent.com/linux-surface/linux-surface/master/pkg/keys/surface.asc | sudo pacman-key --add -
   sudo pacman-key --finger 56C464BAAC421453
   sudo pacman-key --lsign-key 56C464BAAC421453
   ```
   在 `/etc/pacman.conf` 末尾添加：
   ```ini
   [linux-surface]
   Server = https://pkg.surfacelinux.com/arch/
   ```
   安装并启用服务：
   ```bash
   sudo pacman -Syu linux-surface linux-surface-headers iptsd thermald iio-sensor-proxy power-profiles-daemon upower bluez bluez-utils brightnessctl
   sudo systemctl enable --now iptsd thermald iio-sensor-proxy power-profiles-daemon bluetooth
   ```
   更新引导（如用 `systemd-boot`，添加指向 `vmlinuz-linux-surface` / `initramfs-linux-surface.img` 的启动项；如用 GRUB 则 `sudo grub-mkconfig -o /boot/grub/grub.cfg`）后重启。

2. **安装 `niri` + GTK4 开发与运行环境**：
   ```bash
   sudo pacman -S niri xwayland-satellite xdg-desktop-portal-gnome xdg-desktop-portal-gtk \
     polkit-gnome gnome-keyring swayidle gtklock swww wl-clipboard libnotify \
     gtk4 gtk4-layer-shell rustup pkgconf \
     ghostty firefox nautilus rnote loupe papers \
     fcitx5 fcitx5-chinese-addons fcitx5-gtk fcitx5-configtool \
     noto-fonts noto-fonts-cjk noto-fonts-emoji ttf-jetbrains-mono-nerd
   ```
   *(注：`wvkbd` 虚拟键盘在装完 AUR 助手 `paru` 后安装：`paru -S wvkbd`)*

3. **`niri` 高分屏初始配置（`~/.config/niri/config.kdl`）**：
   Surface Pro 7+ 屏幕为 `2736×1824`，建议先设 `scale 1.75` 或 `2.0`，字体和触控目标大小最舒适。

---

### 阶段 3：Rust 平板 Shell 工程设计

#### 推荐目录结构
```text
PaPaPad/
├── assets/
│   ├── logo.png            # PaPaPad 书法文字图标
│   ├── icon.png            # PaPaPad 应用图标 (512x512)
│   └── favicon.png         # 小尺寸图标 (192x192)
├── docs/
│   └── plan.md             # 本架构与实施计划文档
├── Cargo.toml
├── style/
│   └── main.css            # GTK4 CSS（改配色/圆角/动画支持热加载，不用重编译）
└── src/
    ├── main.rs             # 启动 tokio 后台线程 + GTK4 主循环
    ├── state.rs            # 全局事件枚举 (AppEvent) 与通道定义
    ├── backend/
    │   ├── niri.rs         # niri-ipc: 监听工作区/窗口 + 发送旋转/切换指令
    │   ├── sensor.rs       # zbus: 监听 iio-sensor-proxy 自动旋转屏幕
    │   ├── battery.rs      # zbus: UPower 电量 + power-profiles-daemon
    │   ├── network.rs      # zbus: NetworkManager Wi-Fi 状态与切换
    │   ├── bluetooth.rs    # zbus: BlueZ 开关与设备状态
    │   └── audio.rs        # 调 wpctl 或 pipewire 绑定控制音量
    └── ui/
        ├── bar.rs          # 顶部触控状态栏 (Layer::Top, 预留 exclusive_zone)
        ├── control.rs      # 右上角下拉平板控制中心 (Layer::Overlay)
        └── osd.rs          # 音量/亮度浮窗 (Layer::Overlay, 自动淡出)
```

#### 核心 `Cargo.toml` 依赖
```toml
[dependencies]
gtk4 = { version = "0.9", features = ["v4_14"] }
gtk4-layer-shell = "0.4"
tokio = { version = "1", features = ["rt-multi-thread", "macros", "sync", "time", "process"] }
niri-ipc = "25"          # 与系统安装的 niri 版本保持一致
zbus = { version = "5", default-features = false, features = ["tokio"] }
async-channel = "2"
```

#### 关键架构避坑：GTK4 主循环 与 `tokio` 协作模式
> [!IMPORTANT]
> GTK4 控件**必须在主线程（GLib MainLoop）操作**，而 `niri-ipc` 和 `zbus` 跑在 `tokio` 异步线程池中。最稳的写法是**单向事件通道**：
> 1. 后台开一个 `tokio::runtime::Runtime` 线程，跑 `niri-ipc` 事件流和 `zbus` 信号监听，把变化封装成 `AppEvent` 发进 `async_channel::Sender`。
> 2. GTK4 主线程用 `glib::spawn_future_local` 异步 `recv()` 这个 channel，收到 `AppEvent` 后直接更新 GTK4 控件。
> 3. 点 UI 按钮时，把操作指令发给另一个 `tokio::sync::mpsc` 通道去异步执行（如切换 Wi-Fi、旋转屏幕、拉起 `wvkbd`），UI 永不卡顿。

---

### 阶段 4：按 MVP 迭代平板界面
1. **MVP 1（最小可用顶栏）**：显示工作区（`niri-ipc`）、时间、电量（`zbus` → `UPower`）、一个大按钮一键开关虚拟键盘（`wvkbd`）+ 一个按钮进入 `niri` Overview。
2. **MVP 2（平板自动旋转）**：在 `backend/sensor.rs` 用 `zbus` 监听 `net.hadess.SensorProxy` 的 `AccelerometerOrientation` 属性变化，自动通过 `niri-ipc` 发送 `Action::OutputTransform` 旋转 `eDP-1`（并加一个“锁定旋转”开关）。
3. **MVP 3（下拉平板控制中心）**：点顶栏右侧弹出 `Layer::Overlay` 面板，做大圆角开关（Wi-Fi、蓝牙、旋转锁、省电/性能档位）+ 音量/亮度大滑条。
4. **MVP 4（润色体验）**：给 `style/main.css` 加文件监听热重载（改样式不用重新 `cargo build`）、补上音量/亮度 OSD 浮窗与通知中心。

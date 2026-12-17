# PaPaPad 系统底层与运行时底座设计（System Foundation）

> 本文档定义 **PaPaPad（帕帕平板）** 在 Surface Pro 7+（Arch Linux + `linux-surface` + `niri 26.04`）上的**完整系统底层架构**，涵盖硬件与内核设备抽象、Wayland / Layer Shell 合成器协议、`niri-ipc` 双通道机制、D-Bus 系统/会话总线契约、音频与虚拟键盘底层控制、会话启动编排及容错降级策略。
>
> 关联文档：[产品总体规格](design.md) · [组件架构与交互协议](component-architecture.md) · [组件界面设计规范](ui-spec.md) · [真机安装指南](install.md)

---

## 一、全栈分层拓扑

`PaPaPad` 遵循 **“内核与成熟系统守护进程负责驱动和协议栈，单进程 Rust Shell 负责状态收敛与原生交互界面”** 的设计哲学，全系统自下而上分为五层：

```mermaid
flowchart TB
    subgraph L1["L1 · Surface Pro 7+ 硬件层"]
        CPU["Intel 11th Gen Tiger Lake + Iris Xe (eDP-1 2736×1824 3:2)"]
        SAM["Surface Aggregator Module (SAM 嵌入式控制器 / 热管理 / 姿态开关)"]
        TOUCH["Intel Precise Touch & Stylus (10 点触控 + Surface Pen MPP 2.0)"]
        PERIPH["Type Cover 磁吸键盘 · Intel AX201 (Wi-Fi 6 / BT 5.2) · IIO 重力计与光感"]
    end

    subgraph L2["L2 · Linux 内核与设备节点层 (linux-surface)"]
        DRM["DRM/KMS (i915/xe) + sysfs intel_backlight"]
        EVDEV["evdev / udev (/dev/input/event* · SW_TABLET_MODE · HID 热插拔)"]
        IPTSD["iptsd@.service (触屏去噪 / 防误触 / 压感笔虚拟输入节点)"]
        IIOK["Industrial I/O (IIO 加速度计驱动) + thermald"]
    end

    subgraph L3["L3 · 系统与会话守护进程层 (Systemd & D-Bus)"]
        SYSBUS["System D-Bus: NetworkManager · BlueZ · UPower · PPD · iio-sensor-proxy · systemd-logind"]
        AUDIO["多媒体服务: PipeWire + WirePlumber"]
        SESS["会话协同: fcitx5 (input-method-v2) · xdg-desktop-portal · polkit-agent · gnome-keyring"]
    end

    subgraph L4["L4 · Wayland 合成器与配套图形守护层"]
        NIRI["niri 26.04 (纵向工作区 + 横向无限滚动列 + Overview + Layer Shell + IPC Socket)"]
        XWAY["xwayland-satellite (按需 X11 兼容)"]
        AUX["awww-daemon (壁纸) · swayidle + gtklock (空闲与锁屏) · wvkbd-mobintl (虚拟键盘后端)"]
    end

    subgraph L5["L5 · PaPaPad 单进程桌面外壳 (Rust + Tokio + GTK4 Layer Shell)"]
        BACK["Tokio 异步适配层: niri-ipc / zbus / evdev / udev / wpctl / kdl 生成器"]
        CORE["状态内核: AppState + FormFactor 双态引擎 + 单向事件通道"]
        UI["GTK4 Layer Shell 界面层: TopBar + DynamicIsland + SmartDock + StartMenu + ControlCenter + NotifyCenter"]
    end

    L1 --> L2 --> L3 --> L4 --> L5
    L2 <--> BACK
    L3 <--> BACK
    L4 <--> BACK
    BACK <--> CORE <--> UI
```

---

## 二、硬件与内核输入底座（`linux-surface` + `evdev` + `udev`）

### 1. 关键硬件设备节点映射

| 硬件能力 | 内核驱动 / 服务 | 用户态访问接口 | `PaPaPad` 访问方式与权限要求 |
|---|---|---|---|
| **屏幕输出 (`eDP-1`)** | `i915` (`drm/kms`) | Wayland Output / `niri-ipc` | `2736×1824@60Hz`，默认 `scale 1.75`（逻辑 `1563×1042`）或 `2.0`（逻辑 `1368×912`） |
| **屏幕背光** | `intel_backlight` | `/sys/class/backlight/intel_backlight/` | `inotify` 监听 `actual_brightness`；通过 `logind.Session.SetBrightness` 免提权写入（`brightnessctl` 兜底） |
| **平板姿态开关** | `surface_aggregator_tabletsw` / `soc_button_array` | `/dev/input/event*` (`EV_SW` / `SW_TABLET_MODE = 0x01`) | `evdev` 只读监听；需用户处于 `input` 组 |
| **Type Cover 与外接键盘** | `hid-multitouch` / `usbhid` / `uhid` (BT) | `udev` `input` 子系统（`ID_INPUT_KEYBOARD=1`） | `udev` 枚举存量设备 + `MonitorSocket` 监听 `add` / `remove` 事件 |
| **10 点触控屏** | `ipts` + `iptsd@.service` | `/dev/input/event*` (`ID_INPUT_TOUCHSCREEN=1`) | **非独占只读**打开（严禁 `EVIOCGRAB`），与 `niri` 并行读取 MT 多指帧 |
| **Surface Pen 手写笔** | `iptsd@.service` | `/dev/input/event*` (`ID_INPUT_TABLET=1`) | 由 `niri` / GTK4 原生分发至 `rnote` 等应用；后续可扩展笔快捷键唤醒速记 |
| **物理音量键 / 电源键** | `soc_button_array` | `niri` 键绑定 / `systemd-logind` | 音量键经 `WirePlumber` 变更音量 → 触发 `PaPaPad` 灵动岛 OSD；短按电源键锁屏/息屏 |
| **重力加速度计** | `hid_sensor_accel_3d` | `iio-sensor-proxy` (System D-Bus) | `zbus` 订阅 `AccelerometerOrientation`，无需直接读 `/sys/bus/iio` |

### 2. 非抢占式触控采样原理（关键避坑）

在 Wayland 架构下，`niri` 通过 `libinput` 读取触摸屏设备节点并向应用窗口派发 `wl_touch` 事件。`PaPaPad` 的触控手势引擎（`backend/gesture.rs`）必须满足**零干扰**原则：

1. **禁止 `EVIOCGRAB`**：打开 `/dev/input/eventX` 时仅使用 `O_RDONLY | O_NONBLOCK`，绝不调用 `ioctl(EVIOCGRAB)`，确保 `niri` 与所有应用正常接收触摸事件。
2. **Linux Multitouch Protocol B 状态跟踪**：
   - 解析 `ABS_MT_SLOT`、`ABS_MT_TRACKING_ID`（`>= 0` 为按下，`-1` 为抬起）、`ABS_MT_POSITION_X`、`ABS_MT_POSITION_Y`，在每个 `SYN_REPORT` 帧结算当前活动触点集合。
3. **屏幕旋转坐标归一化**：
   - 内核 `evdev` 报出的是物理面板原始坐标（`0..max_x`, `0..max_y`）。`gesture.rs` 订阅当前 `eDP-1` 的旋转变换（`Normal` / `90°` / `180°` / `270°`），在判断“底边/左边缘/右上角/左上角”前先将物理坐标旋转映射到**当前逻辑屏幕方向坐标系**，确保竖屏或倒置持握平板时边缘手势依然精准对应视觉边缘。
4. **权限缺失容错**：
   - 若用户尚未执行 `usermod -aG input $USER` 导致打开 `/dev/input/event*` 返回 `EACCES`，仅记录 `tracing::warn!` 并发送 `AppEvent::SubsystemDegraded { module: "gesture", reason }`，状态栏/控制中心照常可用，**严禁 `panic!` 或阻塞进程启动**。

### 3. 双态硬件判定算法（`ModePolicy::Auto`）

`backend/mode.rs` 维护三类硬件信号源，经 `300ms` 滑动防抖窗口合成最终 `FormFactor`：

```text
输入源 S1: SW_TABLET_MODE 硬件开关 (Some(true = 平板态) | Some(false = 笔记本态) | None)
输入源 S2: Surface Type Cover 键盘枚举计数 (type_cover_present: bool)
输入源 S3: 外接 USB / 蓝牙物理键盘枚举计数 (external_kbd_count: usize, 过滤虚拟设备与电源按钮)

判定公式:
1. 若 external_kbd_count > 0            => FormFactor::Desktop
2. 否则若 S1 == Some(true)              => FormFactor::Tablet   (Type Cover 被反折到背面或拔除)
3. 否则若 type_cover_present            => FormFactor::Desktop  (Type Cover 正常展开吸附)
4. 否则                                  => FormFactor::Tablet   (无任何物理键盘连接)
```

> [!TIP]
> **为什么必须过滤虚拟键盘设备？** `udev` 中 `power-button`、`video-bus` 以及 `wvkbd` 虚拟输入设备也可能带有 `EV_KEY` 属性。枚举 `external_kbd_count` 时必须同时校验：`ID_INPUT_KEYBOARD == "1"`、排除虚拟路径（`/devices/virtual/`）、排除 `soc_button_array` / `SurfacePro3_button` 等系统按键节点，避免虚拟键盘弹出把系统误判回桌面模式。

---

## 三、Wayland 与 `niri 26.04` 合成器协议底座

### 1. `zwlr_layer_shell_v1` 层级与焦点契约

`PaPaPad` 所有桌面界面均为 `gtk4::ApplicationWindow`，在 `realize` 之前通过 `gtk4_layer_shell` 初始化为 Wayland Layer Surface。各层在 `niri` 中的 Z 轴叠放顺序如下：

| Wayland Layer（自底向上） | 用途定位 | `PaPaPad` 归属组件 | 与 `niri` Overview 的关系 |
|---|---|---|---|
| `Layer::Background` | 桌面静态/动态壁纸 | 交由外部 `awww-daemon` 渲染 | 在 Overview 中作为背景缩放/虚化 |
| `Layer::Bottom` | 桌面小组件（预留） | P3 桌面时钟/日程卡片（规划） | 位于普通应用窗口下方 |
| *（普通 `xdg_toplevel` 窗口）* | 用户应用窗口 | Firefox / Ghostty / Rnote / Nautilus 等 | 受 `niri` 无限滚动列排布与 CSD 控制 |
| `Layer::Top` | 常驻桌面外壳栏 | `TopBar`（含收起态灵动岛）、Desktop 态常驻 `SmartDock` | `exclusive_zone > 0` 挤压应用可用区 |
| `Layer::Overlay` | 模态浮层、手势呼出面板、OSD | 展开态灵动岛卡片、Tablet 态滑出 `SmartDock`、`StartMenu`、`ControlCenter`、`NotifyCenter`、电源确认框、边缘手势指示条 | 浮动于全屏窗口与普通顶层之上，`exclusive_zone = 0` |

**键盘焦点策略（`KeyboardMode`）铁律**：
- **被动展示与纯点击面**（`TopBar`、灵动岛 OSD、`SmartDock`、平板无搜索态面板）：一律设为 `KeyboardMode::None`，点击按钮绝不抢夺当前终端/编辑器的输入焦点。
- **含文本输入或快捷键导航的弹出层**（Desktop 态 `StartMenu` 搜索框、Wi-Fi 密码输入框）：在弹出瞬间动态切为 `KeyboardMode::OnDemand`（或 `Exclusive` 支持 `Esc` 退出），关闭时立即恢复 `KeyboardMode::None`。

### 2. `niri-ipc` 双 Socket 异步通信模型

`niri` 启动后通过环境变量 `$NIRI_SOCKET` 暴露 Unix Domain Socket。`backend/niri.rs` 建立**读写分离的双连接架构**：

```mermaid
sequenceDiagram
    participant Niri as niri ($NIRI_SOCKET)
    participant StreamTask as Tokio: NiriEventReader
    participant CmdTask as Tokio: NiriActionClient
    participant Store as GTK4: AppState

    StreamTask->>Niri: 连接 #1: 发送 Request::EventStream
    Niri-->>StreamTask: Reply::Ok(Handled) + 初始全量快照事件
    loop 持续推送 (零轮询)
        Niri-->>StreamTask: WorkspacesChanged / WindowsChanged / WindowFocusChanged / OverviewOpenedOrClosed
        StreamTask->>Store: async_channel::send(AppEvent::NiriSnapshotUpdated)
    end

    Store->>CmdTask: mpsc::send(AppCommand::NiriFocusWindow(id))
    CmdTask->>Niri: 连接 #2: Request::Action(FocusWindow { id })
    Niri-->>CmdTask: Reply::Ok(Handled)
    Niri-->>StreamTask: WindowFocusChanged { id }
```

- **列序感知（Column-Order Reconstruction）**：
  - `niri-ipc` `Window` 结构携带 `workspace_id` 与 `layout.pos_in_scrolling_layout: Option<(usize, usize)>`（`(列索引 col_idx, 列内行索引 tile_idx)`）。
  - `backend/niri.rs` 按 `(col_idx ASC, tile_idx ASC)` 排序当前工作区窗口：相同 `col_idx` 的多个窗口会自动聚合为一个**列组（Column Stack）**，供 `SmartDock` 渲染从左到右严格对齐屏幕物理位置的应用条带与叠层角标。
- **暂存最小化工作区（`papapad-minimized`）**：
  - 用户在 `~/.config/niri/config.kdl` 中声明命名工作区 `workspace "papapad-minimized"`（若未预声明，`PaPaPad` 自动回退至动态末尾工作区并按 `WindowId` 集合追踪）。
  - 执行“最小化”时，记录 `MinimizedRecord { window_id, origin_workspace_id }`，调用 `MoveWindowToWorkspace { window_id, reference: WorkspaceReferenceArg::Name("papapad-minimized"), focus: false }`。
  - 执行“恢复”时，调用 `MoveWindowToWorkspace` 移回当前活动工作区并调用 `FocusWindow { id: window_id }`。

### 3. `papapad-mode.kdl` 原子生成与热重载

为了实现桌面模式带原生标题栏（`0.5` 列宽）与平板模式无标题栏满宽（`prefer-no-csd` + `1.0` 列宽）的无缝切换：

1. **宿主配置锚点**：`~/.config/niri/config.kdl` 末尾仅需一行：
   ```kdl
   include "papapad-mode.kdl"
   ```
2. **原子覆写流程**：
   - 先渲染目标内容至同目录临时文件 `~/.config/niri/.papapad-mode.kdl.tmp`。
   - 调用 `niri validate -c ~/.config/niri/config.kdl`（测试合并有效性，若临时校验则校验主配置）；校验通过后调用 `std::fs::rename` 原子替换 `papapad-mode.kdl`。
   - `niri` 内置文件监控会自动热重载 `include` 文件；`PaPaPad` 同步兜底发送 `Request::Action(Action::LoadConfigFile)` 并监听 `Event::ConfigLoaded { failed: false }` 确认生效。

| 模式 | 生成的 `~/.config/niri/papapad-mode.kdl` 内容 |
|---|---|
| **`FormFactor::Desktop`** | `// Managed by PaPaPad - DO NOT EDIT`<br>`layout { default-column-width { proportion 0.5; } }` |
| **`FormFactor::Tablet`** | `// Managed by PaPaPad - DO NOT EDIT`<br>`prefer-no-csd`<br>`layout { default-column-width { proportion 1.0; } }` |

---

## 四、D-Bus 系统总线与会话总线全景契约

`PaPaPad` 统一使用纯 Rust 异步实现 `zbus`（开启 `tokio` feature，禁用默认 `async-io`），绝不混入同步阻塞 D-Bus 调用。

### 1. System Bus（系统级硬件与守护进程）

| 模块 | 服务名 (`Bus Name`) | 核心对象路径 & 接口 | 订阅属性 / 信号 | 调用控制方法 |
|---|---|---|---|---|
| **网络 (`network.rs`)** | `org.freedesktop.NetworkManager` | `/org/freedesktop/NetworkManager`<br>`org.freedesktop.NetworkManager`<br>`...AccessPoint` / `...Settings` | `State`, `WirelessEnabled`, `PrimaryConnection`, 当前 AP 的 `Ssid` 与 `Strength` | `Set(WirelessEnabled)`, `ActivateConnection`, `AddAndActivateConnection`, `RequestScan` |
| **蓝牙 (`bluetooth.rs`)** | `org.bluez` | `/` (`ObjectManager`)<br>`/org/bluez/hci0` (`Adapter1`)<br>`.../dev_XX` (`Device1`) | `InterfacesAdded/Removed`, `Adapter1.Powered`, `Device1.{Connected, Name, Icon, Paired}` | `Set(Adapter1.Powered)`, `StartDiscovery`/`StopDiscovery`, `Device1.Connect`/`Disconnect` |
| **电池 (`battery.rs`)** | `org.freedesktop.UPower` | `/org/freedesktop/UPower/devices/DisplayDevice`<br>`org.freedesktop.UPower.Device` | `Percentage`, `State` (充电/放电/满电), `TimeToEmpty`, `TimeToFull`, `IsPresent` | 只读监听 |
| **电源档位 (`battery.rs`)** | `org.freedesktop.UPower.PowerProfiles`<br>*(兼容旧名 `net.hadess.PowerProfiles`)* | `/org/freedesktop/UPower/PowerProfiles`<br>*(或 `/net/hadess/PowerProfiles`)* | `ActiveProfile` (`power-saver` / `balanced` / `performance`), `Profiles` | `Set(ActiveProfile)` |
| **重力感应 (`sensor.rs`)** | `net.hadess.SensorProxy` | `/net/hadess/SensorProxy`<br>`net.hadess.SensorProxy` | `HasAccelerometer`, `AccelerometerOrientation` (`normal` / `bottom-up` / `left-up` / `right-up`) | 平板模式进入时 `ClaimAccelerometer()`；切回桌面或锁定时 `ReleaseAccelerometer()` 省电 |
| **会话与背光 (`session.rs`)** | `org.freedesktop.login1` | `/org/freedesktop/login1`<br>`/org/freedesktop/login1/session/auto` | `PrepareForSleep(bool)`（休眠前自动锁屏并收起浮层） | `Session.Lock()`, `Manager.Suspend(true)`, `Manager.Reboot(true)`, `Manager.PowerOff(true)`, `Session.SetBrightness(...)` |

### 2. Session Bus（用户会话、输入法、媒体与通知）

| 模块 | 服务名 (`Bus Name`) | 核心对象路径 & 接口 | 角色与数据流向 |
|---|---|---|---|
| **虚拟键盘桥接 (`vkbd.rs`)** | `org.fcitx.Fcitx5` + `org.papapad.FcitxWatcher` | `/controller` (`org.fcitx.Fcitx.Controller1`) 及轻量事件桥 | **客户端监听**：捕获输入上下文 FocusIn / FocusOut 与 InputMethod 激活状态，驱动平板模式虚拟键盘显隐（不碰 `input-method-v2`） |
| **媒体卡片 (`audio.rs`)** | `org.mpris.MediaPlayer2.*` | `/org/mpris/MediaPlayer2`<br>`org.mpris.MediaPlayer2.Player` | **客户端监听与控制**：通过 `NameOwnerChanged` 动态跟踪活动播放器，订阅 `PlaybackStatus`、`Metadata`（标题/歌手/封面 URL），调用 `PlayPause` / `Next` / `Previous` |
| **桌面通知 (`notifications.rs`)** | `org.freedesktop.Notifications` | `/org/freedesktop/Notifications`<br>`org.freedesktop.Notifications` | **`PaPaPad` 作为服务端导出**：实现 `Notify`、`CloseNotification`、`GetCapabilities`、`GetServerInformation`，发出 `NotificationClosed` 与 `ActionInvoked` 信号，原生替代 `mako` |
| **暗色偏好同步 (`theme.rs`)** | `org.freedesktop.portal.Desktop` | `/org/freedesktop/portal/desktop`<br>`org.freedesktop.portal.Settings` | **双向联动**：读取/同步 `org.freedesktop.appearance` `color-scheme`（结合 `gsettings set org.gnome.desktop.interface color-scheme`），让 Firefox / Nautilus 跟随 `PaPaPad` 亮暗切换 |

---

## 五、音频、背光与虚拟键盘底层执行链路

### 1. 音频管线（`PipeWire` + `WirePlumber`）
- **状态同步**：后台启动长生命周期订阅任务（监听 `pactl subscribe` 的 `sink` 事件流或 PipeWire 原生 socket），每当物理音量键、耳机插拔或应用改变音量时，在 `10ms` 内调用 `wpctl get-volume @DEFAULT_AUDIO_SINK@` 解析音量浮点值（转换为 `0..=150` 整数百分比）与 `[MUTED]` 标志，推送 `AppEvent::AudioUpdated` 唤醒灵动岛 OSD。
- **控制写入**：UI 滑块拖动做 `30ms` 节流，调用 `wpctl set-volume -l 1.5 @DEFAULT_AUDIO_SINK@ <pct>%` 及 `wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle`。

### 2. 屏幕背光管线（`intel_backlight`）
- **状态读取**：读取 `/sys/class/backlight/intel_backlight/max_brightness` 与 `actual_brightness`，使用 `notify` / `inotify` 监听 `actual_brightness` 变化，实时映射到 `1%..=100%`（最低限制 `1%`，防止触屏误拖到 `0%` 纯黑屏无法找回滑块！）。
- **免 `sudo` 写入**：优先通过 System D-Bus 调用 `org.freedesktop.login1.Session.SetBrightness("backlight", "intel_backlight", raw_val)`；若当前会话无 `logind` 席位（如嵌套测试环境），自动回退至 `brightnessctl set <pct>%`。

### 3. `wvkbd-mobintl` 常驻热唤醒协议（`<10ms` 零闪烁弹出）
如果每次点击输入框都冷启动 `wvkbd-mobintl` 进程，会有 `120–250ms` 的字体加载与表面创建延迟。`PaPaPad` 采用**预热常驻 + POSIX 信号控制**机制：
1. `PaPaPad` 启动后以 `--hidden` 参数在后台拉起受监管的 `wvkbd-mobintl` 子进程（配色与字体参数对齐 `PaPaPad` 当前亮/暗主题，高度设为横屏 `280` 或竖屏 `340`）。
2. 当 `FormFactor::Tablet` 且收到 `fcitx5` 输入框获焦信号时，向子进程发送 **`SIGUSR1`**（立即映射 Layer Surface 滑出显示）。
3. 当收到失焦信号或切回 `FormFactor::Desktop` 时，发送 **`SIGUSR2`**（立即隐藏 Layer Surface，释放屏幕空间）。
4. 当屏幕发生横竖屏旋转或主题亮暗切换时，平滑重启后台 `--hidden` 子进程以应用新的高度与配色参数。
5. 整个机制被封装在 `trait VirtualKeyboardBackend` 之后，未来替换为 `PaPaPad` 自研 GTK4 Layer Shell 虚拟键盘时上层状态机零改动。

---

## 六、会话生命周期与周边生态编排

一套完整的平板桌面不仅有状态栏与 Dock，还必须明确登录、壁纸、锁屏、权限认证与空闲休眠的协作边界：

```mermaid
flowchart LR
    BOOT["UEFI -> systemd-boot -> linux-surface"] --> LOGIN["TTY / greetd 登录"]
    LOGIN --> NIRI_SESS["niri-session (systemd --user graphical-session.target)"]

    NIRI_SESS --> PAPA["papapad.service (核心桌面外壳)"]
    NIRI_SESS --> AWWW["awww-daemon (壁纸渲染 Layer::Background)"]
    NIRI_SESS --> FCITX["fcitx5 -d (中文输入法守护)"]
    NIRI_SESS --> POLKIT["polkit-gnome-authentication-agent-1 (提权弹窗)"]
    NIRI_SESS --> IDLE["swayidle (空闲熄屏 -> gtklock -> systemctl suspend)"]
    NIRI_SESS --> XWAY["xwayland-satellite (按需 X11 桥接)"]
```

### 外部协同组件职责边界表

| 系统场景 | 选用组件 | 与 `PaPaPad` 的协作接口 |
|---|---|---|
| **桌面壁纸** | **`awww` / `awww-daemon`** *(Arch 新包名，替代旧 `swww`)* | `PaPaPad` 读取 `~/.config/papapad/config.toml` 中的壁纸路径，支持在主题亮/暗切换时调用 `awww img --transition-type fade` 平滑切换亮色/暗色壁纸 |
| **锁屏界面** | **`gtklock`** + 自定义磨砂 CSS | `gtklock` 加载 `~/.config/gtklock/style.css`（与 `PaPaPad` 共用同一套中性磨砂玻璃 CSS Token，且平板锁屏支持屏幕软键盘解锁）；由控制中心锁屏键、`swayidle` 超时或 `logind` `PrepareForSleep` 触发 |
| **空闲电源管理** | **`swayidle`** | `300s` 调暗背光 → `360s` `niri msg action power-off-monitors` 并启动 `gtklock` → `900s` `systemctl suspend`；播放媒体时由 `PipeWire`/`PaPaPad` 持 `logind` Inhibit 锁阻止自动息屏 |
| **系统提权弹窗** | **`polkit-gnome`**（后期可内建 GTK4 Polkit Agent） | 挂载磁盘、修改系统网络等需要 `polkit` 授权时弹出原生 GTK 对话框 |
| **截图与录屏** | **`niri` 内置截图** (`niri msg action screenshot*`) + `xdg-desktop-portal-gnome` | 控制中心提供“区域截图 / 全屏截图”快捷入口（平板无物理 `Print` 键时的刚需！），触发后延迟 `250ms` 收起控制中心并调用 `niri-ipc` `Screenshot` 动作，完成后通过灵动岛弹出“已保存至剪贴板与图片目录”提示 |

---

## 七、单进程高可用与容错降级矩阵（Stability Contract）

作为桌面外壳，`PaPaPad` 一旦崩溃会导致用户失去状态栏、Dock 和虚拟键盘触发器。因此在整个 `src/` 代码库强制执行以下可靠性约束：

1. **严禁生产路径 `unwrap()` / `expect()`**：所有 I/O、D-Bus 调用、Socket 读写、JSON/TOML/KDL 解析一律返回 `anyhow::Result` 或专用 `BackendError`，错误仅隔离在当前子任务中。
2. **独立 Supervisor 自动重连**：每个后台模块（`niri`、`network`、`bluetooth`、`battery`、`sensor`、`audio`、`gesture`、`vkbd`）运行在独立的 `tokio::spawn` 监管循环中；连接断开后按指数退避（`200ms → 500ms → 1s → 2s → 最大 5s`）自动重连，重连成功后主动拉取一次全量快照刷新 `AppState`。
3. **优雅降级行为表**：

| 故障场景 | `PaPaPad` 降级表现 | 恢复机制 |
|---|---|---|
| `bluetooth.service` 未启动或硬件射频关闭 | 顶栏隐藏蓝牙已连图标，控制中心蓝牙磁贴置为“未启用/不可用”态，点击尝试开启或提示服务未运行 | `zbus` 监听 `NameOwnerChanged("org.bluez")` 自动上线恢复 |
| `iio-sensor-proxy` 未运行 | 自动锁定当前方向，控制中心旋转锁磁贴显示禁用说明 | 服务启动后自动重新 `ClaimAccelerometer` |
| 用户不在 `input` 组（无权读 `/dev/input/event*`） | 双态回退至 `udev` 键盘枚举判定（或手动控制中心三态切换），多指触控手势静默停用，顶栏与 Dock 点击交互 100% 正常 | 权限修复重启后自动激活 |
| `style/main.css` 热编辑写出语法错误 | `gtk4::CssProvider` 捕获 `parsing-error` 信号，保留上一版有效样式表并在灵动岛提示“CSS 解析错误（行号）”，界面不白屏、不闪退 | 保存合法 CSS 后即时热替换 |
| `wvkbd-mobintl` 未安装或意外退出 | 捕获 `Child::wait` 退出码，平板获焦时不崩溃；首次缺失时通过通知提示安装 `wvkbd`，后续下次获焦按退避策略自动重拉起 | 安装后自动恢复热唤醒 |

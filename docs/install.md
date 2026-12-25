# Surface Pro 7+ 完整安装与上手指南（实测验证）

本文档记录在 **Surface Pro 7+** 上从零安装 **Arch Linux + `linux-surface` + `niri` + Rust/GTK4** 底座的完整实操步骤与踩坑总结，所有命令均已在真机验证通过。

---

## 一、UEFI 设置与 Ventoy Live 启动

1. **进入 Surface UEFI**：彻底关机后，按住 **音量加（+）+ 电源键** 开机。
2. **Security**：
   - 关闭 **Secure Boot**。
   - **SMT**（超线程）保持默认 **开启**，不要关闭。
3. **Boot Configuration → Advanced options**：
   - **Enable Boot from USB devices**：保持 **开启**。
   - **Enable alternate boot sequence**：保持 **开启**。
   - **Enable Battery Limit**：日常平板使用保持 **关闭**（开启会锁 50% 电量）。
4. **从 Ventoy 启动**：在 Boot Configuration 列表中直接将 **`USB Storage` 向左滑动**，即可触发“仅本次从 U 盘启动”。
5. 在 Ventoy 中选择 Arch ISO → **`Normal mode`**（若失败则改选 `GRUB2 mode`）→ 在 Arch 启动菜单选第一项 **`Arch Linux install medium (x86_64, UEFI)`**。

---

## 二、Live 环境调字体、联网与可选 SSH 安装

Surface Pro 7+ 为 `2736×1824` 高分屏，进入 Live 终端后先调大字体并连接 Wi-Fi：

```bash
setfont ter-132b
iwctl
```

在 `[iwd]#` 交互界面依次执行：

```text
device list                     # 确认无线网卡名（通常为 wlan0）且 Powered 为 on
station wlan0 scan
station wlan0 get-networks
station wlan0 connect "你的WiFi名"
exit
```

> [!TIP]
> 若 `device list` 为空或提示 `Invalid command`，可先退回终端执行 `rfkill unblock wifi`，再进入 `iwctl` 执行 `device wlan0 set-property Powered on`。

### 可选：通过另一台电脑 SSH 连入安装（推荐）

原生 TTY 无法显示中文且小屏不方便敲长命令。可以在平板 Live 中设置临时密码并查看 IP：

```bash
passwd        # 设置 live root 临时密码
ip -br a      # 查看 wlan0 局域网 IP
```

然后在另一台电脑的终端执行 `ssh root@<平板IP>`，即可正常显示中文 `archinstall` 并复制粘贴命令。

---

## 三、使用 `archinstall` 安装最小 Arch 系统

运行 `archinstall`，按以下实测清单配置：

| 配置项 | 推荐设置 | 说明 |
|---|---|---|
| **Locales → Locale language** | **`zh_CN.UTF-8`** | 决定新系统全局语言（`pacman`、报错、桌面全中文）；编码务必选 UTF-8 |
| **Locales → Console font** | **`ter-132b`** | 写入新系统 `/etc/vconsole.conf`（需同时装 `terminus-font`） |
| **Optional repositories** | 留空或勾选 `multilib` | 不要选 `testing` |
| **Disk configuration** | `best-effort` + **`btrfs`** | 选内置 NVMe 硬盘；默认子卷 + 开启压缩；不启用 LVM、不启用磁盘加密（避免平板无外接键盘无法开机输解密密码）；快照可选 **`Snapper`** |
| **Swap** | `zram`（算法 **`zstd`**） | 压缩率高，利于编译 Rust 和浏览器多标签 |
| **Bootloader** | **`systemd-boot`**（或 `GRUB`） | 不启用 UKI（统一内核映像）、不启用 Plymouth |
| **Kernels** | **`linux`** | 官方源无 `linux-surface`，先装官方内核并保留作备用 |
| **Additional firmware** | 保留默认 + 确保 **`sof-firmware`** | Intel 11 代音频刚需，否则可能无声音 |
| **Hostname** | **`papapad`** | 主机名 |
| **User account** | 创建普通用户并赋予 `sudo` 权限 | U2F 登录跳过 |
| **Profile** | **`Minimal`** | 保持最小底座，不装桌面环境与 Greeter |
| **Audio** | **`PipeWire`** | Wayland 录屏与蓝牙高清音频刚需 |
| **Bluetooth** | **开启（Enabled）** | 自动装 `bluez` 并启用服务 |
| **Print service** | **关闭** | 平板日常无需常驻 CUPS |
| **Power management** | **`power-profiles-daemon`** | 轻量三档电源模式，直接对接 D-Bus（勿选 `tlp`） |
| **Additional fonts** | 勾选 **`noto-fonts`** / **`noto-fonts-cjk`** / **`noto-fonts-emoji`** | 可全选（含 `ttf-liberation` / `ttf-dejavu`） |
| **Network configuration** | **`Use NetworkManager`** | 使用默认 `wpa_supplicant` 后端，**不要选 `iwd` 后端**（Surface 休眠唤醒更稳） |
| **Additional packages** | 见下方一行 | 补齐编辑器、音频固件、大字体与 SSH |
| **Timezone & NTP** | **`Asia/Shanghai`** + **开启 NTP** | 中国时区与自动校时 |

**Additional packages** 直接填写：

```text
git base-devel neovim network-manager-applet intel-ucode linux-firmware sof-firmware terminus-font openssh
```

点 **Install** 等待安装完成，提示下一步时选择 **`Reboot System`**，黑屏重启时拔掉 Ventoy U 盘。

---

## 四、首次进入新系统：TTY 中文防方块、联网与 SSH

由于系统已设为 `zh_CN.UTF-8`，原生黑框 TTY 无法渲染汉字会显示为方块 `□□□`，这是中文生效的正常现象。按下面四步处理：

1. **临时切换英文并放大 TTY 字体**：
   ```bash
   export LANG=en_US.UTF-8
   setfont ter-132b
   ```
   持久化 TTY 大字体：
   ```bash
   sudo sed -i '/^FONT=/d' /etc/vconsole.conf
   echo 'FONT=ter-132b' | sudo tee -a /etc/vconsole.conf
   ```

2. **一劳永逸解决 TTY 方块（同时保持 SSH 和 `niri` 图形界面全中文）**：
   在 `~/.bashrc` 末尾追加：
   ```bash
   if [[ "$TERM" == "linux" ]]; then
       export LANG=en_US.UTF-8
   fi
   ```
   执行 `source ~/.bashrc` 使其生效。

3. **连接 Wi-Fi**：
   ```bash
   LANG=C nmtui
   # 选择第二项 "Activate a connection" → 选中 Wi-Fi 输入密码回车即可
   ```

4. **开启 SSH 方便在电脑上继续后续步骤**：
   ```bash
   sudo systemctl enable --now sshd
   ip -br a
   ```

---

## 五、安装 `linux-surface` 内核与硬件服务

### 1. 导入 GPG 密钥并添加软件源

```bash
curl -s https://raw.githubusercontent.com/linux-surface/linux-surface/master/pkg/keys/surface.asc | sudo pacman-key --add -
sudo pacman-key --finger 56C464BAAC421453
sudo pacman-key --lsign-key 56C464BAAC421453

sudo tee -a /etc/pacman.conf <<'EOF'

[linux-surface]
Server = https://pkg.surfacelinux.com/arch/
EOF
```

### 2. 安装内核与底层守护进程

```bash
sudo pacman -Syu --disable-download-timeout \
  linux-surface linux-surface-headers iptsd thermald \
  iio-sensor-proxy power-profiles-daemon upower bluez bluez-utils brightnessctl
```

> [!TIP]
> 若国内直连 `pkg.surfacelinux.com` 速度极慢或失败，可在电脑端通过 SSH 反向隧道借用本地代理（例如端口 `7897`）：
> ```powershell
> ssh -R 7897:127.0.0.1:7897 <用户名>@<平板IP>
> ```
> 连上后在平板执行：
> ```bash
> sudo https_proxy=http://127.0.0.1:7897 http_proxy=http://127.0.0.1:7897 \
>   pacman -Syu --disable-download-timeout \
>   linux-surface linux-surface-headers iptsd thermald \
>   iio-sensor-proxy power-profiles-daemon upower bluez bluez-utils brightnessctl
> ```

### 3. 启用硬件服务

```bash
sudo systemctl enable --now thermald iio-sensor-proxy power-profiles-daemon bluetooth
```

> [!NOTE]
> 新版 `iptsd 3.x` 已改为模板服务 `iptsd@.service`，由 `udev` 在检测到 Surface 触屏硬件时自动拉起，**不再需要也不应手动 `enable iptsd`**。

### 4. 更新引导并重启验证

- **如果使用 `systemd-boot`**：
  ```bash
  sudo ls /boot/loader/entries/
  # 将下方 <原文件名> 替换为实际文件名（例如 2026-xx-xx_linux.conf）
  sudo cp /boot/loader/entries/<原文件名> /boot/loader/entries/linux-surface.conf

  sudo sed -i \
    -e 's/Arch Linux (linux)/Arch Linux (linux-surface)/' \
    -e 's|/vmlinuz-linux$|/vmlinuz-linux-surface|' \
    -e 's|/initramfs-linux\.img$|/initramfs-linux-surface.img|' \
    /boot/loader/entries/linux-surface.conf

  sudo sed -i '/^default /d' /boot/loader/loader.conf
  echo 'default linux-surface.conf' | sudo tee -a /boot/loader/loader.conf
  ```
- **如果使用 `GRUB`**：
  ```bash
  sudo grub-mkconfig -o /boot/grub/grub.cfg
  ```

重启并验证内核：

```bash
sudo reboot
# 重启后确认输出包含 surface（例如 7.3.6-arch1-1-surface）
uname -r
```

---

## 六、安装 `niri`、Rust/GTK4 环境、应用与虚拟键盘

### 1. 安装 `niri`、GTK4 开发依赖、应用、中文输入法与代码字体

```bash
sudo pacman -S niri xwayland-satellite xdg-desktop-portal-gnome xdg-desktop-portal-gtk \
  polkit-gnome gnome-keyring swayidle gtklock swww wl-clipboard libnotify \
  gtk4 gtk4-layer-shell rustup pkgconf \
  ghostty firefox nautilus rnote loupe papers \
  fcitx5 fcitx5-chinese-addons fcitx5-gtk fcitx5-configtool \
  ttf-cascadia-code-nerd
```

> **GTK / niri 版本提示**：Acrylic 浮层的真实背景模糊依赖 `gtk4 ≥ 4.24`（CSS `backdrop-filter` → `ext-background-effect-v1`）与 `niri 26.04` 及以上；旧版本会自动退化为半透明底色，不影响功能。

### 2. 初始化 Rust 工具链、安装 `paru` 与虚拟键盘 `wvkbd`

```bash
rustup default stable

git clone https://aur.archlinux.org/paru-bin.git /tmp/paru-bin
cd /tmp/paru-bin && makepkg -si
cd ~ && rm -rf /tmp/paru-bin

paru -S wvkbd
```

*(提示：如需跳出 `paru` 每次强制审查 `PKGBUILD`，可取消 `/etc/paru.conf` 中 `#SkipReview` 的注释。)*

---

## 七、首次启动 `niri` 与上手速查

### 1. 启动与高分屏配置

回到**平板本地屏幕（TTY）** 登录并执行：

```bash
niri-session
```

> [!NOTE]
> 首次进 `niri` 若遇到 `rnote` 暂未识别 Surface Pen 手写笔，重启一次系统让 `udev` 完整触发 `iptsd@.service` 即可正常使用。

首次启动会生成 `~/.config/niri/config.kdl`（修改保存后**自动热重载**），建议先调整两处：

```kdl
// Surface Pro 7+ (2736x1824) 推荐 1.75 或 2.0 缩放
output "eDP-1" {
    scale 1.75
}

// 在 binds 段落中将 Mod+T 绑定为 ghostty
Mod+T { spawn "ghostty"; }
```

### 2. `niri` 高频快捷键速查（`Win` = Super 键）

| 快捷键 | 功能 |
|---|---|
| `Win + ?`（`Win + Shift + /`） | 弹出完整快捷键速查表 |
| `Win + O` | 打开/关闭 Overview 全局总览 |
| `Win + T` | 打开终端（`ghostty`） |
| `Win + Q` | 关闭当前窗口 |
| `Win + Shift + E` | 退出 `niri` 回到 TTY |
| `Win + ← / →`（或 `H / L`） | 左右切换焦点窗口 |
| `Win + Ctrl + ← / →` | 左右移动当前窗口 |
| `Win + U / I`（或 `PageDown / PageUp`） | 上下切换工作区 |
| `Win + R` | 循环切换预设列宽（1/3、1/2、2/3 屏） |
| `Win + F` | 当前窗口占满整屏宽度 |
| `Win + Shift + F` | 真正全屏 |
| `Win + V` | 切换浮动 / 平铺模式 |
| `Win + ,` / `Win + .` | 合并到同列上下分屏 / 拆回独立列 |
| `Print` / `Alt + Print` / `Ctrl + Print` | 区域截屏 / 窗口截屏 / 全屏截屏 |

- **触控板手势**：三指左右滑横向滚动窗口，三指上下滑切换工作区。
- **鼠标操作**：`Win + 左键` 拖动窗口，`Win + 右键` 调整大小，光标移至左上角触发 Overview。

### 3. 拉取 `PaPaPad` 仓库

```bash
git clone https://github.com/TomDan-GodsHand/PaPaPad.git ~/PaPaPad
```

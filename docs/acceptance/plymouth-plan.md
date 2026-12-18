# Plymouth 自研启动画面：调研与计划（2026-12-18 11:50）

## 现状事实（SSH 只读调查）
- 本机**没有安装 Plymouth**（`pacman -Q plymouth` 未找到，`/etc/plymouth` 无配置，`/etc/mkinitcpio.conf` 的 HOOKS 无 plymouth）。
- 启动链：systemd-boot 262.2 → `/boot/vmlinuz-linux-surface` + `initramfs-linux-surface.img`（在 `/boot`，vfat，`fmask=0177,dmask=0077` 只有 root 可写）。
- `/proc/cmdline`：`initrd=\initramfs-linux-surface.img root=PARTUUID=... zswap.enabled=0 rootflags=subvol=@ rw rootfstype=btrfs`（无 `quiet`，目前内核/用户态启动日志可见）。
- mkinitcpio HOOKS：`base udev autodetect microcode modconf kms keyboard keymap consolefont block filesystems fsck`（已有 kms 早期加载显卡，但无 plymouth）。
- 图形栈：加载 `xe`/`i915`；`/dev/fb0` 存在（2736×1824，32bpp，stride 10944），`/dev/dri/card1`、`renderD128` 存在。
- niri 由 TTY 登录后 `niri-session` 启动；目前停机/登录画面由自研 greeter（待安装）接管。

## 目标（用户 2026-12-18 11:43 追加）
把 Plymouth 也作为自研目标：不使用第三方 Plymouth，做 PaPaPad 自己的品牌启动画面。

## 建议的最小原型路线
1. **阶段 A（用户态 framebuffer splash）**：`papapad --boot-splash` 一个很短的进程，读 `/dev/fb0`（读 sysfs 的 virtual_size/bpp/stride，`mmap` 写 XRGB 像素），绘制 `assets/boot-splash.png`（深色渐变 + PaPaPad logo/字标）。由 `/etc/systemd/system/papapad-splash.service` 在 boot 早期（`After=systemd-udev-settle.service systemd-vconsole-setup.service`、`Before=greetd.service`）执行。安装脚本写 service/binary（需 root）；可能需给 cmdline 加 `quiet loglevel=3` 或让 splash 在 greetd 前保持重绘，避免 console 输出覆盖。
2. **阶段 B（可选，真正早期）**：把 splash 静态二进制/图片加入 initramfs（mkinitcpio hook 或 FILES），在 root 挂载前显示；需 root 并在 `/etc/mkinitcpio.conf` 加 hook/FILES 后 `mkinitcpio -P`，修改启动项；风险更高，须有 TTY 回退（Ctrl+Alt+F3）。
3. **交接**：greetd → 自研 greeter → niri；greeter 启动时覆盖 framebuffer/DRM 即可，splash 进程退出。
4. **回滚**：systemctl disable papapad-splash；恢复启动项备份；mkinitcpio 会重新生成 initramfs。

## 原型实现（2026-12-18 11:52）
- `assets/boot-splash.png`：1920×1280 深蓝渐变 + PaPaPad 圆角图标/字标/“自研桌面外壳 · 正在启动”（fonts: Segoe UI Light + Microsoft YaHei；已生成并检查）。
- `src/boot_splash.rs` + `papapad --boot-splash`：读 `/sys/class/graphics/fb0/{virtual_size,bits_per_pixel,stride}`，`mmap` 设备文件，`image` 解码 PNG + Triangle 缩放到 2736×1824，按 XRGB 写入 pixel buffer；`msync` 后 unmapped。`PAPAPAD_FB_DEVICE` 可覆盖设备（离线测试用）。
- `config/papapad-splash.service`：systemd oneshot，`DefaultDependencies=no`，`After=systemd-udev-settle.service systemd-vconsole-setup.service local-fs.target`，`Before=greetd.service display-manager.service`，`WantedBy=sysinit.target`，`ConditionPathExists=/dev/fb0`。
- `scripts/install-splash.sh`（需 root）：安装 `/usr/local/bin/papapad-splash` 与 unit、`daemon-reload`、`enable papapad-splash.service`；**不立即执行**，重启生效。
- 离线验证：`truncate -s $((10944*1824)) /tmp/fakefb` + `PAPAPAD_FB_DEVICE=/tmp/fakefb ./target/debug/papapad --boot-splash` exit 0；日志显示 2736×1824 32bpp stride 10944；首像素 0x07101f、中心背景像素 0x162844（与渐变一致）。`cargo build` 无 warning。
- **尚未安装/未真机重启验证**：需要 root；之后运行 `sudo bash scripts/install-splash.sh` 并重启。真机 `/dev/fb0` 写入（非 fake 文件）与 greetd 交接、console 覆盖风险待验证。
- 后续：cmdline 加 `quiet loglevel=3` 或让 splash 在 greetd 前保持重绘，避免 console 输出覆盖；initramfs 阶段以后再考虑。

## 15:30 性能优化
- 将 `assets/boot-splash.png` 重新生成成 **2736×1824 原生分辨率**（同设计等比放大），`boot_splash.rs` 尺寸相等时跳过 image resize，直接逐像素写 fb0。
- fakefb 实测：绘制耗时从约 **5.9s（12:56 真机日志）降到 1.15s**；`cargo build` 无 warning、29 tests。
- 已用 `sudo bash scripts/install-splash.sh` 重装 `/usr/local/bin/papapad-splash`（含新资源）；下次重启实际开机时复核。

## 16:18 启动/关机优化
- 用户反馈开机画面太慢、关机无动画；Baseline 16:16 boot：loader 4.920s（timeout 3）、udev-settle 1.635s 阻挡 splash、splash 绘制 1.323s。
- 已 `timeout 0`（隐藏 systemd-boot 菜单）+ entries `quiet loglevel=3`；splash unit 不再等 udev-settle 并容忍 fb0 延迟；新增 `papapad --shutdown-splash` + `assets/shutdown-splash.png` + `ExecStop`（RemainAfterExit=yes）。已重新安装 unit/二进制 + 执行 `optimize-boot.sh`。详见 `docs/acceptance/boot-shutdown.md`；待下次重启/关机实测。

## 状态
- 原型代码/资产/服务/安装脚本已写好并离线验证（fake fb）；**尚未安装**（需要用户 sudo）。
- 任何写入 `/etc`、`/boot`、systemd unit 与 mkinitcpio 的操作都需要用户 sudo 或授权。

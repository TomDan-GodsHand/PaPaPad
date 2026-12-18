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

## 状态
- 尚未实现/安装；当前只是调研 + 计划（用户要求先列入计划）。
- 任何写入 `/etc`、`/boot`、systemd unit 与 mkinitcpio 的操作都需要用户 sudo 或授权。

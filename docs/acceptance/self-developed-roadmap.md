# PaPaPad 自研组件路线（2026-12-18）

用户持续的“自研替代第三方”目标与当前状态：

## 已完成 / 进行中
- [x] **锁屏**（替换 gtklock）：`papapad --lock`，GTK4 + ext-session-lock + PAM；真机解锁成功；`docs/acceptance/lock-screen.md`
- [~] **idle 监视**（替换 swayidle）：`src/backend/idle.rs`；evdev 活动计时、300s 锁屏、480s 关显示器、logind PrepareForSleep 前锁屏；niri 已注释 swayidle 自启；**代码已完成、启动日志已验证**（`自研 idle 监视已启动 count=39 ...`、`已订阅 logind PrepareForSleep`），实际 300s/480s 超时与 suspend 真机触发待测。`docs/acceptance/idle.md`
- [~] **设置应用**（独立进程）：`papapad --settings`；简单 GTK 表单（外观/模式、顶栏、Dock、VKBD、空闲与锁屏、壁纸）；写真实 config.toml；控制 socket `$XDG_RUNTIME_DIR/papapad-control.sock`；保存后 `reload-config` 即时应用主题/模式，其余重启生效。已真机打开并截图 `settings1.png`；保存/即时生效的点击流程待用户/下一步验证。`docs/acceptance/settings-app.md`

## 接下来（顺序）
1. **[~] 自研图形登录界面（greeter）**：代码与 UI 已写好并在当前 niri 里截图验证（`greeter1.png`，大时钟/日期、用户选择 tomdan、密码框、登录按钮）；通过 greetd IPC 做认证并启动 niri-session；底层使用 greetd + cage 仅作特权会话启动器/小亭合成器。`scripts/install-greeter.sh` 已准备（安装 greetd/cage、复制 greeter 二进制、写 /etc/greetd 配置、启用 greetd、禁用 getty@tty1，下次重启生效）。**待用户运行一次 `sudo bash scripts/install-greeter.sh` 并重启验证开机自研登录界面**；详见 `docs/acceptance/greeter.md`。
2. **Plymouth 自研启动画面**（用户 2026-12-18 11:43 追加）：已完成只读调研（`docs/acceptance/plymouth-plan.md`）：本机实际**未安装 Plymouth**，无 plymouth mkinitcpio hook；启动链 systemd-boot → linux-surface + initramfs，`/boot` 仅 root 可写；有 `/dev/fb0`（2736×1824 32bpp）。计划最小原型：`papapad --boot-splash` 直接 mmap `/dev/fb0` 画 PaPaPad 渐变+logo 资产，由 systemd 早期 service 在 greetd 前执行；第二阶段再考虑 initramfs。**尚未实现/安装**；需要 root 写 systemd/initramfs。
3. 继续功能收尾：设置保存联动真机点击、idle 超时真机验证、VKBD 手动/旋转高度、通知剩余语义。
4. 样式/动画/遮罩/主题精调（已暂停，后置）。

## 清理的第三方
- gtklock：已从 niri 配置移除并停止使用（包仍在系统）。
- swayidle：已从 niri 配置注释并击杀。idle 由 PaPaPad 内置。
- waybar：已注释 niri 自启（先前修复重叠顶栏）。
- mako：由 PaPaPad 原生通知服务替换，并加 mako 抢名保护。

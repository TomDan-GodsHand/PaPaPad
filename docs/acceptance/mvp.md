# PaPaPad 最小可用模型（MVP）验收汇总（2026-12-18 15:30）

## 已打通的日常使用闭环
| 环节 | 实现 | 真机证据 / 状态 |
|---|---|---|
| 开机品牌画面 | 自研 framebuffer `papapad --boot-splash`（assets/boot-splash.png，2736×1824 原生资源）+ `papapad-splash.service` | 已安装；13:56:47 日志 `PaPaPad 启动画面已绘制到 framebuffer … 2736×1824`。15:30 换成原生分辨率资源后 fakefb 绘制耗时为 **1.15s**（旧 1920×1280 实时缩放约 5.9s），并已 `install-splash.sh` 重装二进制；下次重启复核。 |
| 图形登录（greeter） | `papapad --greeter`（GTK4 自研 UI + greetd IPC 认证 + niri-session） | 已安装并重启验证：greetd 启动 greeter（用户 greeter）→ tomdan 登录 → niri-session（13:56/13:57 日志）；截图 `greeter1.png`；mock IPC 测试 2 个。 |
| 桌面外壳 | TopBar + 灵动岛（OSD/媒体/通知预览/电量警报；点击展开 IslandCard 媒体卡片）+ Dock + 全屏开始菜单 | niri layers 有 `papapad-topbar`、`papapad-dock`；用户已确认双态切换、Dock、开始菜单、VKBD 中文打字、四/五指 Overview、顶边拖拽面板、左右切页、通知/控制中心功能流程；IslandCard 已实现并 screenshot `island-card1.png`。 |
| 控制中心 / 通知中心 | 双页面板；音量/亮度滑块、静音/旋转锁/模式/勿扰/Wi-Fi/蓝牙/电源模式/主题/VKBD 磁贴；通知历史/清空/关闭/勿扰；无外层背景、靠右/居中。 | 用户已确认主体流程；通知服务 owner 为 PaPaPad（mako=0），dbus-monitor 验证关闭/替换/到期信号；电源栏已按要求移除。 |
| 自研锁屏 | `papapad --lock`（ext-session-lock + 自研 GTK UI + PAM） | 真机 PAM 解锁成功多次；15:27:40 最近一次 `PAM 验证成功，解锁 / 锁屏已解除 / 进程退出`。 |
| 自研 idle / 电源 | `backend/idle.rs` evdev；锁屏 300s → 息屏 480s → Modern Standby (`s2idle`) 900s → 睡眠后 1800s 转 hibernate；电源键/组合键；logind PrepareForSleep 前锁屏 | 300/480 已真机触发；`/sys/power/mem_sleep=[s2idle]`；**15:48:01 空闲 900s 自动 `systemctl suspend-then-hibernate` → s2idle；16:12:40 电源键唤醒并解锁成功**（日志 `The system will suspend and later hibernate now!` / `PM: suspend entry (s2idle)` / `System returned from sleep operation 'suspend-then-hibernate'`）。另 S4 恢复成功日志 `PM: Waking up from system sleep state S4`、`System returned from sleep operation 'hibernate'`。 |
| 休眠配置 | `install-hibernate.sh`：12G btrfs swapfile + `resume=UUID… resume_offset=5167480` + `resume` hook + `/etc/systemd/sleep.conf.d/90-papapad-hibernate.conf HibernateDelaySec=1800s` | 已执行并重启验证：cmdline/swapon/HOOKS/sleep.conf.d 全部就位；从 SSH `CanHibernate=challenge` 属于 remote polkit 正常限制（本地活跃 session implicit active=yes）。 |
| 电源菜单 | 长按电源键 + 音量键 3 秒 → 全屏遮罩 + 4 按钮：重启 / 休眠 / 关机 / 注销 | 15:27:31 日志真实组合键打开/关闭；单按电源键锁屏/唤醒/解锁成功；截图 `power-menu1.png`。控制中心旧电源栏整体删除。 |
| 设置应用 | `papapad --settings`：外观/模式、顶栏、Dock、VKBD、空闲/息屏/Modern Standby/休眠延迟、壁纸；保存写 `~/.config/papapad/config.toml`；控制 socket `reload-config` | 已打开并截图 settings1.png；控制 socket reload-config 已真机验证（主题/模式即时）；保存按钮代码与配置 roundtrip 测试通过；实际点击保存的最后确认待用户顺手验证（非验证不通过结论）。 |
| 自研替代第三方 | gtklock、swayidle、waybar、mako 已停用/替换；Plymouth 未安装无需替换 | niri 自启只剩 PaPaPad/awww-daemon/fcitx5 等；`pgrep mako/waybar/gtklock/swayidle` 无输出。 |

## 当前系统健康快照（15:30）
- 主程序 `./target/debug/papapad` pid 74088；日志 34 行、0 ERROR/panic、无 WARN/失败。
- `/tmp/papapad-run.log`：`自研 idle 监视已启动 count=39 lock_after_secs=300 off_after_secs=480 sleep_after_secs=900 hibernate_after_secs=1800 modern_standby="s2idle"`。
- 通知 `org.freedesktop.Notifications` owner 存在；层：`awww-daemon / papapad-dock / papapad-topbar`。
- systemd：`greetd` enabled/active、`papapad-splash` enabled；`HibernateDelaySec=1800s`。
- `cargo build` 无 warning；`cargo test` **29 passed**。

## 明确的非阻塞遗留（不挡 MVP 日常使用）
- 设置保存/部分磁贴的实际手指点击可由用户顺手复测；核心代码与 backend 控制通道已验证。
- 通知 D-Bus 的 actions/ActionInvoked、body-markup、hint、`expire_timeout=-1` 默认语义未实现（当前纯文本、无动作按钮、历史常驻）。
- ~~灵动岛点击的 IslandCard 展开卡片仍是占位~~ → 已实现并截图（`island-card.md`）；真实播放器的 MPRIS 控制点击未自动化验证。
- 样式/动画/遮罩/主题精调按用户要求后置；快速启动/混合睡眠无 Linux 对应实现。
- 新版 splash 资源需下次重启后看实际开机时长；必要时把 debug 二进制换 release 或进一步优化逐像素写入。
- 设置里的“睡眠后转休眠”改动需重新运行 `sudo bash scripts/install-hibernate.sh` 同步 HibernateDelaySec。

## 关键提交
`da45fe3`（power-menu 截图/实测）、`2b116cc`（电源菜单）、`97ea487`（移除手动休眠按钮）、`8602ab3`（Modern Standby 计时链）、`0190b76`（hibernate 安装脚本）、`d092a60`（自研启动画面）、`9a779a6`（greeter）。

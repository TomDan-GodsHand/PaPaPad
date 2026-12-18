# PaPaPad 自研组件路线（2026-12-18）

用户持续的“自研替代第三方”目标与当前状态：

## 已完成 / 进行中
- [x] **锁屏**（替换 gtklock）：`papapad --lock`，GTK4 + ext-session-lock + PAM；真机解锁成功；`docs/acceptance/lock-screen.md`
- [x] **idle 监视**（替换 swayidle）：`src/backend/idle.rs`；evdev 活动计时、300s 锁屏、480s 关显示器、Modern Standby(s2idle) 900s、睡眠后转 hibernate（HibernateDelaySec=1800s）、logind PrepareForSleep 前锁屏；niri 已注释 swayidle 自启。300/480/电源键/锁屏/解锁均已真机验证；hibernate 实际恢复成功（S4 日志），S4 完整链路见 `docs/acceptance/hibernate-setup.md`。`docs/acceptance/idle.md`
- [x] **设置应用**（独立进程）：`papapad --settings`；简单 GTK 表单（外观/模式、顶栏、Dock、VKBD、空闲与现代待机/休眠、壁纸）；写真实 config.toml；控制 socket `$XDG_RUNTIME_DIR/papapad-control.sock`；保存后 `reload-config` 即时应用主题/模式，其余重启生效。已真机打开并截图 `settings1.png`；控制 socket reload-config 已真机验证。`docs/acceptance/settings-app.md`

## 接下来（顺序）
1. **[x] 自研图形登录界面（greeter）**：已安装并真机重启验证（greetd 启动 greeter → tomdan 登录 → niri-session；13:56/13:57 日志）；截图 `greeter1.png`；mock IPC 测试通过。`docs/acceptance/greeter.md`
2. **[x] Plymouth 自研启动画面**：本机没装 Plymouth；自研 `papapad --boot-splash` 直接 mmap `/dev/fb0` 画 `assets/boot-splash.png`，`papapad-splash.service` 已安装并真机绘制成功（13:56:47 日志）。15:30 资源改为 2736×1824 原生分辨率，fakefb 绘制 5.9s → 1.15s，已重装二进制；下次重启复核。`docs/acceptance/plymouth-plan.md`
3. **[x] 电源菜单/电源键**：长按电源+音量 3 秒 → 遮罩+重启/休眠/关机/注销，已真机验证（15:27:31）+截图 `power-menu1.png`；控制中心旧电源栏已移除；单按电源键锁屏/唤醒保留。
4. **[x] 正式 hibernate**：btrfs swapfile + resume 参数 + resume hook + HibernateDelaySec 已配置；日志确认 S4 恢复成功。
5. 功能收尾剩余（非阻塞）：通知 actions/hints/markup、IslandCard 展开卡片、设置按钮/磁贴点击复测、splash 下次重启复核。详见 `docs/acceptance/mvp.md`。
6. 样式/动画/遮罩/主题精调（已暂停，后置）。

## 清理的第三方
- gtklock：已从 niri 配置移除并停止使用（包仍在系统）。
- swayidle：已从 niri 配置注释并击杀。idle 由 PaPaPad 内置。
- waybar：已注释 niri 自启（先前修复重叠顶栏）。
- mako：由 PaPaPad 原生通知服务替换，并加 mako 抢名保护。

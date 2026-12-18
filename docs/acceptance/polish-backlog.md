# PaPaPad 精调清单（CP3/CP4 之后）

用户于 2026-12-18 确认：主体交互与功能流程已跑通（VKBD 中文打字、四指/五指 Overview、顶边跟手拖拽面板、上滑关闭、左右切页、通知/控制中心无外层背景框）。以下为之后精调内容，持续更新状态。

> **[2026-12-18 10:34 计划调整]** 用户要求：**样式、动画、主题、遮罩先不管，先看功能。** 下面第 1–4 节全部暂缓；当前优先做第 5 节“功能收尾验证”，以及 D-Bus 通知语义、VKBD、自启动等功能项。

> **[2026-12-18 15:30 MVP 收尾]** 自研组件已全部落地并真机验证：锁屏、evdev idle（Modern Standby 900s → hibernate 1800s）、设置应用（控制 socket 已验证）、greeter（开机登录）、自研启动画面（已安装，原生资源提速到 1.15s）、电源菜单（长按电源+音量 3 秒，遮罩+4 按钮，15:27 真机验证）。控制中心电源栏已移除；系统控制改为长按电源+音量弹出「重启/休眠/关机/注销」。真实 hibernate 已恢复成功（S4 日志）。完整状态与非阻塞遗留见 `docs/acceptance/mvp.md`。以下未勾选项主要是用户手指点击复测、通知 D-Bus 高级语义、IslandCard 与视觉精调，不再是 MVP 阻塞。

## 0. 当前优先：功能（样式类暂缓）
- [ ] 最终确认顶边拖拽跟手 / 回拖取消 / 松手展开、面板内上滑关闭、左右滑切页、平板 Dock 底边呼出
- [x] 桌面模式新增鼠标/触控板从顶栏向下拖入口（左半通知/右半控制，跟手、回拖取消、松手确认；触屏仍走 evdev）（2026-12-18 10:46）
- [x] 鼠标便利入口（11:15）：直接点顶栏左侧时钟 → 通知中心，点右侧状态簇 → 控制中心（仅 Mouse/Touchpad/Pen；触屏点击不触发，仍用下拉）。实际点击待用户确认
- [ ] “清空全部点不了”修复：移除 panel 上的拖拽控制器（只留 backdrop），点击待用户复测
- [ ] 控制中心磁贴实际点击验证：静音、旋转锁、模式、勿扰、Wi‑Fi、蓝牙、电源模式、主题、VKBD 手动开关
- [ ] 电源栏实际点击（注意会真实执行休眠/重启/关机）
- [ ] VKBD 旋转后键盘高度适配
- [x] 通知 D-Bus 语义第一批（2026-12-18 10:44）：replaces_id 活跃校验；expire_timeout>0 到期消失并发 reason 1；D-Bus CloseNotification reason 3；UI ×/清空全部接 reason 2 信号（代码已接，按钮未实际点击）；GetCapabilities 只声明 body。dbus-monitor 已实测替换/到期/关闭信号。
- [ ] 通知 D-Bus 剩余：ActionInvoked/actions/hints、markup、expire_timeout=-1 默认语义、实点 UI ×/清空确认 reason 2 信号
- [x] 完整重启（用户开机并登录 niri-session）后 PaPaPad 自启成功、通知服务 owner 为 PaPaPad、mako 未抢名（2026-12-18 11:08）
- [x] 重启后发现 waybar 自启重叠顶栏 → 已注释 niri config 的 waybar spawn，niri validate 通过，只保留 PaPaPad topbar/dock
- [x] 自研锁屏组件 `papapad --lock`：ext-session-lock（gtk4-session-lock）+ PAM；替换 gtklock，niri Super+Alt+L、swayidle timeout 300、before-sleep 已改指 scripts/papapad-lock.sh；用户真机输入密码解锁成功（2026-12-18 11:28，PAM 验证成功日志）。详见 lock-screen.md
- [x] 自研设置应用初版（2026-12-18 11:43 已真机打开并截图 settings1.png）：`papapad --settings`，表单字段→config.toml；控制 socket reload-config（主题/模式即时，其余重启生效）；桌面入口 PaPaPad 设置。详见 settings-app.md
- [~] 自研 idle 初版：evdev 活动监视 + 300s 自研锁屏 + 480s 关显示器 + logind PrepareForSleep 前锁屏；niri swayidle 自启已注释；11:43 日志确认 `自研 idle 监视已启动 count=39` / `已订阅 logind PrepareForSleep`；真实超时/睡眠触发待测。详见 idle.md
- [~] **自研图形登录界面（greeter）**：`papapad --greeter` 已写好并在 niri 里截图验证（greeter1.png），通过 greetd IPC 认证/启动 niri-session；`scripts/install-greeter.sh` 已准备；待用户 sudo 运行安装脚本并重启验证开机登录。详见 docs/acceptance/greeter.md
- [ ] **自研 Plymouth 启动画面**（2026-12-18 11:43 用户追加）：替代 Plymouth 的品牌启动画面；先调查 initramfs/DRM/root 安装方案，尚未开始。
- [ ] 最终 CP3/CP4 验收文档、任务树收尾与提交同步

## 1. 样式（iPadOS 风格）
- [ ] 控制中心：iPadOS 风格圆角方形 / 毛玻璃磁贴网格，图标优先、文字精简；分组（连接组、勿扰/模式、电源栏等）
- [x] 滑杆胶囊样式：trough 10px 圆角、22% 白底、#0a84ff 蓝色填充、24px 白圆钮（2026-12-18 10:00）；磁贴 hover/active 反馈同时加入
- [x] 通知中心：加“12月18日 周五”小日期 + 40px 大时钟（随 Uptime 刷新每秒）；通知行左侧加 34px 半透明圆形 app 首字母徽章（2026-12-18 10:01；截图 phase-3-notification-center.png）
- [ ] 通知卡片进一步紧凑/空态居中
- [ ] 全局字体、间距、hover/active 反馈统一
- [x] 已开始：center-panel 外层无背景后，控制磁贴圆角 12→16px、内边距加大、半透明白底 18% 并加 8% 白描边；通知行圆角 14→18px、padding 12×14；面板内边距 20→24px（2026-12-18 09:56）
- [x] 控制中心磁贴加 Adwaita symbolic 图标（18px，白）+ 文字：音量/旋转锁/模式/勿扰/Wi-Fi/蓝牙/电源/VKBD/主题/锁屏/休眠/重启/关机（2026-12-18 09:58；截图 phase-3-control-center.png）
- [ ] 图标资源检查（symbolic icon 是否齐全；缺则用文字/自制）

## 2. 动画
- [x] 打开/关闭缓动已完成一版（2026-12-18 09:56）：12×16ms cubic ease-out ≈192ms，替换原来的 9×16ms quadratic ≈144ms
- [ ] 阻尼/回弹继续精调
- [ ] 跟手回弹/取消的过渡更自然
- [x] 面板内横向拖拽切页改为 GtkStack SlideLeft/SlideRight，180ms（2026-12-18 09:58）；普通打开/切换仍 Crossfade 160ms
- [ ] 旋转过渡：当前是输出 transform 后约 320ms 黑幕淡出（RotationFade），不是真正旋转位移动画

## 3. 遮罩
- [x] 遮罩已由 rgba(0,0,0,0.42) 纯色改为上深下浅的线性渐层（rgba(4,6,10,0.62)→0.46），并随露出进度 opacity 0.35→1.0 渐显（2026-12-18 09:56）
- [ ] 真模糊：GTK4 CSS 无 backdrop-filter，后续另找方案（合成器模糊 / 背景快照）
- [ ] 遮罩与无背景框面板的层次、可读性平衡

## 4. 主题
- [ ] 明/亮/跟随系统的实际观感检查；透明背景大改后需要重新统一 token
- [ ] 壁纸明暗与遮罩/文字对比联动

## 5. 功能收尾验证（用户可顺手确认）
- [ ] 控制中心磁贴实际点击：Wi‑Fi、蓝牙、电源模式、勿扰、主题、VKBD 手动开关
- [ ] 电源栏实际点击（锁屏/休眠/重启/关机，注意会真实执行）
- [ ] VKBD 旋转后键盘高度
- [x] 部分：`NotificationClosed` 信号已实现（CloseNotification 路径，reason 3），dbus-monitor 真机捕获（2026-12-18 10:03）
- [ ] 通知 D-Bus 完整语义：UI 侧关闭/清空也发 NotificationClosed、ActionInvoked 信号、actions/hints、expire_timeout；replaces_id 已在 store 通过同 id 替换（未校验 id 是否存在）
- [ ] 重启后 PaPaPad 自启并接管 org.freedesktop.Notifications（niri 启动项已改；mako 抢名保护已加）

## 已完成的关键里程碑（仅供参考）
- 2026-12-18：VKBD 打字正常（StartMenu 改 Exclusive）、四指/五指向内捏合正常
- 2026-12-18：面板入口改为纯顶边拖拽；跟手露出、回拖取消、松手确认；面板内上滑跟手关闭；轻点遮罩不关闭
- 2026-12-18：控制中心靠右、通知中心居中；两者均无外层背景框

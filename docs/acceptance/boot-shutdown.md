# 启动/关机画面优化（2026-12-18 16:18）

## 用户反馈
- 开机动画出现太慢
- 关机没有动画
- 能否不展示 systemd-boot 菜单，直接启动

## 16:16 重启后的基线（`systemd-analyze time`）
- firmware 2.911s + **loader 4.920s** + kernel 2.250s + userspace 3.382s = **13.464s**
- `systemd-udev-settle.service` 1.635s（x），`papapad-splash.service` 1.323s 启动后才画；日志 00:16:15 开始、00:16:17 才画完
- `/boot/loader/loader.conf`：`timeout 3`、default linux-surface.conf
- kernel cmdline 没有 `quiet` / `loglevel=3`
- splash unit 有 `After=systemd-udev-settle.service` `Wants=...` `ConditionPathExists=/dev/fb0`，没有 ExecStop

## 本轮修改
1. **不展示 systemd-boot 菜单**：`/boot/loader/loader.conf` `timeout 3` → **`timeout 0`**；默认项仍是 `linux-surface.conf`。备份 `/var/backups/papapad-boot-20261218-161847/loader.conf`。
2. **减少控制台输出**：两个 loader entry options 追加 `quiet loglevel=3`（并保留 resume=UUID/resume_offset）；备份在同一个 boot 备份目录。`scripts/optimize-boot.sh` 会自动做 1/2 并打印回滚。
3. **启动画面尽早开始**：`config/papapad-splash.service` 去掉 `After=systemd-udev-settle.service`、`Wants=...`、`ConditionPathExists=/dev/fb0`；保留 `After=local-fs.target systemd-vconsole-setup.service`、`Before=greetd.service display-manager.service`。`boot_splash.rs` 在 `--boot-splash` 时最多等待 4s 让 fb0/sysfs 出现（每 100ms），避免服务启动太早而跳过。
4. **关机画面**：新增 `assets/shutdown-splash.png`（与启动图同版式；“自研桌面外壳 · 正在关机”）；`papapad --shutdown-splash` → `boot_splash::run_shutdown()`。splash service 改 `RemainAfterExit=yes` + `ExecStop=/usr/local/bin/papapad-splash --shutdown-splash`。
   - 启动顺序 `Before=greetd/display-manager` 的反序停止 = greetd/niri 停止后、关机树末尾才执行 ExecStop，因此在图形会话退出后向 fb0 画关机图；`quiet loglevel=3` 减少后续 console 覆盖。
5. `scripts/install-splash.sh` 已重新执行（新二进制/新 unit `/etc/systemd/system/papapad-splash.service`）；`scripts/optimize-boot.sh` 已执行（备份 `/var/backups/papapad-boot-20261218-161847`）。
6. `cargo build` 无 warning；`cargo test` 29 passed；fakefb 测试 `--shutdown-splash` exit 0（绘制 2736×1824 32bpp 成功）。

## 待重启验证 / 注意
- **本次改动后的第一次重启**：systemd-boot timeout=0 → 不再显示菜单等待；kernel quiet → 更少文字；splash 不再等 udev-settle（省 1.6s）→ 更早出现。预期 loader 4.92s 减少约 3s、splash 起始提前 ~1.6s。
- **关机画面**：当前 boot 的 splash 实例是在旧 unit（无 RemainAfterExit/ExecStop）下跑完的；已 `daemon-reload` 但当前实例可能仍非 active。计划执行一次 `sudo systemctl start papapad-splash.service` 让它以新 unit 保持 active（会立刻向 fb0 绘制启动图一次，niri 下一帧会覆盖，可能闪一下）；之后**下一次关机/重启**才会执行 ExecStop 显示关机图。若未执行 start，则需要先重启一次（新 unit 生效），再关机才能看到。看日志：`journalctl -b -u papapad-splash` 应有 shutdown 绘制行。
- 如果启动项改坏无法启动：TTY 或恢复备份 `/var/backups/papapad-boot-20261218-161847/`；splash 回滚：`sudo systemctl disable --now papapad-splash.service`（或恢复旧 unit）。备份原 loader.conf 与 entries 都是 `timeout 3`、无 quiet 的版本。
- 下一步可选：把 splash 二进制换成 release 构建可把 1.3s 绘图降到几十毫秒；把画面放 initramfs 可更早显示（尚未做）。

## 16:22 重启结果与“从上到下刷出来”修复
- 16:20 重启的 boot 计时：firmware 2.911s + **loader 2.290s**（原 4.920s）+ kernel 2.161s + userspace 2.350s = **9.714s**（原 13.464s）。`quiet loglevel=3` 生效；splash 不再等 udev-settle；splash service 于 00:20:32 启动、00:20:33.995 写入完成（消耗 1.116s CPU）。
- 用户反馈：屏幕上的启动图仍一行行从上往下刷出；此前还看到一行 “unable to …”。
  - 原因：`boot_splash.rs` 旧实现直接逐像素写 mmap framebuffer；debug 构建约 1.1s，扫描输出会展示中间状态。
  - 修复：先把整张 RGB 图转换为 `Vec<u32>`（`chunks_exact(3) → RGB→u32`）并在内存中完成；再按行 `copy_nonoverlapping` 进 mmap。可见画面一次性出现（fakefb 总耗时约 1.186s，但不再有逐行扫描）。`cargo build` 无 warning，29 tests passed。
- **进一步加速**：构建 `cargo build --release`（11,006,912 字节），fakefb 实测 `--boot-splash` **123ms**、`--shutdown-splash` **124ms**（debug 约 1186ms）。`scripts/install-splash.sh` 现在若存在 `target/release/papapad` 优先复制它；已 `sudo bash scripts/install-splash.sh` 重新安装 `/usr/local/bin/papapad-splash`（11MB，16:26），service 仍 active/exited（ExecStop 已装载）。下次启动应为约 0.12s 内整幅出现。
- 日志中唯一含 “unable” 的行（当前 boot，00:20:42）：`fcitx5[…]: Failed to create addon: dbus Unable to request dbus name. Is there another fcitx already running?`，同时还有 `Could not locate library libpapapad_fcitx_bridge.so`。这是 **fcitx5 输入法启动/D-Bus 名称**，发生在启动画面之后，不是启动画面绘制错误；当前只有一个 fcitx5 进程在运行（pid 1307）。若你看到的是这行，可继续观察中文输入/VKBD 是否正常。
- 关机画面仍需用户确认：上次重启前后 journal 可能来不及记录 ExecStop；当前 boot service active，下次关机/重启应执行 ExecStop 绘制关机图。请确认是否看到「自研桌面外壳 · 正在关机」画面。

## 16:30–16:34：登录过渡黑屏/蓝字 + 应用内关机过渡画面
- 16:29:32 重启的 boot 计时：firmware 2.911 + loader 2.296 + kernel 2.164 + userspace 1.983 = **9.355s**；`papapad-splash` 在该 boot 中 blame 220ms，日志绘制 00:29:35.092（release 二进制，11MB），之后 service active/exited。ExecStop 在上次关机中仍未看到日志（journal 可能停得太早），用户也确认没看到「正在关机」fb0 画面。
- 用户观察：开机图片闪一下后黑屏一会儿才到 greeter；点击登录后又黑屏，出现两行蓝字再进 niri。
  - splash→greeter 的黑色空窗来自 cage 接管 DRM/GTK 启动；原 `/usr/local/bin/papapad-greeter` 是 191MB debug 二进制。`install-greeter.sh` 现在优先 `target/release/papapad`（11MB）；16:33 已 sudo 重装 greeter 为 release，缩短加载/启动时间。
  - 登录后的蓝字：niri-session 的 stdout/stderr 可能输出到 tty。`greeter.rs` 的 `StartSession` 改为 `/bin/sh -c "exec /usr/bin/niri-session >>/tmp/niri-session.log 2>&1"`，niri 日志改写入 `/tmp/niri-session.log` 不再刷到屏幕。mock greetd IPC 测试仍通过（cmd 中含 niri-session）。
- **应用内关机/重启过渡画面**（解决 ExecStop 不可靠）：
  - 新增 `src/ui/shutdown_splash.rs`：全屏 layer-shell Overlay（namespace `papapad-shutdown-splash`）；深蓝渐变 + 大号圆角 P 图标 + PaPaPad 字标 + `自研桌面外壳 · 正在关机`（reboot 显示“正在重启”）；与开机图同版式。
  - `AppEvent::ShutdownSplash { action }`；`AppCommand::PowerOff/Reboot` 在后台先发送事件并等 **1100ms** 再执行 `systemctl poweroff/reboot`；TopBar 收到后关闭其他 overlay 并显示该全屏画面。这样在 niri 退出前已经显示关机图，不依赖 journal/fb0 ExecStop。
  - 调试：`PAPAPAD_SHOW_SHUTDOWN_SPLASH=1` 在启动 1.5s 后显示关机过渡画面。截图 `shutdown-ui1.png`（16:34，深蓝渐变 + P + PaPaPad + 正在关机）；截完已恢复普通主程序 pid 9142。
  - `cargo build` / `cargo build --release` 均 **无 warning**，cargo test **29 passed**。
- 仍需用户实测：用电源菜单点「关机」或「重启」，应先看到应用内过渡画面；点「登录」后应不再有蓝字，黑屏更短（但 niri 启动期间的短暂黑屏仍可能存在）。

## 16:42 修复：登录后立刻回到登录界面（StartSession 多参数问题）
- 16:40 用户实测：点登录后两行蓝字 → 黑屏 → **又回到登录界面**。greetd 日志：00:40:15 `session opened for user tomdan` 紧接着同秒 `session closed for user tomdan`；00:40:23 重复；`/tmp/niri-session.log` 为空。原因：`StartSession.cmd = ["/bin/sh","-c","exec niri-session …"]` 在 greetd 0.10.3 下立即失败（旧单条 `/usr/bin/niri-session` 正常）。
- 修复：新增 `scripts/papapad-niri-session.sh`（单一可执行入口）：
  ```
  #!/bin/sh
  exec /usr/bin/niri-session >>/tmp/niri-session.log 2>&1
  ```
  `greeter.rs` 的 StartSession 恢复为单条命令：若 `/usr/local/bin/papapad-niri-session` 存在则用它，否则回退 `/usr/bin/niri-session`；`install-greeter.sh` 安装该 wrapper（m755）。已重建 debug/release（无 warning，29 tests passed）并 sudo 重装 greeter 16:42（10,986,016 字节 release + wrapper 176 字节）。
- “关机过渡画面后还有黄色字”：除 systemd 控制台状态外，niri 退出时日志也可能刷到 tty。boot options 追加 `systemd.show_status=never systemd.log_level=err udev.log_level=3`（`optimize-boot.sh`，备份 `/var/backups/papapad-boot-20261218-164214`），配合 wrapper 重定向 niri 日志；下次重启/关机验证。
- 当前 greeter 正在运行旧进程（bug 版）；已需要 `systemctl restart greetd` 让新 greeter 生效（当前没有 niri 会话）。

## 16:44 登录后仍闪一瞬大量文字
- 用户确认登录恢复正常；但在 login→niri 切换时仍闪一瞬满屏文字。检查当前 boot：`/proc/cmdline` 仍是 16:39:55 启动时的旧参数（还没有 `systemd.show_status=never systemd.log_level=err udev.log_level=3`；这些在 16:42 才写入 loader entries，需下一次重启生效）。`/tmp/niri-session.log` 只有一行 `Calling import-environment without a list of variable names is deprecated.`（niri-session 输出，已被重定向，不在屏幕）。
- 判断：cage 退出、niri 接管 DRM 前，VT1 的 fbcon 重新显示了 **启动时的旧日志滚动缓冲**（即使 quiet，也可能有早期输出）。
- 额外修复：`boot_splash.rs` 的 boot 模式在画启动图前向 `/dev/tty1` 写 `\x1b[2J\x1b[H\x1b[3J` 清屏并清滚动缓冲，随后立刻整幅绘制启动图；这样 cage 退出时 fbcon 恢复的是清空后的屏幕而不是旧文字。debug/release 重构建（无 warning，29 tests passed）；已重装 release `/usr/local/bin/papapad-splash`。
- 需下一次重启验证：新 cmdline flags + 清空控制台缓冲 + niri 日志重定向一起生效后，开机/登录不应再闪文字界面。

## 16:55：「Unable to resume …」来自 initramfs 的 systemd-hibernate-resume
- 16:54:41 重启已使用新 cmdline：`quiet loglevel=3 systemd.show_status=never systemd.log_level=err udev.log_level=3`；但启动图出现前仍看到一行 “unable to resume”。
- 定位：`strings /usr/lib/systemd/systemd-hibernate-resume` 有 `Unable to resume from device '%s' (%u:%u) offset %lu, continuing boot process.`；`/usr/lib/initcpio/hooks/resume` 会先运行 `/usr/lib/systemd/systemd-hibernate-resume`。原因是我们把 `resume=UUID=… resume_offset=…` 写进了内核 cmdline，正常冷启动时 initramfs 也尝试从 swap offset 恢复，发现没有 hibernation image → 打印这行 warning。
- 修复：不写 `resume=`/`resume_offset=` 内核参数（systemd 262 的 hibernate 会把恢复位置写入 EFI `HibernateLocation` 变量；之前真机 hibernate 恢复日志里就有 `efivarfs: removing variable HibernateLocation-8cf...`，systemd-hibernate-resume 在 initramfs 会读取它）；保留 swapfile、initramfs `resume` hook 和 `HibernateDelaySec`。
  - `install-hibernate.sh` 已改：不再添加 resume 参数，反而会清除 loader entries 中的 `resume=`/`resume_offset=`；已 sudo 重跑（备份 `/var/backups/papapad-hibernate-20261218-170031`），两套 entry options 现在无 resume 参数；HOOKS 仍有 resume；sleep.conf.d `HibernateDelaySec=1800s` 保留。
  - 旧的 `resume=` 方案备份仍可回滚；**下次真正 hibernate 后的恢复仍需一次实测**（EFI HibernateLocation 理论上自动处理）。
- 当前 boot 16:54 已加载的 initramfs 还是旧参数版本；下一次重启才会用新 initramfs/无 resume 参数的 entry，预期待机文字不再出现。

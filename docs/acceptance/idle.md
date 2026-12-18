# 自研 idle 监视（替换 swayidle，2026-12-18）

## 实现
- `src/backend/idle.rs`：独立线程 `papapad-idle`；`evdev::enumerate()` 打开所有输入设备，`libc::poll` 等事件；任何 `Key / RelativeAxis / AbsoluteAxis / Switch` 事件都算活动（每 5s 重新枚举设备以支持热插拔）。
- 空闲计时：`Config.idle.lock_after_secs`（默认 300）→ `papapad --lock` 自研锁屏；`display_off_after_secs`（默认 480）→ `niri msg action power-off-monitors`。任何活动：重置空闲；若显示器被 idle 关闭 → `niri msg action power-on-monitors`；重置 `lock_triggered` 重新武装。
- 睡眠前：zbus（system bus）订阅 `org.freedesktop.login1.Manager.PrepareForSleep(bool)`，`start=true` 时 `spawn papapad --lock`（等价原 swayidle `before-sleep`）。
- 调试覆盖：环境变量 `PAPAPAD_IDLE_LOCK_SECS` / `PAPAPAD_IDLE_OFF_SECS` 可缩短时间用于测试（默认读 config）。
- `niri config.kdl`：已注释原 `spawn-at-startup "swayidle"` 五行（备份 `.bak-papapad-swayidle-1140`），并 `pkill -x swayidle`；`niri validate` 通过。
- `cargo build` 无 warning、`cargo test` 27 passed。

## 待验证（需要 niri 会话恢复后）
- 启动日志应出现 `自研 idle 监视已启动 count=… lock_after_secs=300 off_after_secs=480` 与 `已订阅 logind PrepareForSleep`。
- 用 `PAPAPAD_IDLE_LOCK_SECS=12 PAPAPAD_IDLE_OFF_SECS=9999` 启动临时测试，确认 12s 无输入触发自研锁屏；任何输入重置。
- 480s → 关显示器 / 输入恢复显示器需真机验证。
- 睡眠前自动锁定需真机 suspend/resume 验证。

## 2026-12-18 12:05 实测与关键修复

- 11:43 登录 niri-session 后日志：`自研 idle 监视已启动 count=39 lock_after_secs=300 off_after_secs=480`、`已订阅 logind PrepareForSleep`；控制 socket 已监听。
- 11:48:38 空闲 300s 触发，但主日志：`WARN 启动锁屏失败：No such file or directory (os error 2)`。原因：当时正在 cargo build，旧进程的 `current_exe()` 路径已失效/被替换（debug 二进制被重新链接）。**这是 spawn 方式的问题，不是 idle 计时问题。**
- 11:51:39 空闲 480s：`niri 显示器电源操作完成 action="power-off-monitors"`（成功）。
- 12:06 修复：`idle::spawn_lock()` 与 `backend::spawn_lock_process()` 优先执行仓库脚本 `scripts/papapad-lock.sh`（脚本启动新二进制并重定向日志）；只有脚本不存在才回退 `current_exe --lock`。idle 触发成功后记录 child pid 并用线程 wait 回收。
- 12:06:24 重新启动主程序（PID 35740）后日志再次出现 idle 启动 / PrepareForSleep 订阅；等待下一次 300s 空闲验证锁屏（不再在构建过程中触发）。
- 输入活动重置计时/恢复显示器：代码已实现，真机触摸或键盘输入触发尚待日志确认（日志在 `检测到输入活动，重新武装 idle 锁定` 或 `niri ... power-on-monitors` 出现时即可确认）。

## 事故记录
- 2026-12-18 11:33 swayidle 旧参数触发自研锁屏；11:35 我执行 `pkill -x papapad` 想重启主程序时把 `papapad --lock` 锁屏进程一起杀了，ext-session-lock 会话保持锁定、niri 随后退出到 TTY。用户重新登录 `niri-session` 后恢复。**以后重启主程序不能对 `papapad` 做无差别 pkill，要排除 `--lock` 进程。**

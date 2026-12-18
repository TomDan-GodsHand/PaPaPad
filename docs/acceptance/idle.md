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

## 事故记录
- 2026-12-18 11:33 swayidle 旧参数触发自研锁屏；11:35 我执行 `pkill -x papapad` 想重启主程序时把 `papapad --lock` 锁屏进程一起杀了，ext-session-lock 会话保持锁定、niri 随后退出到 TTY。用户重新登录 `niri-session` 后恢复。**以后重启主程序不能对 `papapad` 做无差别 pkill，要排除 `--lock` 进程。**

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

## 2026-12-18 13:05 电源键唤醒后马上黑屏

用户反馈：锁屏后按电源键唤醒，屏幕亮一瞬间又黑掉；随后 SSH 连接被关闭（主机不可达），说明不只是我们调用 `power-off-monitors`（那不会断 SSH）。**推断**：没有 niri/compositor 绑定接管电源键时，systemd-logind 默认 `HandlePowerKey=poweroff`（或 suspend）——按电源键本意是唤醒 DPMS，但被 logind 当成关机/休眠，正好表现为亮一下又黑 + 网络断。该轮未能取到日志（机器已不可达），根因待机器恢复后用 `journalctl -b` 确认。

代码缓解（已在本地源码修改，待 SSH 恢复后 build/restart）：
- `idle.rs` 在 idle 线程启动时通过 `systemd-inhibit --what=handle-power-key --who=PaPaPad --why=… --mode=block sleep infinity` 持有抑制锁，使 logind 不处理电源键；子进程由 `power_inhibitor` 保存，每轮 try_wait，退出则重试创建。
- 这样按电源键会作为普通 evdev 输入被 idle 视为活动：若 `monitors_off` 则执行 `niri msg action power-on-monitors`，锁屏仍在；不会再触发系统关机/休眠。
- 仍需真机验证：先要用户重新开机/唤醒回到桌面，再 build/restart 主程序；之后锁屏 480s 关显示器 → 按电源键应亮屏并显示自研锁屏（不再黑掉）。

## 事故记录
- 2026-12-18 11:33 swayidle 旧参数触发自研锁屏；11:35 我执行 `pkill -x papapad` 想重启主程序时把 `papapad --lock` 锁屏进程一起杀了，ext-session-lock 会话保持锁定、niri 随后退出到 TTY。用户重新登录 `niri-session` 后恢复。**以后重启主程序不能对 `papapad` 做无差别 pkill，要排除 `--lock` 进程。**

## 2026-12-18 13:33 根因确认：niri 默认把电源键变成 suspend

- 上一启动日志末尾：`systemd-sleep[38486]: Performing sleep operation 'suspend'...`、`kernel: PM: suspend entry (s2idle)`，新启动于 13:32:19；SSH 中断是因为系统 suspend，不是 network/PaPaPad。
- 查看 `systemd-inhibit --list`：既有 `niri ... handle-power-key Power key handling block`，也有我们 12:33 restart 后持有的 `PaPaPad ... systemd-inhibit handle-power-key ... block`。
- niri 文档：`input { disable-power-key-handling }` 可关闭 niri 对电源键的接管；niri issue #2233 描述同样现象（电源键唤醒后立刻又 suspend）。
- 已做：
  1. `~/.config/niri/config.kdl` 的 `input {}` 第一行加 `disable-power-key-handling`（备份 `config.kdl.bak-papapad-powerkey-1334`，`niri validate` 通过）。已确认 niri config reload 不会立刻释放它已持有的 handle-power-key inhibit（列表仍有 niri），**需要下一次启动 niri/重启电脑生效**。
  2. `idle.rs` 启动时通过 `systemd-inhibit --what=handle-power-key --who=PaPaPad --why=… --mode=block sleep infinity` 持有抑制（12:33 重启后日志 `已持有 handle-power-key 抑制锁 pid=2957`）；电源键作为 evdev 活动触发 `power-on-monitors`。
- 待验证（重启 niri 后）：`systemd-inhibit --list` 应只剩 PaPaPad 的 handle-power-key；480s 关显示器 → 按电源键应亮屏显示自研锁屏，不再 suspend。

## 2026-12-18 14:00 电源键：桌面亮屏时应锁屏+黑屏

- 用户反馈：自动锁屏后按电源正常了；但正常桌面里按电源键不会黑屏/锁屏。
- `idle.rs` 事件处理新增 `KeyCode::KEY_POWER value==1` 判定（电源键不再计入普通活动）：
  - 屏幕亮着（`monitors_off == false`）且未处于 idle 锁屏：启动自研锁屏 + `niri msg action power-off-monitors`，`lock_triggered=true`、`monitors_off=true`；
  - 已经处于 idle 锁屏/锁屏进程已启动：只关显示器，不重复启动锁屏；
  - 屏幕关闭中按电源：按唤醒处理（`power-on-monitors`，保留锁屏；不重置 `lock_triggered`，避免短时间内重复锁屏）。
- 构建无 warning、`cargo test` 29 passed；14:00 重启主程序（pid 6412）后 `已持有 handle-power-key 抑制锁 pid=6431` / idle 已启动。
- 待用户测试：桌面按电源 → 应锁屏并黑屏；再按电源 → 亮屏显示自研锁屏；输入密码解锁。

## 2026-12-18 14:52 按 Windows 电源状态重构：Modern Standby + 定时转休眠

- Windows 逻辑（调研见对话汇报）：屏幕关闭只是 S0 内关显示；`睡眠` 是 S1–S3 或 Modern Standby（S0 低功耗空闲）；`休眠` 是 S4。Windows 的 “Hibernate after” 是进入睡眠后多久转休眠，而不是另一个从用户活动起算的空闲阈值。
- 本机：`/sys/power/mem_sleep` = `[s2idle]`，即 Linux 的 suspend-to-idle，作为 Modern Standby 的对应实现；`systemctl suspend` 进入 s2idle。
- `[idle]` 字段与默认值改为：
  - `lock_after_secs = 300`（锁屏，屏幕仍亮）
  - `display_off_after_secs = 480`（熄屏）
  - `sleep_after_secs = 900`（**新增**：空闲后进入 Modern Standby，0=关闭）
  - `hibernate_after_secs = 1800`（**语义改为 Windows Hibernate after**：进入 Modern Standby 后多少秒转休眠，0=不转；默认启用）
- idle 实现：到 `sleep_after_secs` 时执行 `systemctl suspend-then-hibernate`（若 `hibernate_after_secs>0`，由 systemd RTC 唤醒后转休眠）或 `systemctl suspend`（若休眠延迟为 0）；不再从空闲直接 `hibernate`；`sleep_triggered` 防重复，并在活动/电源唤醒后重武装。环境变量 `PAPAPAD_IDLE_SLEEP_SECS` / `PAPAPAD_IDLE_HIBERNATE_SECS` 覆盖两个值。
- `install-hibernate.sh` 新增：读取用户 `~/.config/papapad/config.toml` 的 `idle.hibernate_after_secs`（无配置默认 1800）写 `/etc/systemd/sleep.conf.d/90-papapad-hibernate.conf` 的 `HibernateDelaySec=<n>s`；备份/回滚该文件。**设置里修改休眠延迟后需重新 sudo 运行 install-hibernate.sh 同步此系统文件。**
- 设置应用新增“睡眠 Modern Standby (0=关闭，秒)”；“睡眠后转休眠 (0=不转，秒)”标签/校验更新（睡眠>0 且 ≥ 息屏；休眠>0 需睡眠>0）。
- 控制中心电源栏：按 Windows 开始菜单习惯只保留「锁屏 / 睡眠 / 重启 / 关机」；**不直接提供手动“休眠”按钮**。`睡眠` → `systemctl suspend`；长期不关机的设备由 idle 自动在睡眠后转 hibernate（`hibernate_after_secs` / `HibernateDelaySec`）管理，等价手机式长期待机。协议/后端临时加的 `AppCommand::Hibernate` 已随按钮一起移除。
- 待验证：`sudo bash scripts/install-hibernate.sh` 重跑同步 sleep.conf.d + 重启主程序后，15 分钟空闲 → s2idle；30 分钟（HibernateDelaySec=1800）后自动从 s2idle 转 hibernate；按电源键唤醒。

### 16:12 真机自动 Modern Standby 链验证
- 15:28:06 主程序重启（新配置 300/480/900/1800 + `HibernateDelaySec=1800s`）。
- 15:38:01 空闲 300s → 自研锁屏；15:41:01 空闲 480s → 关闭显示器；**15:48:01 空闲 900s → `systemctl suspend-then-hibernate`**；日志 `logind PrepareForSleep(start=true) → 启动自研锁屏`、`The system will suspend and later hibernate now!`、`PM: suspend entry (s2idle)`，SSH 断开（进入 Modern Standby）。
- 16:12:40 用户按电源键唤醒（早于 30 分钟的 HibernateDelaySec，因此本次未转 hibernate，属正常）；`PM: Waking up`/`System returned from sleep operation 'suspend-then-hibernate'`；自研 idle 日志 `电源键（屏幕关闭）→ 唤醒显示器（锁屏保持）`，随后 PAM 解锁成功（16:12:44）。**自动 Modern Standby + 电源键唤醒+锁屏保持已验证。**
- 之后 16:14 重启主程序为 105378 并继续功能测试；在未被打断时 30 分钟后自动转 hibernate 的完整链仍待一次不被打扰的休眠周期验证（S4 本身已实测可恢复，见 hibernate-setup.md）。

## 2026-12-18 14:07 增加空闲后系统休眠（hibernate）

- 用户要求：配置项“多久空闲后息屏，多久后休眠（Windows 的休眠 = hibernate）”。
- `[idle]` 新增 `hibernate_after_secs`（默认 **0 = 关闭**；设置应用新增行“系统休眠 hibernate (0=关闭，秒)”，校验：非 0 时须 ≥ 息屏时间）。`spawn(lock_after, off_after, hibernate_after)`；环境变量覆盖 `PAPAPAD_IDLE_HIBERNATE_SECS`。
- idle 逻辑：到点 `systemctl hibernate`（新线程，stdout/stderr 静默，成功/失败写日志）；`hibernate_triggered` 防重复，任何活动/电源键唤醒后清除重新武装；系统在睡眠前仍由 logind PrepareForSleep 触发自研锁屏。
- **本机当前 hibernate 不可用**：`busctl ... CanHibernate` 返回 `s "na"`；只有 3.8G zram swap，无磁盘 swap/resume 参数（cmdline 无 `resume=`）。所以设了时间后到点会尝试 `systemctl hibernate` 并失败（日志会警告），不会真的休眠。要启用 Windows 式硬盘休眠需要 root 配置 btrfs swapfile（≥ RAM 大小）、`resume=UUID=... resume_offset=...`、resume hook / initramfs，再验证；尚未做。
- 构建/测试状态：见后续提交日志。

## 2026-12-24 空闲策略按通电/电池拆分

- 需求：通电时只锁屏息屏、不睡眠不休眠（长时间运行任务）；不通电时用更短超时保续航。
- `[idle]` 配置改为 `[idle.ac]` / `[idle.battery]` 两套，每套含 `lock_after_secs` / `display_off_after_secs` / `sleep_after_secs` / `hibernate_after_secs`。
  - 通电默认：300 / 480 / 0 / 0（不自动睡眠、不自动休眠）。
  - 电池默认：180 / 300 / 600 / 1800（保续航）。
- 兼容：旧版扁平 `[idle]` 字段缺失项按旧默认 300/480/900/1800 补齐后同时迁移到 ac 和 battery，升级后原有行为不变；保存时写新结构。
- `IdleProfile::normalized()` 统一约束：息屏 ≥ 锁定；睡眠为 0 或 ≥ 息屏；未启用睡眠时休眠归 0；设置控件与 idle 后端共用。
- `src/backend/battery.rs` 暴露 `external_power_online()`；`idle.rs` 每轮循环读取外接电源在线状态，变化时记录“电源状态变化 → 切换空闲策略”并即时应用对应阈值，无需重启；`PAPAPAD_IDLE_*_SECS` 调试覆盖仍作用于当前生效档。
- 设置页“电源与锁屏”拆为“通电时”和“不通电（电池）时”两个可折叠分组；电源状态文本显示当前供电来源与生效策略；修改非法值会回写纠正控件。
- `scripts/install-hibernate.sh` 适配新结构（电池档非 0 → 通电档非 0 → 旧扁平 → 1800），HibernateDelaySec 仍是 systemd 全局单值，两套策略共用。
- 待真机验证：插拔电源后自动切换阈值、通电长时间不休眠、电池到点唤醒/休眠链路。

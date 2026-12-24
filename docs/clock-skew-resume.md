# 挂起恢复后时钟 +8 小时跳变（RTC/s2idle）排查与缓解记录

- 日期：2026-12-24
- 设备：Surface Pro 7+，Arch Linux + linux-surface `7.3.10`

## 现象

s2idle 挂起恢复的瞬间，系统时钟短暂 **+8 小时**（Asia/Shanghai 偏移），随后 `systemd-timesyncd`（NTP）在几秒内拉回。

## 根因（两个条件叠加，缺一不可）

1. **上游内核 bug**：`drivers/rtc/class.c` 的 `rtc_resume()` 在 s2idle 最后一次冻结 < 1 秒时，把 `(RTC 原始值 − 系统 UTC)` 当作“睡眠时长”注入内核时钟（kprobe 栈：`rtc_resume → timekeeping_inject_sleeptime64`）。RTC 存 UTC 时该值≈0；RTC 存本地时间且在东时区时 = 时区偏移（本机 = +8h）。
   - [Fedora Bug 2543517](https://bugzilla.redhat.com/show_bug.cgi?id=2543517)
   - 补丁（截至 2026-12-03 未合入上游）“rtc: class: Do not inject sleep time without a suspend snapshot”：[v2](https://lore.kernel.org/all/20261203184549.32164-1-sabri.alperen03@gmail.com/)
2. **Surface 固件/EC 把本地时间写进 `rtc_cmos`**：`RTC in local TZ: no` 只是“如何解读 RTC”的标志，不等于 RTC 内容为 UTC；Surface 在 POST 时可能把 `_GRT`（本地时间）灌进 `rtc_cmos`。
   - [linux-surface #1658](https://github.com/linux-surface/linux-surface/issues/1658)、[#415](https://github.com/linux-surface/linux-surface/issues/415)、[#1497](https://github.com/linux-surface/linux-surface/issues/1497)、[#2251](https://github.com/linux-surface/linux-surface/issues/2251)

## 已做的缓解（用户态，非根治）

1. `systemd-timesyncd` 换国内 NTP 源：`/etc/systemd/timesyncd.conf.d/10-china-ntp.conf`
2. `timesyncd-resume.service`：唤醒后强制重启 timesyncd 立即重同步
3. `hwclock --systohc --utc` + UTC `/etc/adjtime`：把 RTC 内容写成 UTC
4. **pre-suspend 钩子** `/etc/systemd/system-sleep/papapad-rtc-utc`（源码 [scripts/papapad-sync-rtc-utc.sh](../scripts/papapad-sync-rtc-utc.sh)）：每次挂起前把系统时间写回 RTC 并标记 UTC，保证挂起时 RTC 恒为 UTC，使 bug 注入值≈0

## TODO（内核更新后）

- 等 Arch / linux-surface 内核合入上述补丁后：删除 `/etc/systemd/system-sleep/papapad-rtc-utc`，可选删除 `timesyncd-resume.service`。
- 复测判据：冷启动后比较 `cat /sys/class/rtc/rtc0/since_epoch` 与 `date +%s`，差≈+28800 说明固件仍写本地时间；恢复后若不再 +8h 即已根除。

#!/bin/sh
# PaPaPad：挂起前把当前（NTP 已校准的）系统时间写回 RTC 并标记 UTC。
# 规避 Linux 7.3.x 的 rtc_resume() 睡眠时长注入 bug（详见 docs/clock-skew-resume.md）。
# 安装为 systemd-sleep 钩子：/etc/systemd/system-sleep/papapad-rtc-utc
#   systemd 会以 root 调用，参数 $1=pre|post，$2=suspend|hibernate|hybrid-sleep|suspend-then-hibernate。
case "$1" in
  pre) /usr/bin/hwclock --systohc --utc || true ;;
esac
exit 0

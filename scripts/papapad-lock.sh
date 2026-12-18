#!/bin/sh
# PaPaPad 自研锁屏启动脚本（供 Super+Alt+L、swayidle 超时与 before-sleep 使用）。
cd /home/tomdan/PaPaPad || exit 1
exec ./target/debug/papapad --lock > /tmp/papapad-lock.log 2>&1

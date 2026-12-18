#!/bin/sh
# greetd StartSession 的单一可执行入口：重定向 niri-session 的日志，避免蓝字刷到 tty。
exec /usr/bin/niri-session >>/tmp/niri-session.log 2>&1

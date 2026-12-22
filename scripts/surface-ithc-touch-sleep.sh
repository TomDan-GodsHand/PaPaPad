#!/bin/sh
# Stop iptsd cleanly before s2idle sleep and re-trigger hidraw udev add after resume.
case "$1" in
    pre)
        for unit in $(systemctl list-units --type=service --state=active --plain --no-legend "iptsd@*.service" | awk '{print $1}'); do
            systemctl stop "$unit" >/dev/null 2>&1 || true
        done
        ;;
    post)
        sleep 1
        udevadm trigger --action=add --subsystem-match=hidraw >/dev/null 2>&1 || true
        ;;
esac

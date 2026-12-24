#!/bin/sh
# PaPaPad 主机时间同步加固：国内 NTP 源 + 恢复后立即对时 + 校准 RTC 为 UTC。
# 需要 root 权限，用：sudo bash scripts/setup-timesync.sh
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
    echo "请用 sudo 运行：sudo bash $0" >&2
    exit 1
fi

echo "== 1) 写入国内 NTP 源 drop-in =="
mkdir -p /etc/systemd/timesyncd.conf.d
cat > /etc/systemd/timesyncd.conf.d/10-china-ntp.conf <<'EOF'
# PaPaPad：优先使用国内 NTP 源，回退 Arch 官方 pool。
[Time]
NTP=ntp.aliyun.com time.cloud.tencent.com ntp.ntsc.ac.cn
FallbackNTP=0.arch.pool.ntp.org 1.arch.pool.ntp.org 2.arch.pool.ntp.org 3.arch.pool.ntp.org
EOF

echo "== 2) 安装「恢复后立即对时」的服务 =="
cat > /etc/systemd/system/timesyncd-resume.service <<'EOF'
[Unit]
Description=Force systemd-timesyncd resync after suspend/resume
Documentation=man:systemd-timesyncd.service(8)
After=sleep.target

[Service]
Type=oneshot
ExecStart=/usr/bin/systemctl restart systemd-timesyncd

[Install]
WantedBy=sleep.target
EOF

echo "== 3) 校准 RTC 为 UTC（把当前 NTP 已校准的系统时间写入 RTC） =="
hwclock --systohc --utc

echo "== 4) 重载并生效 =="
systemctl daemon-reload
systemctl enable timesyncd-resume.service
systemctl restart systemd-timesyncd
timedatectl set-ntp true

echo
echo "== 校验 =="
timedatectl status
echo
timedatectl timesync-status || true

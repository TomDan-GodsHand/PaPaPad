# 启用正式 hibernate（S4，休眠到盘）

## 当前事实（2026-12-18 14:10）
- 内核支持：`/sys/power/state` = `freeze mem disk`；`/sys/power/disk` 首选 `[platform]`
- logind `CanHibernate` = `na`（`busctl --system call org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager CanHibernate`）
- 根：`/dev/nvme0n1p2[/@]`，btrfs，UUID `7c045d8a-5111-434d-9b00-9ab13bdd80ed`，PARTUUID `060586a7-db0f-4c4e-b573-960119ecbcfe`
- 内存 7.6GiB；只有 zram 3.8GiB swap（不能用于 hibernate），无磁盘 swapfile
- `/proc/cmdline` 无 `resume=`；`/etc/mkinitcpio.conf` HOOKS 无 `resume`；`/boot` 是 vfat、仅 root 可访问，systemd-boot 条目位于 `/boot/loader/entries/*.conf`
- `/boot` 有 928MB 可用；根 btrfs 102GB 可用，足够建 12G swapfile
- PaPaPad 配置已有 `[idle] hibernate_after_secs`（默认 0=关）和设置应用行；到点会调 `systemctl hibernate`，目前因 CanHibernate=na 会失败

## 安装脚本 `scripts/install-hibernate.sh`（需要 sudo）
1. 备份 `/etc/fstab`、`/etc/mkinitcpio.conf`、所有含 `root=PARTUUID=<根>` 的 `/boot/loader/entries/*.conf` 到 `/var/backups/papapad-hibernate-<时间>/`，并生成 `rollback.sh`
2. `/swap/swapfile`：`btrfs filesystem mkswapfile --size 12G`（no-CoW/no-compress），`chmod 600`，`swapon`；`/etc/fstab` 加 `… none swap defaults,pri=200 0 0`（优先于 zram）
3. offset：`btrfs inspect-internal map-swapfile -r /swap/swapfile`；把 `resume=UUID=<root fs UUID> resume_offset=<offset>` 追加到匹配条目的 `options`（先删旧 resume 参数，幂等）
4. `/etc/mkinitcpio.conf` 的 HOOKS 在 `filesystems` 后插入 `resume`（若非存在）；`mkinitcpio -P`
5. 脚本不重启、不调用 hibernate；提示用户手动重启。

## 计划验证（待用户运行脚本 + 重启）
```
sudo bash /home/tomdan/PaPaPad/scripts/install-hibernate.sh
# reboot
busctl --system call org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager CanHibernate   # 期望 s "yes"
# 保存工作后（可在 TTY/终端或让 agent 触发）：
sudo systemctl hibernate
```
- 唤醒：按电源键（固件从 S4 恢复；niri/PaPaPad 电源键 handling 仅在恢复后的桌面会话生效，恢复由内核 resume）。
- 如果恢复失败：用备份 `rollback.sh` 恢复 fstab/mkinitcpio/loader entries 并 `mkinitcpio -P`；swapfile 可 swapoff + 删除 `/swap/swapfile`；或 TTY 登录。
- 若 `CanHibernate` 仍非 yes：看 `journalctl -b -u systemd-logind` 与 `cat /proc/cmdline` 是否包含 resume；检查 `swapon --show` 是否包含 /swap/swapfile。
- 成功后：设置应用「系统休眠 hibernate」填秒数（须 ≥ 息屏时间，0=关闭）；PaPaPad idle 到点 `systemctl hibernate`；睡眠前 logind PrepareForSleep → 自研锁屏。
- 已知风险：Surface 固件/驱动在 platform 模式 hibernate 可能失败；可尝试 `HibernateMode=shutdown`（在 `/etc/systemd/sleep.conf.d`）；首次测试前保存工作，并保留 TTY 回退。

## 2026-12-18 14:42 安装结果验证

- 用户已运行安装脚本并重启：`/proc/cmdline` 含 `resume=UUID=7c045d8a-5111-434d-9b00-9ab13bdd80ed resume_offset=5167480`；`swapon --show` = `/swap/swapfile file 12G 0B PRIO 200` + `/dev/zram0 3.8G 100`；HOOKS 含 `resume`。
- 从 SSH 调 `CanHibernate` 返回 `s "challenge"` 是正常的：`pkaction --action-id org.freedesktop.login1.hibernate --verbose` 显示 `implicit active: yes`，但 `inactive/any: auth_admin_keep`；`loginctl show-session 3` = `Seat=seat0 Type=wayland Remote=no Active=yes State=active`。本地活跃桌面/PaPaPad idle 调用无需认证；SSH 需 `sudo`。`systemctl --no-ask-password hibernate` 在 SSH 报 Access denied（符合预期）。
- 待实际测试：保存工作后本地执行 `systemctl hibernate` 或等 Modern Standby→休眠自动链；看 `systemctl hibernate` 是否成功以及电源键恢复。

## 2026-12-18 14:52 Modern Standby 转换链

- `/sys/power/mem_sleep` = `[s2idle]`（Linux Modern Standby 对应）；systemd 262 支持 `systemctl suspend-then-hibernate`。
- `scripts/install-hibernate.sh` 会额外写 `/etc/systemd/sleep.conf.d/90-papapad-hibernate.conf`：`[Sleep]\nHibernateDelaySec=<n>s`（备份旧文件，rollback 时恢复/删除）。配置拆分为 `[idle.ac]` / `[idle.battery]` 后，脚本按“电池档非 0 值 → 通电档非 0 值 → 旧扁平 `idle.hibernate_after_secs` → 1800”的顺序取值；该延迟是 systemd 全局单值，两套策略共用。
- PaPaPad idle 到 `sleep_after_secs`（默认900）执行 `systemctl suspend-then-hibernate`（若 hibernate_after_secs>0）或 `systemctl suspend`（若=0）；systemd RTC 在 HibernateDelaySec 后唤醒并转 hibernate。
- **需重新运行 `sudo bash /home/tomdan/PaPaPad/scripts/install-hibernate.sh`** 以写入/更新 sleep.conf.d；并在修改 PaPaPad 设置里的休眠延迟后再跑一次。

## 2026-12-18 17:00 改用 EFI HibernateLocation（移除 resume= 启动参数）
- 16:54 重启启动图前出现 `Unable to resume ... continuing boot process`；来源是 initramfs `/usr/lib/systemd/systemd-hibernate-resume`，因为 cmdline 里的 `resume=UUID resume_offset` 让正常冷启动也尝试恢复（无 hibernation image）。
- `install-hibernate.sh` 已改为**移除** loader entries 的 `resume=` 与 `resume_offset=` 参数（仍保留 swapfile / 12G / fstab / HibernateDelaySec=1800s / initramfs `resume` hook）。systemd 262 在 hibernate 时写 EFI `HibernateLocation` 变量（之前实际恢复日志有 `efivarfs: removing variable HibernateLocation-8cf2644b-…`），`systemd-hibernate-resume` 在 initramfs 自动读取该变量；无变量时安静跳过。
- 已 sudo 重跑：备份 `/var/backups/papapad-hibernate-20261218-170031`；entry options 已无 resume 参数；`HOOKS` 仍含 resume；`HibernateDelaySec=1800s`。需下次重启 + 一次真实 hibernate 测试确认恢复仍然工作。

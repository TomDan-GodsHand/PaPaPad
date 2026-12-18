# 启动/关机画面优化（2026-12-18 16:18）

## 用户反馈
- 开机动画出现太慢
- 关机没有动画
- 能否不展示 systemd-boot 菜单，直接启动

## 16:16 重启后的基线（`systemd-analyze time`）
- firmware 2.911s + **loader 4.920s** + kernel 2.250s + userspace 3.382s = **13.464s**
- `systemd-udev-settle.service` 1.635s（x），`papapad-splash.service` 1.323s 启动后才画；日志 00:16:15 开始、00:16:17 才画完
- `/boot/loader/loader.conf`：`timeout 3`、default linux-surface.conf
- kernel cmdline 没有 `quiet` / `loglevel=3`
- splash unit 有 `After=systemd-udev-settle.service` `Wants=...` `ConditionPathExists=/dev/fb0`，没有 ExecStop

## 本轮修改
1. **不展示 systemd-boot 菜单**：`/boot/loader/loader.conf` `timeout 3` → **`timeout 0`**；默认项仍是 `linux-surface.conf`。备份 `/var/backups/papapad-boot-20261218-161847/loader.conf`。
2. **减少控制台输出**：两个 loader entry options 追加 `quiet loglevel=3`（并保留 resume=UUID/resume_offset）；备份在同一个 boot 备份目录。`scripts/optimize-boot.sh` 会自动做 1/2 并打印回滚。
3. **启动画面尽早开始**：`config/papapad-splash.service` 去掉 `After=systemd-udev-settle.service`、`Wants=...`、`ConditionPathExists=/dev/fb0`；保留 `After=local-fs.target systemd-vconsole-setup.service`、`Before=greetd.service display-manager.service`。`boot_splash.rs` 在 `--boot-splash` 时最多等待 4s 让 fb0/sysfs 出现（每 100ms），避免服务启动太早而跳过。
4. **关机画面**：新增 `assets/shutdown-splash.png`（与启动图同版式；“自研桌面外壳 · 正在关机”）；`papapad --shutdown-splash` → `boot_splash::run_shutdown()`。splash service 改 `RemainAfterExit=yes` + `ExecStop=/usr/local/bin/papapad-splash --shutdown-splash`。
   - 启动顺序 `Before=greetd/display-manager` 的反序停止 = greetd/niri 停止后、关机树末尾才执行 ExecStop，因此在图形会话退出后向 fb0 画关机图；`quiet loglevel=3` 减少后续 console 覆盖。
5. `scripts/install-splash.sh` 已重新执行（新二进制/新 unit `/etc/systemd/system/papapad-splash.service`）；`scripts/optimize-boot.sh` 已执行（备份 `/var/backups/papapad-boot-20261218-161847`）。
6. `cargo build` 无 warning；`cargo test` 29 passed；fakefb 测试 `--shutdown-splash` exit 0（绘制 2736×1824 32bpp 成功）。

## 待重启验证 / 注意
- **本次改动后的第一次重启**：systemd-boot timeout=0 → 不再显示菜单等待；kernel quiet → 更少文字；splash 不再等 udev-settle（省 1.6s）→ 更早出现。预期 loader 4.92s 减少约 3s、splash 起始提前 ~1.6s。
- **关机画面**：当前 boot 的 splash 实例是在旧 unit（无 RemainAfterExit/ExecStop）下跑完的；已 `daemon-reload` 但当前实例可能仍非 active。计划执行一次 `sudo systemctl start papapad-splash.service` 让它以新 unit 保持 active（会立刻向 fb0 绘制启动图一次，niri 下一帧会覆盖，可能闪一下）；之后**下一次关机/重启**才会执行 ExecStop 显示关机图。若未执行 start，则需要先重启一次（新 unit 生效），再关机才能看到。看日志：`journalctl -b -u papapad-splash` 应有 shutdown 绘制行。
- 如果启动项改坏无法启动：TTY 或恢复备份 `/var/backups/papapad-boot-20261218-161847/`；splash 回滚：`sudo systemctl disable --now papapad-splash.service`（或恢复旧 unit）。备份原 loader.conf 与 entries 都是 `timeout 3`、无 quiet 的版本。
- 下一步可选：把 splash 二进制换成 release 构建可把 1.3s 绘图降到几十毫秒；把画面放 initramfs 可更早显示（尚未做）。

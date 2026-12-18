# 灵动岛媒体卡片（IslandCard，MVP）

## 功能
- 顶栏灵动岛在有 MPRIS 媒体时显示媒体摘要；点击灵动岛 → `papapad-island-card` 全屏 Overlay 弹出顶部居中卡片（margin-top 44px）。
- 卡片：♪ 封面图标（48px 圆角蓝色）、曲名/歌手（单行省略）、三个按钮「上一首 / 播放暂停 / 下一首」，分别发送 `AppCommand::MprisControl(Previous|PlayPause|Next)`。
- 点击遮罩空白处关闭；媒体被撤回/`MprisUpdated(None)` 时自动关闭；没有媒体时点击灵动岛不弹卡片。
- 跟随主题（theme-light/dark）与形态（mode-desktop/tablet）。
- 调试：`PAPAPAD_SHOW_ISLAND_CARD=1 papapad` 启动 1.5 秒后注入演示曲目并打开卡片（用于截图）。

## 实现
- `src/ui/island_card.rs`：独立 GTK4 `ApplicationWindow` + `gtk4-layer-shell`（Layer::Overlay，全屏遮罩，KeyboardMode::None）；Rc UI；`set_track(Option<&MprisTrackState>)` 更新/自动收起；theme/form 方法。
- `src/ui/topbar.rs`：`island_button` 点击 → `island_card.toggle()`；`MprisUpdated` → `refresh_island()` 后同步 `set_track`；`TopEdgeDrag`/`PowerMenuRequested` 时关闭卡片；主题/形态同步；`PAPAPAD_SHOW_ISLAND_CARD` 调试。
- `style/main.css`：`.island-card-*` 样式（半透明遮罩、面板、封面、标题/歌手、三个 52×48 控制按钮）。

## 验证（2026-12-18 16:14）
- `cargo build` 无 warning；`cargo test` 29 passed。
- 通过 `PAPAPAD_SHOW_ISLAND_CARD=1` 启动 + `niri screenshot-screen` 截图 `island-card1.png`：顶部居中白色圆角卡片，蓝色 ♪ 封面、标题「灵动岛媒体卡片」、歌手「PaPaPad 自研桌面」、三个按钮（⏮ / ⏸ / ⏭）清晰可见；日志 `灵动岛媒体卡片打开`。
- 截图后已恢复普通主程序（pid 105378）。
- 未验证：真实播放器 MPRIS 的点击控制（本机没有活动播放器，只有 activatable playerctld）；不阻塞 MVP。

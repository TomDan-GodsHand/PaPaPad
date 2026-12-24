#!/usr/bin/env python3
"""生成 PaPaPad 开始菜单重设计稿（SVG + PNG 预览）。

设计约束（来自用户）：
- 全屏开始菜单，但通过动态 layer-shell 边距把 TopBar 与 Dock「留出」，不被遮挡/压暗、仍可点；
  顶栏高桌面 30 / 平板 34（config.topbar.*），Dock 厚 56、位置可上/下/左/右、平板隐藏（exclusive_zone=0）。
- 继承现有两种应用展现形态：`Column`（居中单列 A–Z 列表）与 `Fullscreen`（图标网格）。
- 搜索框打开不自动聚焦；关闭再打开清空；带搜索历史 + 联想。
- 菜单左下角竖排三个 papapad 应用（设置 / 日历 / 应用中心）。
- 强调色可配置（theme.accent），示例用 Fluent 2 蓝。
用法：
    python3 scripts/gen-startmenu-mockups.py          # 生成 SVG
    python3 scripts/gen-startmenu-mockups.py --png    # 额外转 PNG
"""
import datetime
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
OUT = os.path.join(ROOT, "docs", "mockups")

W, H = 1560, 1040
DOCK_THICK = 56

CARD = "#FFFFFF"
TEXT = "#1C1C1C"
SECONDARY = "#5D5D5D"
ACCENT = "#0078D4"
ACCENT_SOFT = "rgba(0,120,212,0.12)"
BORDER = "rgba(0,0,0,0.06)"
BORDER_STRONG = "rgba(0,0,0,0.12)"
HOVER = "rgba(0,0,0,0.05)"
FONT = "Noto Sans CJK SC, Noto Sans SC, sans-serif"

ICON_GEAR = ("M10.2 3.2 L13.8 2.8 L14.4 5.6 L17.0 6.8 L19.4 5.2 L21.0 8.4 L18.6 10.6 "
             "L19.0 13.4 L21.4 15.2 L19.4 18.4 L16.8 17.0 L14.2 18.6 L13.6 21.4 L9.8 21.0 "
             "L9.4 18.2 L6.8 16.8 L4.4 18.4 L2.8 15.0 L5.4 13.0 L5.0 10.0 L2.6 8.2 L4.8 5.0 "
             "L7.2 6.6 L9.6 5.2 Z")
ICON_CAL = "M3.8 6.4 L20.2 4.6 L19.0 20.0 L3.4 19.2 Z"
ICON_STORE = ("M15.6 7.4 L10.6 12.2 L16.2 16.4 C14.6 19.6 10.6 21.0 6.8 19.8 C3.4 18.6 "
              "1.9 14.8 2.8 10.8 C3.6 6.4 7.4 3.6 11.4 4.2 C13.2 4.5 14.8 5.8 15.6 7.4 Z")
ICON_START = "M8.4 2.4 L5.2 21.6 M5.2 5.0 L19.2 2.0 C20.4 6.8 18.8 12.2 14.0 13.4 L4.6 13.2"


def _wd():
    d = datetime.date(2026, 12, 24)
    names = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"]
    return f"{d.month}月{d.day}日 {names[d.weekday()]} 11:14"


def svg_head():
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" '
            f'viewBox="0 0 {W} {H}" font-family="{FONT}">')


def defs():
    return f"""
<defs>
  <linearGradient id="wp" x1="0" y1="0" x2="1" y2="1">
    <stop offset="0" stop-color="#E4EFFB"/>
    <stop offset="0.55" stop-color="#F3F3F3"/>
    <stop offset="1" stop-color="#E9F2FA"/>
  </linearGradient>
  <radialGradient id="bloomA" cx="0.68" cy="0.16" r="0.85">
    <stop offset="0" stop-color="{ACCENT}" stop-opacity="0.20"/>
    <stop offset="1" stop-color="{ACCENT}" stop-opacity="0"/>
  </radialGradient>
  <radialGradient id="bloomB" cx="0.12" cy="0.9" r="0.8">
    <stop offset="0" stop-color="#3AA6F0" stop-opacity="0.16"/>
    <stop offset="1" stop-color="#3AA6F0" stop-opacity="0"/>
  </radialGradient>
  <linearGradient id="acrylicTop" x1="0" y1="0" x2="0" y2="1">
    <stop offset="0" stop-color="rgba(255,255,255,0.45)"/>
    <stop offset="1" stop-color="rgba(255,255,255,0)"/>
  </linearGradient>
  <filter id="shSm" x="-60%" y="-60%" width="220%" height="220%">
    <feDropShadow dx="0" dy="2" stdDeviation="5" flood-color="#0F172A" flood-opacity="0.10"/>
  </filter>
</defs>
"""


def wallpaper():
    return (
        f'<rect width="{W}" height="{H}" fill="url(#wp)"/>'
        f'<circle cx="{W*0.68}" cy="{H*0.14}" r="620" fill="url(#bloomA)"/>'
        f'<circle cx="{W*0.12}" cy="{H*0.92}" r="560" fill="url(#bloomB)"/>'
    )


def margins(topbar_h, dock_pos, dock_thick, dock_visible):
    """动态留白：top 恒为顶栏高；dock 所在边且桌面可见时留其厚度。"""
    m = {"top": topbar_h, "bottom": 0, "left": 0, "right": 0}
    if dock_visible and dock_pos in m:
        m[dock_pos] = dock_thick
    return m


def scrim(m):
    """内容区 Acrylic 亚克力材质（亮 rgba(249,249,249,0.85)），不是 Smoke 暗化遮罩。"""
    w = W - m["left"] - m["right"]
    h = H - m["top"] - m["bottom"]
    return (f'<rect x="{m["left"]}" y="{m["top"]}" width="{w}" height="{h}" '
            f'fill="rgba(249,249,249,0.85)"/>'
            f'<rect x="{m["left"]}" y="{m["top"]}" width="{w}" height="140" '
            f'fill="url(#acrylicTop)"/>')


def topbar(h):
    return f"""
<g>
  <text x="18" y="{h-8}" font-size="12.5" font-weight="700" fill="{TEXT}">{_wd()}</text>
  <g transform="translate({W-216},{(h-20)/2})">
    <path d="M0 8 A18 18 0 0 1 36 8" fill="none" stroke="{TEXT}" stroke-width="2.6" stroke-linecap="round"/>
    <path d="M8 14 A12 12 0 0 1 28 14" fill="none" stroke="{TEXT}" stroke-width="2.6" stroke-linecap="round"/>
    <circle cx="18" cy="19" r="2.4" fill="{TEXT}"/>
    <g transform="translate(50,1)">
      <rect x="0" y="0" width="24" height="11" rx="3" fill="none" stroke="{TEXT}" stroke-width="1.8"/>
      <rect x="2.4" y="2.4" width="15.5" height="6.2" rx="1.4" fill="{TEXT}"/>
      <rect x="25" y="3.6" width="2.4" height="3.8" rx="1.2" fill="{TEXT}"/>
    </g>
    <text x="104" y="12" font-size="12.5" font-weight="700" fill="{TEXT}">86%</text>
  </g>
</g>
"""


def round_tile(x, y, s, color, rx=8):
    return f'<rect x="{x}" y="{y}" width="{s}" height="{s}" rx="{rx}" fill="{color}"/>'


def glyph(x, y, s, text, color="#FFFFFF", size=20):
    return (f'<text x="{x + s/2}" y="{y + s/2}" font-size="{size}" font-weight="700" '
            f'fill="{color}" text-anchor="middle" dominant-baseline="central">{text}</text>')


DOCK_ICONS = [
    ("start", ACCENT),
    ("火", "#FF6B1A"),
    ("&gt;_", "#20232E"),
    ("文", "#2EA3F2"),
    ("签", "#3AA757"),
]


def _dock_icon(cx, cy, s, g, color):
    parts = [round_tile(cx, cy, s, color, rx=9)]
    if g == "start":
        parts.append(f'<g transform="translate({cx+8},{cy+8}) scale({(s-16)/24.0})">'
                     f'<path d="{ICON_START}" fill="none" stroke="#FFFFFF" stroke-width="3.2" '
                     f'stroke-linecap="round" stroke-linejoin="round"/>'
                     f'<circle cx="17.4" cy="19.6" r="1.7" fill="#FFFFFF" opacity="0.85"/></g>')
    else:
        parts.append(glyph(cx, cy, s, g, size=18 if len(g) > 1 else 20))
    return "\n".join(parts)


def dock_horizontal(edge):
    """edge = 'bottom' | 'top'"""
    s, gap = 40, 12
    total = len(DOCK_ICONS) * s + (len(DOCK_ICONS) - 1) * gap
    x = (W - total) / 2
    y = (H - s - 9) if edge == "bottom" else (DOCK_THICK - s - 9)
    parts = []
    for i, (g, color) in enumerate(DOCK_ICONS):
        cx = x + i * (s + gap)
        parts.append(_dock_icon(cx, y, s, g, color))
        if i in (1, 3):
            ry = y + s + 6 if edge == "bottom" else y - 6
            parts.append(f'<circle cx="{cx+s/2}" cy="{ry}" r="2.2" fill="{ACCENT}"/>')
    return "\n".join(parts)


def dock_vertical(edge):
    s, gap = 40, 12
    total = len(DOCK_ICONS) * s + (len(DOCK_ICONS) - 1) * gap
    y0 = (H - total) / 2
    x = 8 if edge == "left" else (W - DOCK_THICK + 8)
    parts = []
    for i, (g, color) in enumerate(DOCK_ICONS):
        cy = y0 + i * (s + gap)
        parts.append(_dock_icon(x, cy, s, g, color))
        if i in (1, 3):
            dx = x + s + 6 if edge == "left" else x - 6
            parts.append(f'<circle cx="{dx}" cy="{cy+s/2}" r="2.2" fill="{ACCENT}"/>')
    return "\n".join(parts)


def search_box(x, y, w, h, query="", history_icon=True):
    parts = [f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="4" fill="{CARD}" '
             f'stroke="{BORDER_STRONG}" stroke-width="1" filter="url(#shSm)"/>']
    parts.append(f'<g transform="translate({x+14},{y+h/2-8})">'
                 f'<circle cx="5" cy="5" r="4.4" fill="none" stroke="{SECONDARY}" stroke-width="2"/>'
                 f'<path d="M8.4 8.4 L13 13" fill="none" stroke="{SECONDARY}" stroke-width="2" '
                 f'stroke-linecap="round"/></g>')
    if query:
        parts.append(f'<text x="{x+36}" y="{y+h/2}" font-size="15" fill="{TEXT}" '
                     f'dominant-baseline="central">{query}</text>')
    else:
        parts.append(f'<text x="{x+36}" y="{y+h/2}" font-size="15" fill="#8A8A8A" '
                     f'dominant-baseline="central">搜索应用…</text>')
    if history_icon:
        parts.append(f'<g transform="translate({x+w-28},{y+h/2-7})">'
                     f'<circle cx="7" cy="7" r="5.6" fill="none" stroke="{SECONDARY}" stroke-width="1.8"/>'
                     f'<path d="M7 4.4 V7 L9 8.6" fill="none" stroke="{SECONDARY}" stroke-width="1.8" '
                     f'stroke-linecap="round"/></g>')
    return "\n".join(parts)


def _papapad_paths(kind, ix, iy, k):
    if kind == "settings":
        return (f'<g transform="translate({ix},{iy}) scale({k})">'
                f'<path d="{ICON_GEAR}" fill="none" stroke="{ACCENT}" stroke-width="2.4" '
                f'stroke-linecap="round" stroke-linejoin="round"/>'
                f'<circle cx="11.6" cy="12.2" r="3.0" fill="none" stroke="{ACCENT}" stroke-width="2.6"/>'
                f'<circle cx="12.4" cy="11.6" r="0.9" fill="{ACCENT}" opacity="0.65"/></g>')
    if kind == "calendar":
        return (f'<g transform="translate({ix},{iy}) scale({k})">'
                f'<path d="{ICON_CAL}" fill="none" stroke="{ACCENT}" stroke-width="2.6" '
                f'stroke-linecap="round" stroke-linejoin="round"/>'
                f'<line x1="3.8" y1="9.8" x2="19.8" y2="8.2" stroke="{ACCENT}" stroke-width="2.7"/>'
                f'<circle cx="7.8" cy="13.2" r="1.2" fill="{ACCENT}" opacity="0.58"/>'
                f'<circle cx="12.2" cy="12.8" r="1.2" fill="{ACCENT}" opacity="0.58"/>'
                f'<circle cx="16.0" cy="12.2" r="1.2" fill="{ACCENT}" opacity="0.58"/>'
                f'<circle cx="8.2" cy="16.6" r="1.2" fill="{ACCENT}" opacity="0.58"/>'
                f'<circle cx="13.2" cy="16.0" r="2.1" fill="{ACCENT}"/></g>')
    if kind == "store":
        return (f'<g transform="translate({ix},{iy}) scale({k})">'
                f'<path d="{ICON_STORE}" fill="none" stroke="{ACCENT}" stroke-width="2.5" '
                f'stroke-linecap="round" stroke-linejoin="round"/>'
                f'<circle cx="9.6" cy="7.8" r="1.15" fill="{ACCENT}"/>'
                f'<circle cx="15.8" cy="12.0" r="1.1" fill="{ACCENT}" opacity="0.62"/>'
                f'<circle cx="18.8" cy="11.6" r="1.45" fill="{ACCENT}" opacity="0.72"/>'
                f'<circle cx="21.6" cy="12.2" r="1.75" fill="{ACCENT}"/></g>')
    return ""


def papapad_icon(x, y, s, kind, label=None):
    parts = [round_tile(x, y, s, ACCENT_SOFT, rx=8)]
    inner = s * 0.62
    ix = x + (s - inner) / 2
    iy = y + (s - inner) / 2
    k = inner / 24.0
    parts.append(_papapad_paths(kind, ix, iy, k))
    if label:
        parts.append(f'<text x="{x+s+10}" y="{y+s/2}" font-size="13" fill="{TEXT}" '
                     f'dominant-baseline="central">{label}</text>')
    return "\n".join(parts)


def papapad_bare(x, y, s, kind):
    """左下角图标：无背景底色、无文字标题，点击区域仍按热区留白。"""
    inner = s * 0.78
    ix = x + (s - inner) / 2
    iy = y + (s - inner) / 2
    return _papapad_paths(kind, ix, iy, inner / 24.0)


def bottom_icons(m, s=32):
    gap = 14
    x = m["left"] + 28
    y0 = H - m["bottom"] - 24 - (3 * s + 2 * gap)
    return "\n".join([
        papapad_bare(x, y0, s, "settings"),
        papapad_bare(x, y0 + s + gap, s, "calendar"),
        papapad_bare(x, y0 + 2 * (s + gap), s, "store"),
    ])


def tooltip(x, y, text):
    """悬停 tooltip 示意（静态稿只画一个代表）。"""
    w = 12 + len(text) * 12
    return (f'<g filter="url(#shSm)">'
            f'<rect x="{x}" y="{y}" width="{w}" height="24" rx="4" fill="#2C2C2C"/>'
            f'<text x="{x+6}" y="{y+12}" font-size="11" fill="#FFFFFF" '
            f'dominant-baseline="central">{text}</text></g>')


def power_button(m, s=40):
    x = W - m["right"] - 24 - s
    y = H - m["bottom"] - 24 - s
    parts = [f'<g filter="url(#shSm)"><rect x="{x}" y="{y}" width="{s}" height="{s}" '
             f'rx="8" fill="{CARD}" stroke="{BORDER}"/></g>']
    parts.append(f'<g transform="translate({x+12},{y+12})">'
                 f'<path d="M8 1.6 V7.6" stroke="{TEXT}" stroke-width="2.4" stroke-linecap="round"/>'
                 f'<path d="M12 4 A6.5 6.5 0 1 0 16 8.2" fill="none" stroke="{TEXT}" '
                 f'stroke-width="2.2" stroke-linecap="round"/></g>')
    return "\n".join(parts)


def app_tile(x, y, s, color, name, glyph_text):
    icon = round_tile(x, y, s, color, rx=10)
    g = glyph(x, y, s, glyph_text, size=24)
    label = (f'<text x="{x+s/2}" y="{y+s+18}" font-size="12" fill="{TEXT}" '
             f'text-anchor="middle">{name}</text>')
    return icon + g + label


GRID_APPS = [
    ("#FF6B1A", "火狐浏览器", "火"), ("#2EA3F2", "文件", "文"),
    ("#20232E", "终端", "&gt;_"), ("#3AA757", "便签", "签"),
    ("#7C4DFF", "音乐", "乐"), ("#E91E8C", "照片", "照"),
    ("#64748B", "系统设置", "设"), ("#E53935", "视频", "视"),
    ("#1E88E5", "邮件", "邮"), ("#34A853", "地图", "图"),
    ("#03A9F4", "天气", "天"), ("#607D8B", "时钟", "钟"),
    ("#795548", "计算器", "计"), ("#F4511E", "录音", "录"),
    ("#00897B", "相机", "相"), ("#1565C0", "文档", "档"),
    ("#2E7D32", "表格", "表"), ("#C2185B", "演示", "演"),
    ("#455A64", "下载", "下"), ("#8E24AA", "回收站", "回"),
    ("#00ACC1", "帮助", "助"), ("#5E35B1", "反馈", "反"),
    ("#0D47A1", "应用中心", "店"), ("#0078D4", "日历", "历"),
]

# Column 形态示例行： (字母, [(名称, 颜色, 字形)])
COLUMN_ROWS = [
    ("A", [("应用中心", "#0D47A1", "店")]),
    ("F", [("火狐浏览器", "#FF6B1A", "火"), ("文件", "#2EA3F2", "文")]),
    ("J", [("计算器", "#795548", "计")]),
    ("M", [("音乐", "#7C4DFF", "乐")]),
    ("P", [("PaPaPad 设置", "#64748B", "设")]),
    ("R", [("Rnote 便签", "#3AA757", "签")]),
    ("T", [("终端", "#20232E", "&gt;_")]),
]


def form_column(m, topbar_h, caption_title, caption_sub, query_state=False):
    parts = [wallpaper(), scrim(m)]
    col_w = 400
    x = (W - col_w) / 2
    # 搜索框（打开不自动聚焦）
    parts.append(search_box(x, m["top"] + 30, col_w, 44))
    if query_state:
        # 搜索历史 + 联想演示
        parts.append(f'<rect x="{x}" y="{m["top"]+82}" width="{col_w}" height="30" rx="4" '
                     f'fill="{HOVER}"/>')
        parts.append(f'<text x="{x+12}" y="{m["top"]+97}" font-size="12" fill="{SECONDARY}" '
                     f'dominant-baseline="central">最近搜索 · 火狐浏览器 / 终端 / 设置</text>')
        parts.append(f'<rect x="{x}" y="{m["top"]+116}" width="{col_w}" height="30" rx="4" '
                     f'fill="{ACCENT_SOFT}"/>')
        parts.append(f'<text x="{x+12}" y="{m["top"]+131}" font-size="12" fill="{ACCENT}" '
                     f'dominant-baseline="central">→ 联想 · 火狐浏览器（Firefox）</text>')
        y = m["top"] + 166
    else:
        y = m["top"] + 92
    # 居中单列 A–Z（继承 Column 形态）
    for letter, rows in COLUMN_ROWS:
        parts.append(f'<text x="{x+2}" y="{y+12}" font-size="12" font-weight="700" '
                     f'fill="{ACCENT}">{letter}</text>')
        y += 22
        for (name, color, g) in rows:
            parts.append(f'<rect x="{x}" y="{y}" width="{col_w}" height="46" rx="4" fill="none"/>')
            parts.append(round_tile(x + 8, y + 7, 32, color, rx=7))
            parts.append(glyph(x + 8, y + 7, 32, g, size=15))
            parts.append(f'<text x="{x+52}" y="{y+23}" font-size="14" fill="{TEXT}" '
                         f'dominant-baseline="central">{name}</text>')
            y += 48
        y += 7
    parts.append(bottom_icons(m))
    parts.append(power_button(m))
    parts.append(caption(caption_title, caption_sub))
    return "\n".join(parts) + "\n"


def form_grid(m, cols, tile, gap, caption_title, caption_sub):
    parts = [wallpaper(), scrim(m)]
    sw = 480
    parts.append(search_box((W - sw) / 2, m["top"] + 30, sw, 46))
    total_w = cols * tile + (cols - 1) * gap
    x0 = (W - total_w) / 2
    y = m["top"] + 104
    cx = x0
    for i, (color, name, g) in enumerate(GRID_APPS):
        parts.append(app_tile(cx, y, tile, color, name, g))
        cx += tile + gap
        if (i + 1) % cols == 0:
            cx = x0
            y += tile + 34
    parts.append(bottom_icons(m))
    parts.append(power_button(m))
    parts.append(caption(caption_title, caption_sub))
    return "\n".join(parts) + "\n"


def caption(title, sub):
    return (
        f'<g filter="url(#shSm)">'
        f'<rect x="18" y="42" width="280" height="52" rx="8" fill="{CARD}" stroke="{BORDER}"/>'
        f'<rect x="18" y="42" width="4" height="52" rx="2" fill="{ACCENT}"/>'
        f'<text x="34" y="64" font-size="14" font-weight="700" fill="{TEXT}">{title}</text>'
        f'<text x="34" y="84" font-size="11" fill="{SECONDARY}">{sub}</text>'
        f'</g>'
    )


def build_column_desktop():
    m = margins(30, "bottom", DOCK_THICK, True)
    body = form_column(m, 30, "Column · 桌面", "顶栏 30 · Dock 底 56 · 留白动态")
    # 演示：左下角图标悬停 tooltip（无文字标题、无背景底色）
    return body + topbar(30) + "\n" + dock_horizontal("bottom") + "\n" + tooltip(72, 840, "设置")


def build_grid_desktop():
    m = margins(30, "bottom", DOCK_THICK, True)
    body = form_grid(m, 7, 100, 20, "Fullscreen · 桌面", "顶栏 30 · Dock 底 56 · 7 列网格")
    return body + topbar(30) + "\n" + dock_horizontal("bottom")


def build_grid_tablet():
    # 平板：顶栏 34，Dock 隐藏（exclusive_zone=0），内容延伸到底
    m = margins(34, "bottom", DOCK_THICK, False)
    body = form_grid(m, 5, 110, 20, "Fullscreen · 平板", "顶栏 34 · Dock 隐藏 · 5 列网格")
    return body + topbar(34)


def build_column_dock_left():
    m = margins(30, "left", DOCK_THICK, True)
    body = form_column(m, 30, "Column · Dock 在左", "顶栏 30 · Dock 左 56 · 左侧留白")
    return body + topbar(30) + "\n" + dock_vertical("left")


SCENES = [
    ("09-startmenu-column-desktop", build_column_desktop),
    ("10-startmenu-grid-desktop", build_grid_desktop),
    ("11-startmenu-grid-tablet", build_grid_tablet),
    ("12-startmenu-column-dock-left", build_column_dock_left),
]


def main():
    os.makedirs(OUT, exist_ok=True)
    png = "--png" in sys.argv
    for name, fn in SCENES:
        body = svg_head() + defs() + fn() + "</svg>"
        svg_path = os.path.join(OUT, name + ".svg")
        with open(svg_path, "w", encoding="utf-8") as f:
            f.write(body)
        print("wrote", svg_path)
        if png:
            png_path = os.path.join(OUT, name + ".png")
            subprocess.run(["rsvg-convert", "-w", str(W), "-h", str(H),
                            svg_path, "-o", png_path], check=True)
            print("wrote", png_path)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""生成 PaPaPad 自研 Polkit 认证代理的界面设计稿（SVG + PNG 预览）。

设计约束（来自 docs/polkit-agent.md 与现有界面）：
- Fluent 2 视觉语言，沿用当前 PaPaPad 面板的圆角与柔和阴影；默认强调色 Fluent 蓝。
- 全屏 Smoke 遮罩（遮罩不响应点击取消） + 前景 Acrylic 亚克力卡片
  （半透明 + 背景模糊 + 顶部高光/白边），不是不透明 Card 底。
- 桌面模式：图标 + 标题 + 账户行 + 密码框 + 提示 + 详情链接 + 取消/验证；
- 平板模式：同一张卡片靠上，底部为 fcitx5 → VkbdBridge 自动唤起的 wvkbd。
- 桌面亮/暗两套、平板亮色 + 错误重试一套；背景刻意放半屏终端 / 平板图标墙，
  以便在静态稿里看出 Acrylic 对背景的模糊与透色。
- 强调色按当前配置 theme.accent（#EB762A）生成，亮/暗两态均按 build_accent_css 的规则派生；
  16 号板展示 5 组预设。主设计稿遵循 ui-spec：400px 模态宽、12/8/4 圆角阶梯、
  输入框 2px Accent 焦点底线、按钮/AccountRow 等使用对应 token。

用法：
    python3 scripts/gen-polkit-agent-mockups.py          # 生成 SVG
    python3 scripts/gen-polkit-agent-mockups.py --png    # 额外转 PNG（依赖 rsvg-convert）
    python3 scripts/gen-polkit-agent-mockups.py --png --accent "#0078D4"
"""
import html
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
OUT = os.path.join(ROOT, "docs", "mockups")

FONT = "Noto Sans CJK SC, Noto Sans SC, sans-serif"
MONO = "JetBrains Mono, DejaVu Sans Mono, monospace"

TITLE = "管理系统服务需要身份验证"
SUBTITLE = "输入账户密码以确认此项系统操作"
USER_NAME = "tomdan"
USER_DESC = "管理员账户"
HINT = "密码仅用于本次系统授权，不会被保存。"
ERROR = "密码不正确，请重试。"


def esc(text):
    return html.escape(text, quote=True)


def txt(x, y, text, size=13, fill="#1C1C1C", weight=None, anchor=None,
        family=None, opacity=None, extra=""):
    attrs = [
        f'x="{x}"', f'y="{y}"', f'font-size="{size}"',
        f'fill="{fill}"',
    ]
    if weight is not None:
        attrs.append(f'font-weight="{weight}"')
    if anchor is not None:
        attrs.append(f'text-anchor="{anchor}"')
    if family is not None:
        attrs.append(f'font-family="{family}"')
    if opacity is not None:
        attrs.append(f'opacity="{opacity}"')
    if extra:
        attrs.append(extra)
    return f'<text {" ".join(attrs)}>{esc(text)}</text>'


LIGHT = {
    "name": "light",
    "text": "#1C1C1C",
    "secondary": "#5D5D5D",
    "tertiary": "#8A8A8A",
    "accent": "#0078D4",
    "accent_fg": "#FFFFFF",
    "card_bg": "#FFFFFF",
    "acrylic_bg": "#F9F9F9",
    "acrylic_op": 0.85,
    "shine_op": 0.50,
    "border": "#FFFFFF",
    "border_op": 0.60,
    "badge_bg": "#E8F2FC",
    "badge_bg_op": 1.0,
    "row_bg": "#FFFFFF",
    "row_bg_op": 0.50,
    "row_border": "#000000",
    "row_border_op": 0.06,
    "field_bg": "#FFFFFF",
    "field_bg_op": 0.70,
    "field_border": "#000000",
    "field_border_op": 0.10,
    "cancel_bg": "#FFFFFF",
    "cancel_bg_op": 0.70,
    "cancel_border": "#000000",
    "cancel_border_op": 0.14,
    "cancel_text": "#1C1C1C",
    "critical": "#C42B1C",
    "hint": "#5D5D5D",
    "scrim": "#0A1220",
    "scrim_op": 0.30,
    "topbar_bg": "#FFFFFF",
    "topbar_bg_op": 0.62,
    "topbar_text": "#1C1C1C",
    "dock_bg": "#FFFFFF",
    "dock_bg_op": 0.74,
    "dock_border": "#000000",
    "dock_border_op": 0.08,
    "shadow_op": 0.26,
    "pill_bg": "#0078D4",
    "pill_bg_op": 0.12,
    "pill_text": "#0078D4",
    "kb_bg": "#D6DDE7",
    "kb_key": "#FBFCFE",
    "kb_key_op": 1.0,
    "kb_special": "#BCC8D8",
    "kb_special_op": 1.0,
    "kb_text": "#1C1C1C",
    "kb_border": "#000000",
    "kb_border_op": 0.08,
}

DARK = {
    "name": "dark",
    "text": "#FFFFFF",
    "secondary": "#C5C5C5",
    "tertiary": "#9A9A9A",
    "accent": "#60CDFF",
    "accent_fg": "#1C1C1C",
    "card_bg": "#2C2C2C",
    "acrylic_bg": "#2C2C2C",
    "acrylic_op": 0.82,
    "shine_op": 0.08,
    "border": "#FFFFFF",
    "border_op": 0.14,
    "badge_bg": "#1E3B4C",
    "badge_bg_op": 1.0,
    "row_bg": "#FFFFFF",
    "row_bg_op": 0.07,
    "row_border": "#FFFFFF",
    "row_border_op": 0.08,
    "field_bg": "#FFFFFF",
    "field_bg_op": 0.06,
    "field_border": "#FFFFFF",
    "field_border_op": 0.12,
    "cancel_bg": "#FFFFFF",
    "cancel_bg_op": 0.06,
    "cancel_border": "#FFFFFF",
    "cancel_border_op": 0.18,
    "cancel_text": "#FFFFFF",
    "critical": "#FF99A4",
    "hint": "#C5C5C5",
    "scrim": "#000000",
    "scrim_op": 0.50,
    "topbar_bg": "#0D1320",
    "topbar_bg_op": 0.62,
    "topbar_text": "#E8EEF7",
    "dock_bg": "#1B2230",
    "dock_bg_op": 0.82,
    "dock_border": "#FFFFFF",
    "dock_border_op": 0.10,
    "shadow_op": 0.55,
    "pill_bg": "#60CDFF",
    "pill_bg_op": 0.14,
    "pill_text": "#60CDFF",
    "kb_bg": "#202631",
    "kb_key": "#FFFFFF",
    "kb_key_op": 0.08,
    "kb_special": "#FFFFFF",
    "kb_special_op": 0.14,
    "kb_text": "#F5F7FA",
    "kb_border": "#FFFFFF",
    "kb_border_op": 0.08,
}


# 当前 PaPaPad 配置（~/.config/papapad/config.toml）的 theme.accent。
# 设计稿默认按这个主题色生成；--accent 可换色。落地时由 build_accent_css() 生成同名 token。
DEFAULT_ACCENT = "#EB762A"
ACCENT_PRESETS = [
    ("Fluent 蓝", "#0078D4"),
    ("暖橙", "#EB762A"),
    ("翡翠绿", "#10B981"),
    ("暮光紫", "#8B5CF6"),
    ("玫瑰粉", "#F43F5E"),
]


def parse_hex(value):
    s = value.strip().lstrip("#")
    if len(s) != 6:
        return (0x00, 0x78, 0xD4)
    try:
        return (int(s[0:2], 16), int(s[2:4], 16), int(s[4:6], 16))
    except ValueError:
        return (0x00, 0x78, 0xD4)


def hex_of(rgb):
    return "#{:02X}{:02X}{:02X}".format(*rgb)


def rgb_to_hsl(r, g, b):
    rf, gf, bf = r / 255.0, g / 255.0, b / 255.0
    mx, mn = max(rf, gf, bf), min(rf, gf, bf)
    l = (mx + mn) / 2.0
    if abs(mx - mn) < 1e-7:
        return (0.0, 0.0, l)
    d = mx - mn
    s = d / (2.0 - mx - mn) if l > 0.5 else d / (mx + mn)
    if abs(mx - rf) < 1e-7:
        h = (gf - bf) / d + (6.0 if gf < bf else 0.0)
    elif abs(mx - gf) < 1e-7:
        h = (bf - rf) / d + 2.0
    else:
        h = (rf - gf) / d + 4.0
    return (h / 6.0, s, l)


def hsl_to_rgb(h, s, l):
    if s <= 1e-7:
        v = int(round(max(0.0, min(255.0, l * 255.0))))
        return (v, v, v)
    q = l * (1.0 + s) if l < 0.5 else l + s - l * s
    p = 2.0 * l - q

    def hue(t):
        if t < 0:
            t += 1
        if t > 1:
            t -= 1
        if t < 1 / 6:
            return p + (q - p) * 6 * t
        if t < 1 / 2:
            return q
        if t < 2 / 3:
            return p + (q - p) * (2 / 3 - t) * 6
        return p

    return tuple(int(round(max(0.0, min(255.0, hue(h + off) * 255.0))))
                 for off in (1 / 3, 0.0, -1 / 3))


def lift_for_dark(rgb):
    # 与 src/core/theme.rs::lift_for_dark_mode 保持一致
    if rgb == (0x00, 0x78, 0xD4):
        return (0x60, 0xCD, 0xFF)
    lum = 0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2]
    if lum >= 165.0:
        return rgb
    h, s, _l = rgb_to_hsl(*rgb)
    return hsl_to_rgb(h, min(1.0, s * 1.05), 0.70)


def contrast_fg(rgb):
    lum = 0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2]
    return "#1C1C1C" if lum > 160.0 else "#FFFFFF"


def blend(fg, bg, alpha):
    return tuple(int(round(fg[i] * alpha + bg[i] * (1.0 - alpha))) for i in range(3))


def theme_with_accent(base, accent_hex):
    """按 build_accent_css 的规则为亮/暗主题取强调色，并派生徽章柔色。"""
    t = dict(base)
    light_rgb = parse_hex(accent_hex)
    dark_rgb = lift_for_dark(light_rgb)
    is_light = base["name"] == "light"
    accent = light_rgb if is_light else dark_rgb
    t["accent"] = hex_of(accent)
    t["accent_fg"] = contrast_fg(accent)
    t["pill_bg"] = hex_of(accent)
    t["pill_text"] = hex_of(accent)
    # papapad_accent_soft_*：亮 12% / 暗 16%；徽章里的钥匙孔用同色挖空
    if is_light:
        t["badge_bg"] = hex_of(blend(accent, (255, 255, 255), 0.12))
        t["badge_bg_op"] = 1.0
    else:
        t["badge_bg"] = hex_of(blend(accent, (44, 44, 44), 0.16))
        t["badge_bg_op"] = 1.0
    return t


def defs(t):
    if t["name"] == "light":
        wp = f"""
  <linearGradient id="wp" x1="0" y1="0" x2="1" y2="1">
    <stop offset="0" stop-color="#E4EFFB"/>
    <stop offset="0.55" stop-color="#F6F8FB"/>
    <stop offset="1" stop-color="#E9F2FB"/>
  </linearGradient>
  <radialGradient id="bloomA" cx="0.70" cy="0.10" r="0.80">
    <stop offset="0" stop-color="{t['accent']}" stop-opacity="0.18"/>
    <stop offset="1" stop-color="{t['accent']}" stop-opacity="0"/>
  </radialGradient>
  <radialGradient id="bloomB" cx="0.10" cy="0.92" r="0.75">
    <stop offset="0" stop-color="#7C4DFF" stop-opacity="0.10"/>
    <stop offset="1" stop-color="#7C4DFF" stop-opacity="0"/>
  </radialGradient>
"""
    else:
        wp = f"""
  <linearGradient id="wp" x1="0" y1="0" x2="1" y2="1">
    <stop offset="0" stop-color="#0D1524"/>
    <stop offset="0.55" stop-color="#121B2A"/>
    <stop offset="1" stop-color="#0A0F19"/>
  </linearGradient>
  <radialGradient id="bloomA" cx="0.70" cy="0.10" r="0.80">
    <stop offset="0" stop-color="{t['accent']}" stop-opacity="0.26"/>
    <stop offset="1" stop-color="{t['accent']}" stop-opacity="0"/>
  </radialGradient>
  <radialGradient id="bloomB" cx="0.10" cy="0.92" r="0.75">
    <stop offset="0" stop-color="#7C4DFF" stop-opacity="0.18"/>
    <stop offset="1" stop-color="#7C4DFF" stop-opacity="0"/>
  </radialGradient>
"""
    return f"""
<defs>
  {wp}
  <linearGradient id="acrylicShine" x1="0" y1="0" x2="0.35" y2="1">
    <stop offset="0" stop-color="#FFFFFF" stop-opacity="{t['shine_op']}"/>
    <stop offset="0.45" stop-color="#FFFFFF" stop-opacity="0"/>
  </linearGradient>
  <filter id="acrylicBlur" x="-5%" y="-5%" width="110%" height="110%">
    <feGaussianBlur stdDeviation="20"/>
  </filter>
  <filter id="cardShadow" x="-15%" y="-15%" width="130%" height="145%">
    <feGaussianBlur stdDeviation="22"/>
  </filter>
  <filter id="winShadow" x="-10%" y="-10%" width="120%" height="130%">
    <feDropShadow dx="0" dy="10" stdDeviation="18" flood-color="#000000" flood-opacity="{max(0.18, t['shadow_op'] * 0.7):.2f}"/>
  </filter>
  <filter id="dockShadow" x="-20%" y="-30%" width="140%" height="180%">
    <feDropShadow dx="0" dy="6" stdDeviation="12" flood-color="#000000" flood-opacity="{max(0.12, t['shadow_op'] * 0.55):.2f}"/>
  </filter>
</defs>"""


# ---------------------------------------------------------------------------
# 背景：壁纸 / 顶栏 / 终端 / Dock
# ---------------------------------------------------------------------------

def wallpaper(w, h):
    return (
        f'<rect width="{w}" height="{h}" fill="url(#wp)"/>'
        f'<rect width="{w}" height="{h}" fill="url(#bloomA)"/>'
        f'<rect width="{w}" height="{h}" fill="url(#bloomB)"/>'
    )


def topbar(t, w, height):
    y = height / 2 + 4
    return (
        f'<rect width="{w}" height="{height}" fill="{t["topbar_bg"]}" fill-opacity="{t["topbar_bg_op"]}"/>'
        f'<line x1="0" y1="{height - 0.5}" x2="{w}" y2="{height - 0.5}" stroke="{t["topbar_text"]}" stroke-opacity="0.08"/>'
        + txt(16, y, "12月25日 周五 15:04", 12, t["topbar_text"], weight=500)
        + txt(w - 16, y, "Wi Fi Mikoptik 100%   蓝牙 80%   85%", 12, t["topbar_text"],
              weight=500, anchor="end")
    )


def terminal(t, x, y, w, h, compact=False):
    """深色终端窗口：既作桌面背景，也作平板背景。"""
    title_bg = "#1D232D"
    body_bg = "#141A22"
    title_fg = "#AAB6C6"
    body_fg = "#E3EAF3"
    prompt_fg = "#7FD1A6"
    bar_h = 44 if not compact else 48
    font_size = 14 if not compact else 15
    cmd = "systemctl restart NetworkManager"
    prompt = "[tomdan@PaPaPad PaPaPad]$"
    tx = 28 if not compact else 36
    ty = bar_h + 38
    # 等宽字体下估算光标位置：半角字符宽约 0.6 * font-size
    cursor_x = tx + (len(prompt) + 1 + len(cmd)) * font_size * 0.6 + 2
    return f"""
<g transform="translate({x},{y})" filter="url(#winShadow)">
  <clipPath id="winClip{'_c' if compact else ''}">
    <rect width="{w}" height="{h}" rx="16"/>
  </clipPath>
  <g clip-path="url(#winClip{'_c' if compact else ''})">
    <rect width="{w}" height="{h}" fill="{body_bg}"/>
    <path d="M16 0 H{w - 16} A16 16 0 0 1 {w} 16 V{bar_h} H0 V16 A16 16 0 0 1 16 0 Z" fill="{title_bg}"/>
    <line x1="0" y1="{bar_h}" x2="{w}" y2="{bar_h}" stroke="#FFFFFF" stroke-opacity="0.06"/>
    <rect x="16" y="9" width="152" height="28" rx="8" fill="#2A313C"/>
    {txt(28, 28, "PaPaPad", 11.5, "#D7E0EC", weight=500)}
    {txt(w / 2, 28, "tomdan@PaPaPad: ~/PaPaPad", 12, title_fg, weight=500, anchor="middle")}
    <!-- window controls -->
    <line x1="{w - 98}" y1="22" x2="{w - 84}" y2="22" stroke="#AAB6C6" stroke-width="1.4" stroke-linecap="round"/>
    <rect x="{w - 58}" y="15" width="12" height="12" rx="1.5" fill="none" stroke="#AAB6C6" stroke-width="1.4"/>
    <path d="M{w - 28} 16 L{w - 16} 28 M{w - 16} 16 L{w - 28} 28" stroke="#AAB6C6" stroke-width="1.4" stroke-linecap="round"/>
    <text x="{tx}" y="{ty}" font-family="{MONO}" font-size="{font_size}" fill="{body_fg}">
      <tspan fill="{prompt_fg}">{esc(prompt)}</tspan><tspan>&#160;{esc(cmd)}</tspan>
    </text>
    <rect x="{cursor_x:.1f}" y="{ty - font_size * 0.85:.1f}" width="{font_size * 0.6:.1f}" height="{font_size * 1.1:.1f}" rx="2" fill="#9FB0C6" opacity="0.9"/>
  </g>
  <rect width="{w}" height="{h}" rx="16" fill="none" stroke="#FFFFFF" stroke-opacity="0.08"/>
</g>"""


def dock(t, x, y, w=286, h=48):
    icons = [
        ("start", "#0078D4", "M0 0 H13 V13 H0 Z M17 0 H30 V13 H17 Z M0 17 H13 V30 H0 Z M17 17 H30 V30 H17 Z"),
        ("firefox", "#FF6B1A", "M15 3 C23 3 28 9 28 17 C28 24 23 28 17 28 C10 28 5 24 5 17 C5 12 9 8 14 8 C18 8 21 11 21 15 C21 18 19 20 16 20 C14 20 13 19 13 17 C13 16 14 15 15 15 C14 12 12 10 9 11 C9 6 12 3 15 3 Z"),
        ("files", "#2EA3F2", "M3 8 C3 6.3 4.3 5 6 5 H12 L15 8 H25 C26.7 8 28 9.3 28 11 V23 C28 24.7 26.7 26 25 26 H6 C4.3 26 3 24.7 3 23 Z"),
        ("store", "#3AA757", "M5 11 H25 L23 26 H7 Z M10 11 C10 6 20 6 20 11"),
        ("settings", "#7C8DA6", "M15 8 L17 8 L17.6 10.6 L20.2 11.8 L22.6 10.7 L24 12.8 L22.2 14.7 L22.7 17.4 L25 18.5 L24.3 21 L21.7 21.2 L20.2 23.4 L20 26 L17.4 26.4 L16 24.3 L13.4 24.2 L11.6 25.8 L9.5 24.7 L9.5 22 L7.2 20.4 L4.8 20.6 L4 18.1 L5.8 16.3 L5.6 13.7 L3.4 12.1 L4.4 9.8 L7 9.8 L8.8 7.9 L9.2 5.4 L11.7 5 Z"),
    ]
    parts = [
        f'<g transform="translate({x},{y})" filter="url(#dockShadow)">',
        f'<rect width="{w}" height="{h}" rx="18" fill="{t["dock_bg"]}" fill-opacity="{t["dock_bg_op"]}" '
        f'stroke="{t["dock_border"]}" stroke-opacity="{t["dock_border_op"]}"/>',
    ]
    gap = 14
    icon_size = 32
    total = len(icons) * icon_size + (len(icons) - 1) * gap
    sx = (w - total) / 2
    for i, (_, color, path) in enumerate(icons):
        ix = sx + i * (icon_size + gap)
        iy = (h - icon_size) / 2
        parts.append(f'<rect x="{ix:.1f}" y="{iy:.1f}" width="{icon_size}" height="{icon_size}" rx="10" fill="#FFFFFF" fill-opacity="0.72"/>')
        parts.append(f'<g transform="translate({ix + 1:.1f},{iy + 1:.1f}) scale(1.0)" fill="{color}">'
                     f'<path d="{path}" fill="none" stroke="{color}" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></g>')
    parts.append("</g>")
    return "".join(parts)


def tablet_home(t, w, h):
    """平板桌面图标墙：给 Smoked 背景一些可被 Acrylic 模糊的彩色内容。"""
    apps = [
        ("文件", "#2EA3F2", '<path d="M20 31 h13 l6 7 h25 a6 6 0 0 1 6 6 v19 a6 6 0 0 1 -6 6 H26 a6 6 0 0 1 -6 -6 V37 a6 6 0 0 1 6 -6 Z"/>'),
        ("Firefox", "#FF6B1A", '<path d="M42 20 C59 20 68 32 68 44 C68 57 57 65 43 65 C31 65 22 57 22 44 C22 34 30 27 40 27 C48 27 53 33 53 40 C53 46 49 50 43 50 C40 50 38 48 38 45 C38 43 40 42 42 42 C40 37 36 34 30 36 C31 26 36 20 42 20 Z"/>'),
        ("终端", "#1F2937", '<rect x="22" y="24" width="40" height="36" rx="9" fill="none" stroke="#FFFFFF" stroke-width="3"/><text x="42" y="49" text-anchor="middle" font-family="JetBrains Mono, monospace" font-size="17" font-weight="700" fill="#FFFFFF">&gt;_</text>'),
        ("设置", "#7C8DA6", '<path d="M42 24 L47 24 L48.4 29.5 L53.8 31.9 L58.7 29.7 L61.5 33.9 L58 37.7 L59 43.4 L63.5 45.6 L62.1 50.6 L57 51 L54 55.4 L53.5 60.5 L48.3 61.3 L45.6 57.1 L40.5 56.9 L37 59.9 L32.8 57.8 L32.8 52.5 L28.3 49.4 L23.5 49.8 L22 44.8 L25.6 41.2 L25.2 36 L20.9 33 L22.9 28.4 L28 28.4 L31.5 24.6 L32.3 19.6 L37.3 18.8 Z"/>'),
        ("应用中心", "#3AA757", '<path d="M26 35 H58 L54 64 H30 Z"/><path d="M34 35 C34 25 54 25 54 35" fill="none"/>'),
        ("照片", "#E3008C", '<rect x="20" y="23" width="44" height="38" rx="9" fill="none" stroke="#FFFFFF" stroke-width="3"/><circle cx="33" cy="36" r="4" fill="#FFFFFF"/><path d="M22 55 L36 43 L45 51 L52 45 L62 55" fill="none" stroke="#FFFFFF" stroke-width="3"/>'),
        ("音乐", "#7C4DFF", '<path d="M35 58 V33 L57 28 V53" fill="none" stroke="#FFFFFF" stroke-width="3"/><circle cx="30" cy="58" r="6" fill="#FFFFFF"/><circle cx="52" cy="53" r="6" fill="#FFFFFF"/>'),
        ("日历", "#D13438", '<rect x="22" y="24" width="40" height="38" rx="8" fill="none" stroke="#FFFFFF" stroke-width="3"/><text x="42" y="51" text-anchor="middle" font-size="20" font-weight="700" fill="#FFFFFF">25</text>'),
        ("便笺", "#F2A900", '<path d="M26 22 H54 L60 28 V62 H26 Z" fill="none" stroke="#FFFFFF" stroke-width="3"/><path d="M38 36 H52 M38 44 H52 M38 52 H48" fill="none" stroke="#FFFFFF" stroke-width="3"/>'),
        ("浏览器", "#00B7C3", '<circle cx="42" cy="42" r="20" fill="none" stroke="#FFFFFF" stroke-width="3"/><ellipse cx="42" cy="42" rx="9" ry="20" fill="none" stroke="#FFFFFF" stroke-width="2.4"/><path d="M22 42 H62" stroke="#FFFFFF" stroke-width="2.4"/>'),
        ("邮件", "#0078D4", '<rect x="20" y="26" width="44" height="32" rx="7" fill="none" stroke="#FFFFFF" stroke-width="3"/><path d="M23 30 L42 44 L61 30" fill="none" stroke="#FFFFFF" stroke-width="3"/>'),
        ("时钟", "#4F6BED", '<circle cx="42" cy="42" r="20" fill="none" stroke="#FFFFFF" stroke-width="3"/><path d="M42 30 V42 L51 47" fill="none" stroke="#FFFFFF" stroke-width="3"/>'),
        ("计算器", "#10B981", '<rect x="23" y="21" width="38" height="42" rx="8" fill="none" stroke="#FFFFFF" stroke-width="3"/><rect x="30" y="29" width="24" height="8" rx="3" fill="#FFFFFF"/><circle cx="33" cy="47" r="2.6" fill="#FFFFFF"/><circle cx="42" cy="47" r="2.6" fill="#FFFFFF"/><circle cx="51" cy="47" r="2.6" fill="#FFFFFF"/><circle cx="33" cy="55" r="2.6" fill="#FFFFFF"/><circle cx="42" cy="55" r="2.6" fill="#FFFFFF"/><circle cx="51" cy="55" r="2.6" fill="#FFFFFF"/>'),
        ("相机", "#EF4444", '<rect x="20" y="28" width="44" height="30" rx="8" fill="none" stroke="#FFFFFF" stroke-width="3"/><circle cx="42" cy="43" r="8" fill="none" stroke="#FFFFFF" stroke-width="3"/><path d="M33 28 L36 23 H48 L51 28" fill="none" stroke="#FFFFFF" stroke-width="3"/>'),
        ("地图", "#0E9F6E", '<path d="M42 20 C53 20 60 29 60 40 C60 51 42 66 42 66 C42 66 24 51 24 40 C24 29 31 20 42 20 Z" fill="none" stroke="#FFFFFF" stroke-width="3"/><circle cx="42" cy="40" r="6" fill="#FFFFFF"/>'),
    ]
    parts = []
    xs = [40, 224, 408, 592, 776]
    ys = [150, 300, 450]
    for i, (label, color, glyph) in enumerate(apps):
        row, col = divmod(i, 5)
        x, y = xs[col], ys[row]
        parts.append(f'<g transform="translate({x},{y})">')
        parts.append(f'<rect width="84" height="84" rx="22" fill="{color}"/>')
        parts.append(f'<g transform="translate(0,0)" fill="none" stroke="#FFFFFF" stroke-width="2.8" '
                     f'stroke-linecap="round" stroke-linejoin="round">{glyph}</g>')
        parts.append(txt(42, 112, label, 12, t["text"], weight=500, anchor="middle"))
        parts.append("</g>")
    # 页面指示点
    parts.append(f'<circle cx="420" cy="790" r="4" fill="{t["accent"]}"/>')
    parts.append(f'<circle cx="446" cy="790" r="4" fill="{t["text"]}" fill-opacity="0.28"/>')
    parts.append(f'<circle cx="472" cy="790" r="4" fill="{t["text"]}" fill-opacity="0.28"/>')
    return "".join(parts)


# ---------------------------------------------------------------------------
# 认证卡片
# ---------------------------------------------------------------------------

def eye_icon(x, y, color):
    return (
        f'<g transform="translate({x},{y})" fill="none" stroke="{color}" stroke-width="1.6" '
        f'stroke-linecap="round" stroke-linejoin="round">'
        f'<path d="M1 10 C5 3 15 3 19 10 C15 17 5 17 1 10 Z"/>'
        f'<circle cx="10" cy="10" r="2.7"/>'
        f'</g>'
    )


def lock_icon(x, y, color):
    return (
        f'<g transform="translate({x},{y})" fill="none" stroke="{color}" stroke-width="1.4" '
        f'stroke-linecap="round" stroke-linejoin="round">'
        f'<rect x="1" y="7" width="11" height="8" rx="2.2"/>'
        f'<path d="M3.5 7 V5 A3 3 0 0 1 9.5 5 V7"/>'
        f'</g>'
    )


def shield(t, cx, cy):
    """48x48 徽章中的盾牌 + 钥匙孔。"""
    return (
        f'<g transform="translate({cx - 16},{cy - 18})">'
        f'<path d="M16 2 L29 7 V17 C29 25 23 31 16 35 C9 31 3 25 3 17 V7 Z" fill="{t["accent"]}"/>'
        f'<circle cx="16" cy="16" r="4.2" fill="{t["badge_bg"]}"/>'
        f'<rect x="14.1" y="17.5" width="3.8" height="8" rx="1.9" fill="{t["badge_bg"]}"/>'
        f'</g>'
    )


def dialog(t, x, y, error=False, backdrop_id="polkit-scene"):
    # 400px 宽模态（ui-spec：模态宽度 400px）；圆角阶梯 12 / 8 / 4
    W = 400
    H = 410 if error else 384
    actions_y = 342 if error else 316
    hint_y = 294 if error else 268
    details_y = 324 if error else 298
    clip_id = f"polkitCardClip{int(x)}_{int(y)}"
    parts = [f'<g transform="translate({x},{y})">']

    # 仅阴影（不画本体），然后用 Acrylic：模糊后的背景 + 半透明色 + 顶部高光 + 白边
    parts.append(f'<defs><clipPath id="{clip_id}"><rect width="{W}" height="{H}" rx="12"/></clipPath></defs>')
    parts.append(f'<rect x="0" y="14" width="{W}" height="{H}" rx="12" fill="#000000" '
                 f'fill-opacity="{t["shadow_op"]}" filter="url(#cardShadow)"/>')
    parts.append(f'<g clip-path="url(#{clip_id})">')
    parts.append(f'<g filter="url(#acrylicBlur)"><use href="#{backdrop_id}" transform="translate({-x},{-y})"/></g>')
    parts.append(f'<rect width="{W}" height="{H}" fill="{t["acrylic_bg"]}" fill-opacity="{t["acrylic_op"]}"/>')
    parts.append(f'<rect width="{W}" height="{H}" fill="url(#acrylicShine)"/>')
    parts.append("</g>")
    parts.append(f'<rect x="0.5" y="0.5" width="{W - 1}" height="{H - 1}" rx="11.5" fill="none" '
                 f'stroke="{t["border"]}" stroke-opacity="{t["border_op"]}"/>')

    # 头部：盾牌徽章 + 品牌小字 + 标题 + 副标题
    parts.append(f'<rect x="24" y="24" width="48" height="48" rx="8" fill="{t["badge_bg"]}" fill-opacity="{t["badge_bg_op"]}"/>')
    parts.append(shield(t, 48, 48))
    parts.append(txt(88, 41, "PaPaPad 系统验证", 12, t["accent"], weight=600))
    parts.append(txt(88, 68, TITLE, 20, t["text"], weight=700))
    parts.append(txt(88, 88, SUBTITLE, 12.5, t["secondary"]))

    # 账户行
    parts.append(f'<rect x="24" y="108" width="{W - 48}" height="52" rx="8" fill="{t["row_bg"]}" '
                 f'fill-opacity="{t["row_bg_op"]}" stroke="{t["row_border"]}" stroke-opacity="{t["row_border_op"]}"/>')
    parts.append(f'<circle cx="52" cy="134" r="16" fill="{t["accent"]}"/>')
    parts.append(txt(52, 139, "T", 14, t["accent_fg"], weight=700, anchor="middle"))
    parts.append(txt(76, 130, USER_NAME, 13.5, t["text"], weight=600))
    parts.append(txt(76, 147, USER_DESC, 11.5, t["secondary"]))
    parts.append(f'<rect x="306" y="122" width="62" height="24" rx="12" fill="{t["pill_bg"]}" fill-opacity="{t["pill_bg_op"]}"/>')
    parts.append(txt(337, 138, "管理员", 10.5, t["pill_text"], weight=600, anchor="middle"))

    # 密码标签 + 输入框（4px 圆角 + 获焦时底部 2px Accent 焦点线，ui-spec）
    parts.append(txt(24, 186, "密码", 12, t["secondary"], weight=600))
    parts.append(f'<rect x="24" y="198" width="{W - 48}" height="44" rx="4" fill="{t["field_bg"]}" '
                 f'fill-opacity="{t["field_bg_op"]}" stroke="{t["field_border"]}" '
                 f'stroke-opacity="{t["field_border_op"]}"/>')
    parts.append(f'<line x1="28" y1="240" x2="{W - 28}" y2="240" stroke="{t["accent"]}" '
                 f'stroke-width="2" stroke-linecap="round"/>')
    parts.append(txt(36, 225, "输入密码", 13, t["tertiary"]))
    parts.append(eye_icon(344, 208, t["secondary"]))

    if error:
        parts.append(f'<circle cx="31" cy="262" r="7" fill="{t["critical"]}" fill-opacity="0.12"/>')
        parts.append(txt(31, 266, "!", 10, t["critical"], weight=700, anchor="middle"))
        parts.append(txt(44, 266, ERROR, 12, t["critical"], weight=600))

    parts.append(lock_icon(24, hint_y - 11, t["hint"]))
    parts.append(txt(42, hint_y, HINT, 11.5, t["hint"]))
    parts.append(txt(24, details_y, "查看详情", 12, t["accent"], weight=600))
    parts.append(f'<path d="M78 {details_y - 4} L82 {details_y} L86 {details_y - 4}" fill="none" '
                 f'stroke="{t["accent"]}" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>')

    # 操作按钮
    parts.append(f'<rect x="24" y="{actions_y}" width="170" height="44" rx="4" fill="{t["cancel_bg"]}" '
                 f'fill-opacity="{t["cancel_bg_op"]}" stroke="{t["cancel_border"]}" stroke-opacity="{t["cancel_border_op"]}"/>')
    parts.append(txt(109, actions_y + 28, "取消", 13, t["cancel_text"], weight=600, anchor="middle"))
    parts.append(f'<rect x="206" y="{actions_y}" width="170" height="44" rx="4" fill="{t["accent"]}"/>')
    parts.append(txt(291, actions_y + 28, "验证", 13, t["accent_fg"], weight=700, anchor="middle"))

    parts.append("</g>")
    return "".join(parts)


# ---------------------------------------------------------------------------
# 平板 wvkbd
# ---------------------------------------------------------------------------

def keyboard(t, y=840, w=900, h=360):
    parts = [f'<g transform="translate(0,{y})">']
    parts.append(f'<path d="M18 0 H{w - 18} A18 18 0 0 1 {w} 18 V{h} H0 V18 A18 18 0 0 1 18 0 Z" '
                 f'fill="{t["kb_bg"]}"/>')
    parts.append(f'<line x1="0" y1="0.5" x2="{w}" y2="0.5" stroke="#FFFFFF" stroke-opacity="0.55"/>')

    # 顶部工具条
    parts.append(f'<rect x="20" y="14" width="{w - 40}" height="34" rx="10" fill="#FFFFFF" fill-opacity="0.35"/>')
    for i, glyph in enumerate(["⌨", "☰", "✎", "⌫"]):
        parts.append(txt(42 + i * 38, 37, glyph, 15, "#3B4656", weight=600))
    parts.append(txt(w / 2, 37, "PaPaPad 软键盘 · wvkbd", 12, "#3B4656", weight=600, anchor="middle"))

    def key(x, y, ww, hh, label, special=False, accent=False, size=22):
        fill = t["accent"] if accent else (t["kb_special"] if special else t["kb_key"])
        op = 1.0 if (accent or special) else t["kb_key_op"]
        if special and not accent:
            op = t["kb_special_op"]
        parts.append(f'<rect x="{x:.1f}" y="{y:.1f}" width="{ww:.1f}" height="{hh:.1f}" rx="10" '
                     f'fill="{fill}" fill-opacity="{op}" stroke="{t["kb_border"]}" '
                     f'stroke-opacity="{t["kb_border_op"]}"/>')
        color = t["accent_fg"] if accent else t["kb_text"]
        parts.append(txt(x + ww / 2, y + hh / 2 + size * 0.34, label, size, color,
                         weight=600, anchor="middle"))

    # 行参数：900 宽，左右 14，gap 7
    gap = 7
    rows = [
        ("qwertyuiop", 14, 0, 10, 58),
        ("asdfghjkl", 0, 0, 9, 58),
        ("zxcvbnm", 0, 0, 7, 58),
    ]
    top = 60
    row_h = 58
    row_gap = 8
    # 第一行
    kw = (w - 28 - (10 - 1) * gap) / 10
    for i, ch in enumerate(rows[0][0]):
        key(14 + i * (kw + gap), top, kw, row_h, ch)
    # 第二行
    kw2 = (w - 28 - (9 - 1) * gap) / 9
    for i, ch in enumerate(rows[1][0]):
        key(14 + i * (kw2 + gap), top + row_h + row_gap, kw2, row_h, ch)
    # 第三行：Shift + 7 字母 + Backspace
    y3 = top + 2 * (row_h + row_gap)
    shift_w = 106
    bs_w = 106
    middle_w = (w - 28 - shift_w - bs_w - (7 - 1) * gap) / 7
    key(14, y3, shift_w, row_h, "⇧", special=True, size=20)
    mx = 14 + shift_w + gap
    for i, ch in enumerate(rows[2][0]):
        key(mx + i * (middle_w + gap), y3, middle_w, row_h, ch)
    key(w - 14 - bs_w, y3, bs_w, row_h, "⌫", special=True, size=20)
    # 第四行
    y4 = top + 3 * (row_h + row_gap)
    key(14, y4, 104, row_h, "123", special=True, size=17)
    key(14 + 104 + gap, y4, 78, row_h, "中/英", special=True, size=15)
    space_x = 14 + 104 + gap + 78 + gap
    space_w = w - 28 - 104 - 78 - 96 - 104 - 4 * gap
    key(space_x, y4, space_w, row_h, "空格", size=17)
    dot_x = space_x + space_w + gap
    key(dot_x, y4, 96, row_h, ".", special=True, size=22)
    key(w - 14 - 104, y4, 104, row_h, "↵", accent=True, size=22)

    parts.append("</g>")
    return "".join(parts)


# ---------------------------------------------------------------------------
# 页面
# ---------------------------------------------------------------------------

def desktop(theme_name, accent):
    t = theme_with_accent(LIGHT if theme_name == "light" else DARK, accent)
    w, h = 1440, 900
    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" '
        f'font-family="{FONT}">',
        defs(t),
        '<g id="polkit-scene">',
        wallpaper(w, h),
        topbar(t, w, 30),
        # 桌面默认列宽 0.5：左侧半屏终端，右侧露出壁纸；
        # 让 Acrylic 卡片同时叠在深色终端与浅色壁纸上，能看出背景模糊/透色
        terminal(t, 64, 54, 700, 748),
        dock(t, (w - 286) / 2, 842),
        f'<rect width="{w}" height="{h}" fill="{t["scrim"]}" opacity="{t["scrim_op"]}"/>',
        "</g>",
        dialog(t, (w - 400) / 2, (h - 384) / 2, backdrop_id="polkit-scene"),
        "</svg>",
    ]
    return "".join(parts)


def tablet(accent):
    t = theme_with_accent(LIGHT, accent)
    w, h = 900, 1200
    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" '
        f'font-family="{FONT}">',
        defs(t),
        '<g id="polkit-scene">',
        wallpaper(w, h),
        topbar(t, w, 34),
        tablet_home(t, w, h),
        f'<rect width="{w}" height="{h}" fill="{t["scrim"]}" opacity="{t["scrim_op"]}"/>',
        "</g>",
        dialog(t, (w - 400) / 2, 120, error=True, backdrop_id="polkit-scene"),
        keyboard(t, 840, 900, 360),
        "</svg>",
    ]
    return "".join(parts)


def _mini_card(t, x, y):
    """主题色参考板里的紧凑部件示例（亮/暗各一张）。"""
    w, h = 280, 210
    stroke = "#000000" if t["name"] == "light" else "#FFFFFF"
    stroke_op = 0.08 if t["name"] == "light" else 0.10
    return "".join([
        f'<g transform="translate({x},{y})">',
        f'<rect width="{w}" height="{h}" rx="12" fill="{t["card_bg"]}" stroke="{stroke}" stroke-opacity="{stroke_op}"/>',
        f'<rect x="16" y="16" width="40" height="40" rx="8" fill="{t["badge_bg"]}"/>',
        shield(t, 36, 36),
        txt(68, 34, "系统验证", 15, t["text"], weight=700),
        txt(68, 50, "主题色应用示例", 10, t["secondary"]),
        f'<rect x="16" y="72" width="248" height="34" rx="4" fill="{t["field_bg"]}" '
        f'fill-opacity="{t["field_bg_op"]}" stroke="{t["field_border"]}" stroke-opacity="{t["field_border_op"]}"/>',
        f'<line x1="20" y1="105" x2="260" y2="105" stroke="{t["accent"]}" stroke-width="2" stroke-linecap="round"/>',
        txt(28, 94, "输入密码", 11, t["tertiary"]),
        f'<rect x="16" y="118" width="248" height="34" rx="4" fill="{t["accent"]}"/>',
        txt(140, 140, "验证", 12, t["accent_fg"], weight=700, anchor="middle"),
        txt(16, 180, "查看详情", 11, t["accent"], weight=600),
        txt(264, 180, t["accent"], 10.5, t["secondary"], anchor="end"),
        "</g>",
    ])


def accent_board(accent):
    """展示 5 个强调色预设在同一组件里的应用（亮/暗各一份）。"""
    w, h = 1600, 700
    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" '
        f'font-family="{FONT}">',
        f'<defs><linearGradient id="boardBg" x1="0" y1="0" x2="1" y2="1">'
        f'<stop offset="0" stop-color="#EEF3FA"/><stop offset="1" stop-color="#F8F9FB"/>'
        f'</linearGradient></defs>',
        f'<rect width="{w}" height="{h}" fill="url(#boardBg)"/>',
        txt(52, 44, "主题强调色（theme.accent）在 Polkit 验证框中的应用", 22, "#1C1C1C", weight=700),
        txt(52, 70, f"同一组件、同一套 CSS，运行时只切换 papapad_accent_* token（无需重启代理）；主设计稿快照按当前配置 {accent} 生成。",
            12.5, "#5D5D5D"),
        txt(52, 668, "强调色用于：实心主按钮、输入框 2px 焦点底线、盾牌徽章、头像/管理员标签、“PaPaPad 系统验证”小字与“查看详情”链接；错误文案用 semantic-critical，不占用强调色。",
            11.5, "#5D5D5D"),
    ]
    for i, (name, hex_value) in enumerate(ACCENT_PRESETS):
        light = theme_with_accent(LIGHT, hex_value)
        dark = theme_with_accent(DARK, hex_value)
        x = 52 + i * 304
        parts.append(txt(x, 112, name, 15, "#1C1C1C", weight=700))
        parts.append(f'<rect x="{x}" y="122" width="10" height="10" rx="3" fill="{light["accent"]}"/>')
        parts.append(txt(x + 16, 131, f"亮 {light['accent']}", 10.5, "#5D5D5D"))
        parts.append(f'<rect x="{x + 126}" y="122" width="10" height="10" rx="3" fill="{dark["accent"]}"/>')
        parts.append(txt(x + 142, 131, f"暗 {dark['accent']}", 10.5, "#5D5D5D"))
        parts.append(txt(x, 154, "亮色", 11, "#5D5D5D", weight=600))
        parts.append(_mini_card(light, x, 162))
        parts.append(txt(x, 404, "暗色", 11, "#5D5D5D", weight=600))
        parts.append(_mini_card(dark, x, 412))
    parts.append("</svg>")
    return "".join(parts)


def write_svg(name, content):
    path = os.path.join(OUT, name)
    with open(path, "w", encoding="utf-8") as f:
        f.write(content)
    print("SVG", path)
    return path


def main():
    accent = DEFAULT_ACCENT
    if "--accent" in sys.argv:
        accent = sys.argv[sys.argv.index("--accent") + 1]
    svgs = {
        "13-polkit-agent-desktop-light.svg": desktop("light", accent),
        "14-polkit-agent-desktop-dark.svg": desktop("dark", accent),
        "15-polkit-agent-tablet-light.svg": tablet(accent),
        "16-polkit-agent-accent-variants.svg": accent_board(accent),
    }
    paths = []
    for name, content in svgs.items():
        paths.append(write_svg(name, content))
    if "--png" in sys.argv:
        for path in paths:
            png = path[:-4] + ".png"
            subprocess.run(["rsvg-convert", "-o", png, path], check=True)
            print("PNG", png)


if __name__ == "__main__":
    main()

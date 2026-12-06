#!/usr/bin/env python3
"""
Connekt brand asset generator.

Produces, from a single source of truth:
  * docs/assets/brand/connekt-mark.svg            (mark only, currentColor)
  * docs/assets/brand/connekt-logo.svg            (mark + outlined wordmark, currentColor)
  * docs/assets/brand/connekt-logo-on-dark.svg    (fixed light ink for dark backgrounds)
  * docs/assets/brand/connekt-logo-on-light.svg   (fixed dark ink for light backgrounds)
  * docs/assets/brand/*.png                      (rendered with headless Chrome, if available)
  * Android adaptive launcher icons (appA dark, appB light)
  * Android Lucide icon VectorDrawables (res/drawable/ic_lc_*.xml)
  * Web Debugger inline logo + Lucide sprite (injected between markers in index.html)

Usage:
  python3 tools/brand/build_brand.py [--name Connekt]

Requires: fonttools (pip3 install --user fonttools)
"""

import argparse
import base64
import os
import re
import shutil
import subprocess
import tempfile
import xml.etree.ElementTree as ET

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))

BRAND_DIR = os.path.join(ROOT, "docs", "assets", "brand")
ANDROID_RES = os.path.join(ROOT, "examples", "android-demo", "demo-app", "src", "main", "res")
ANDROID_RES_B = os.path.join(ROOT, "examples", "android-demo", "demo-app", "src", "appB", "res")
WEB_INDEX = os.path.join(ROOT, "examples", "web-demo", "index.html")
WORDMARK_FONT = os.path.join(HERE, "fonts", "Oxanium-SemiBold.ttf")
LUCIDE_DIR = os.path.join(HERE, "icons", "lucide")

# Brand palette (see docs/design-system.md).
INK_DARK = "#0E0E10"   # graphite-950
INK_LIGHT = "#F4F4F6"  # graphite-50
EMBER = "#FF5A1F"      # ember-500
ICON_BG_DARK = "#161619"   # graphite-900
ICON_BG_LIGHT = "#F4F4F6"  # graphite-50

# Mark geometry (V2 Duotone Link), expressed in a 64x64 design grid.
GRID = 64.0
C = GRID / 2.0
LOOP_X, LOOP_Y, LOOP_W, LOOP_H = 10.0, 22.0, 44.0, 20.0
LOOP_R = LOOP_H / 2.0
STROKE = 4.8
HALO = STROKE + 2 * 2.6
# Visual bounds of the rotated loops including stroke (both loops are symmetric).
MARK_EXTENT = (LOOP_W / 2.0 - LOOP_R) / 2 ** 0.5 + LOOP_R + STROKE / 2.0
MARK_MIN, MARK_MAX = C - MARK_EXTENT, C + MARK_EXTENT

# Regions where loop B passes over loop A (top/bottom) and vice versa (left/right).
VBOW = "M0 0H64L32 32Z M0 64H64L32 32Z"
HBOW = "M0 0V64L32 32Z M64 0V64L32 32Z"

LUCIDE_ICONS = [
    "activity", "arrow-down-left", "arrow-left-right", "arrow-right", "arrow-up-right", "braces", "cable",
    "check", "chevron-right", "circle-alert", "circle-check", "code-xml", "copy", "gauge", "inbox",
    "layout-grid", "link", "monitor", "moon", "network", "pause", "play", "plug", "qr-code", "radio",
    "refresh-cw", "scroll-text", "search", "send", "smartphone", "square", "sun",
    "terminal", "trash-2", "unlink", "usb", "wifi", "x", "zap",
]
ICON_STROKE = 1.75


def fmt(v: float) -> str:
    s = f"{v:.3f}".rstrip("0").rstrip(".")
    return "0" if s in ("-0", "") else s


def loop_rect(extra: str) -> str:
    return (
        f'<rect x="{fmt(LOOP_X)}" y="{fmt(LOOP_Y)}" width="{fmt(LOOP_W)}" '
        f'height="{fmt(LOOP_H)}" rx="{fmt(LOOP_R)}" {extra}/>'
    )


def mark_svg_body(prefix: str, color: str, accent: str = EMBER) -> str:
    """Interlocking duotone two-loop mark in the 64x64 grid, background-agnostic via masks."""
    ma, mb, vb, hb = f"{prefix}-ma", f"{prefix}-mb", f"{prefix}-vb", f"{prefix}-hb"
    halo_b = loop_rect(f'transform="rotate(-45 32 32)" fill="none" stroke="#000" stroke-width="{fmt(HALO)}"')
    halo_a = loop_rect(f'transform="rotate(45 32 32)" fill="none" stroke="#000" stroke-width="{fmt(HALO)}"')
    loop_a = loop_rect('transform="rotate(45 32 32)"')
    loop_b = loop_rect('transform="rotate(-45 32 32)"')
    return (
        "<defs>"
        f'<clipPath id="{vb}"><path d="{VBOW}"/></clipPath>'
        f'<clipPath id="{hb}"><path d="{HBOW}"/></clipPath>'
        f'<mask id="{ma}" maskUnits="userSpaceOnUse" x="0" y="0" width="64" height="64">'
        f'<rect width="64" height="64" fill="#fff"/><g clip-path="url(#{vb})">{halo_b}</g></mask>'
        f'<mask id="{mb}" maskUnits="userSpaceOnUse" x="0" y="0" width="64" height="64">'
        f'<rect width="64" height="64" fill="#fff"/><g clip-path="url(#{hb})">{halo_a}</g></mask>'
        "</defs>"
        f'<g fill="none" stroke-width="{fmt(STROKE)}">'
        f'<g mask="url(#{ma})" stroke="{color}">{loop_a}</g>'
        f'<g mask="url(#{mb})" stroke="{accent}">{loop_b}</g>'
        "</g>"
    )


def wordmark_path(name: str, cap_height: float, x: float, baseline: float, tracking_em: float):
    font = TTFont(WORDMARK_FONT)
    upm = font["head"].unitsPerEm
    cap = getattr(font["OS/2"], "sCapHeight", 0) or int(upm * 0.7)
    size = cap_height * upm / cap
    scale = size / upm
    glyph_set = font.getGlyphSet()
    cmap = font.getBestCmap()
    hmtx = font["hmtx"]
    pen = SVGPathPen(glyph_set, ntos=fmt)
    cursor = x
    for ch in name:
        gname = cmap.get(ord(ch))
        if gname is None:
            raise SystemExit(f"Glyph for {ch!r} missing in wordmark font")
        tpen = TransformPen(pen, (scale, 0, 0, -scale, cursor, baseline))
        glyph_set[gname].draw(tpen)
        cursor += hmtx[gname][0] * scale + tracking_em * size
    cursor -= tracking_em * size
    return pen.getCommands(), cursor


def lockup_svg(name: str, prefix: str, mark_color: str, text_color: str, title: bool = True):
    cap = 23.0
    text_x = MARK_MAX + 12.0
    baseline = C + cap / 2.0
    d, text_end = wordmark_path(name, cap, text_x, baseline, -0.01)
    pad = 0.0
    vx, vy = MARK_MIN - pad, MARK_MIN - pad
    vw, vh = text_end - vx + pad, (MARK_MAX - MARK_MIN) + 2 * pad
    t = f"<title>{name}</title>" if title else ""
    svg = (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{fmt(vx)} {fmt(vy)} {fmt(vw)} {fmt(vh)}" '
        f'role="img" aria-label="{name}">{t}'
        f"{mark_svg_body(prefix, mark_color)}"
        f'<path fill="{text_color}" d="{d}"/></svg>'
    )
    return svg, vw / vh


def mark_svg(prefix: str, color: str) -> str:
    vx, vw = MARK_MIN, MARK_MAX - MARK_MIN
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{fmt(vx)} {fmt(vx)} {fmt(vw)} {fmt(vw)}" '
        f'role="img" aria-label="Connekt mark">{mark_svg_body(prefix, color)}</svg>'
    )


def write(path: str, content: str):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(content)
    print("wrote", os.path.relpath(path, ROOT))


def find_chrome():
    for c in (
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        shutil.which("google-chrome") or "",
        shutil.which("chromium") or "",
    ):
        if c and os.path.exists(c):
            return c
    return None


def render_png(svg: str, aspect: float, height_px: int, out: str):
    chrome = find_chrome()
    if not chrome:
        print("skip PNG (Chrome not found):", out)
        return
    width_px = int(round(height_px * aspect))
    with tempfile.TemporaryDirectory() as tmp:
        html = os.path.join(tmp, "logo.html")
        with open(html, "w", encoding="utf-8") as f:
            f.write(
                "<!doctype html><html><head><style>html,body{margin:0;background:transparent}"
                f"svg{{display:block;width:{width_px}px;height:{height_px}px}}</style></head>"
                f"<body>{svg}</body></html>"
            )
        subprocess.run(
            [
                chrome, "--headless=new", "--disable-gpu", "--hide-scrollbars",
                f"--user-data-dir={os.path.join(tmp, 'profile')}",
                "--default-background-color=00000000",
                f"--window-size={width_px},{height_px}",
                f"--screenshot={out}", "file://" + html,
            ],
            check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60,
        )
    print("wrote", os.path.relpath(out, ROOT))


# ---------------------------------------------------------------- Android launcher icon

def _vd_loop_path(color: str, width: float) -> str:
    x0, y0, x1, y1, r = LOOP_X, LOOP_Y, LOOP_X + LOOP_W, LOOP_Y + LOOP_H, LOOP_R
    d = (
        f"M{fmt(x0 + r)},{fmt(y0)} L{fmt(x1 - r)},{fmt(y0)} "
        f"A{fmt(r)},{fmt(r)} 0 0 1 {fmt(x1 - r)},{fmt(y1)} "
        f"L{fmt(x0 + r)},{fmt(y1)} A{fmt(r)},{fmt(r)} 0 0 1 {fmt(x0 + r)},{fmt(y0)} Z"
    )
    return (
        f'<path android:pathData="{d}" android:strokeColor="{color}" '
        f'android:strokeWidth="{fmt(width)}" android:fillColor="#00000000"/>'
    )


def _vd_rot(angle: int, inner: str) -> str:
    return f'<group android:pivotX="32" android:pivotY="32" android:rotation="{angle}">{inner}</group>'


def launcher_foreground(ink: str, bg: str) -> str:
    # Mark visual extent mapped to ~50dp inside the 108dp adaptive canvas (66dp safe zone).
    scale = 50.0 / (MARK_MAX - MARK_MIN)
    offset = 54.0 - C * scale
    body = (
        _vd_rot(45, _vd_loop_path(ink, STROKE))
        + f'<group><clip-path android:pathData="{VBOW}"/>{_vd_rot(-45, _vd_loop_path(bg, HALO))}</group>'
        + _vd_rot(-45, _vd_loop_path(EMBER, STROKE))
        + f'<group><clip-path android:pathData="{HBOW}"/>'
        + _vd_rot(45, _vd_loop_path(bg, HALO))
        + _vd_rot(45, _vd_loop_path(ink, STROKE))
        + "</group>"
    )
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        "<!-- Generated by tools/brand/build_brand.py. Do not edit by hand. -->\n"
        '<vector xmlns:android="http://schemas.android.com/apk/res/android" '
        'android:width="108dp" android:height="108dp" android:viewportWidth="108" android:viewportHeight="108">'
        f'<group android:translateX="{fmt(offset)}" android:translateY="{fmt(offset)}" '
        f'android:scaleX="{fmt(scale)}" android:scaleY="{fmt(scale)}">{body}</group></vector>\n'
    )


def solid_background(color: str) -> str:
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        "<!-- Generated by tools/brand/build_brand.py. Do not edit by hand. -->\n"
        '<vector xmlns:android="http://schemas.android.com/apk/res/android" '
        'android:width="108dp" android:height="108dp" android:viewportWidth="108" android:viewportHeight="108">'
        f'<path android:fillColor="{color}" android:pathData="M0,0h108v108h-108z"/></vector>\n'
    )


ADAPTIVE = (
    '<?xml version="1.0" encoding="utf-8"?>\n'
    '<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">\n'
    '    <background android:drawable="@drawable/ic_launcher_background" />\n'
    '    <foreground android:drawable="@drawable/ic_launcher_foreground" />\n'
    "</adaptive-icon>\n"
)


def legacy_icon(ink: str, bg: str, round_shape: bool) -> str:
    """API 21-25 fallback: flat vector with the background shape baked in."""
    shape = (
        "M54,0 A54,54 0 1,1 54,108 A54,54 0 1,1 54,0 Z" if round_shape
        else "M24,0 H84 A24,24 0 0,1 108,24 V84 A24,24 0 0,1 84,108 H24 A24,24 0 0,1 0,84 V24 A24,24 0 0,1 24,0 Z"
    )
    fg = launcher_foreground(ink, bg)
    inner = fg[fg.index("<group"):fg.rindex("</vector>")]
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        "<!-- Generated by tools/brand/build_brand.py. Do not edit by hand. -->\n"
        '<vector xmlns:android="http://schemas.android.com/apk/res/android" '
        'android:width="48dp" android:height="48dp" android:viewportWidth="108" android:viewportHeight="108">'
        f'<path android:fillColor="{bg}" android:pathData="{shape}"/>{inner}</vector>\n'
    )


# ---------------------------------------------------------------- Lucide conversion

NUM_RE = re.compile(r"[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?")
ARGS = {"m": 2, "l": 2, "h": 1, "v": 1, "c": 6, "s": 4, "q": 4, "t": 2, "a": 7, "z": 0}


def normalize_path(d: str) -> str:
    """Re-serializes SVG path data with explicit separators (safe for Android PathParser)."""
    out, i, cmd, argi = [], 0, None, 0
    while i < len(d):
        ch = d[i]
        if ch in " ,\t\r\n":
            i += 1
            continue
        if ch.isalpha():
            cmd, argi = ch, 0
            out.append(ch)
            i += 1
            continue
        if cmd is None:
            raise ValueError(f"bad path: {d}")
        if cmd.lower() == "a" and argi % 7 in (3, 4):
            out.append(ch)
            i += 1
        else:
            m = NUM_RE.match(d, i)
            if not m:
                raise ValueError(f"bad number at {i} in {d}")
            out.append(m.group(0))
            i = m.end()
        argi += 1
    s = ""
    for tok in out:
        s += (tok if tok.isalpha() else (" " + tok if s and not s[-1].isalpha() else tok))
    return s


def element_to_path(el) -> str:
    tag = el.tag.split("}")[-1]
    g = lambda k, dflt="0": float(el.get(k, dflt))
    if tag == "path":
        return normalize_path(el.get("d"))
    if tag == "line":
        return f"M{fmt(g('x1'))} {fmt(g('y1'))}L{fmt(g('x2'))} {fmt(g('y2'))}"
    if tag in ("polyline", "polygon"):
        pts = [float(v) for v in NUM_RE.findall(el.get("points"))]
        pairs = [f"{fmt(pts[k])} {fmt(pts[k + 1])}" for k in range(0, len(pts), 2)]
        return "M" + "L".join(pairs) + ("Z" if tag == "polygon" else "")
    if tag == "circle":
        cx, cy, r = g("cx"), g("cy"), g("r")
        return (f"M{fmt(cx - r)} {fmt(cy)}a{fmt(r)} {fmt(r)} 0 1 0 {fmt(2 * r)} 0"
                f"a{fmt(r)} {fmt(r)} 0 1 0 {fmt(-2 * r)} 0")
    if tag == "ellipse":
        cx, cy, rx, ry = g("cx"), g("cy"), g("rx"), g("ry")
        return (f"M{fmt(cx - rx)} {fmt(cy)}a{fmt(rx)} {fmt(ry)} 0 1 0 {fmt(2 * rx)} 0"
                f"a{fmt(rx)} {fmt(ry)} 0 1 0 {fmt(-2 * rx)} 0")
    if tag == "rect":
        x, y, w, h = g("x"), g("y"), g("width"), g("height")
        rx = float(el.get("rx", el.get("ry", "0")))
        ry = float(el.get("ry", el.get("rx", "0")))
        if rx == 0:
            return f"M{fmt(x)} {fmt(y)}h{fmt(w)}v{fmt(h)}h{fmt(-w)}Z"
        return (
            f"M{fmt(x + rx)} {fmt(y)}H{fmt(x + w - rx)}A{fmt(rx)} {fmt(ry)} 0 0 1 {fmt(x + w)} {fmt(y + ry)}"
            f"V{fmt(y + h - ry)}A{fmt(rx)} {fmt(ry)} 0 0 1 {fmt(x + w - rx)} {fmt(y + h)}"
            f"H{fmt(x + rx)}A{fmt(rx)} {fmt(ry)} 0 0 1 {fmt(x)} {fmt(y + h - ry)}"
            f"V{fmt(y + ry)}A{fmt(rx)} {fmt(ry)} 0 0 1 {fmt(x + rx)} {fmt(y)}Z"
        )
    raise ValueError(f"unsupported element {tag}")


def load_lucide(name: str):
    path = os.path.join(LUCIDE_DIR, f"{name}.svg")
    tree = ET.parse(path)
    return [element_to_path(el) for el in tree.getroot() if not callable(el.tag)]


def lucide_vector_drawable(paths) -> str:
    # normalize_path has split compact SVG numbers like ".25.25". Some Android
    # versions need a leading zero for both ".25" and "-.25" in pathData.
    android_paths = (re.sub(r"(?<!\d)\.(?=\d)", "0.", d) for d in paths)
    body = "".join(
        f'<path android:pathData="{d}" android:strokeColor="#FF000000" android:strokeWidth="{ICON_STROKE}" '
        'android:strokeLineCap="round" android:strokeLineJoin="round" android:fillColor="#00000000"/>'
        for d in android_paths
    )
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        "<!-- Lucide icon (ISC License). Generated by tools/brand/build_brand.py. -->\n"
        '<vector xmlns:android="http://schemas.android.com/apk/res/android" android:width="24dp" '
        'android:height="24dp" android:viewportWidth="24" android:viewportHeight="24">'
        f"{body}</vector>\n"
    )


def inject(html: str, marker: str, content: str) -> str:
    begin, end = f"<!-- {marker}:BEGIN -->", f"<!-- {marker}:END -->"
    if begin not in html or end not in html:
        raise SystemExit(f"marker {marker} missing in index.html")
    head, rest = html.split(begin, 1)
    _, tail = rest.split(end, 1)
    return f"{head}{begin}{content}{end}{tail}"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--name", default="Connekt", help="Brand wordmark text (case-sensitive)")
    ap.add_argument("--no-png", action="store_true")
    args = ap.parse_args()

    # Brand SVGs.
    logo, aspect = lockup_svg(args.name, "ckl", "currentColor", "currentColor")
    write(os.path.join(BRAND_DIR, "connekt-logo.svg"), logo + "\n")
    on_dark, _ = lockup_svg(args.name, "ckd", INK_LIGHT, INK_LIGHT)
    on_light, _ = lockup_svg(args.name, "ckw", INK_DARK, INK_DARK)
    write(os.path.join(BRAND_DIR, "connekt-logo-on-dark.svg"), on_dark + "\n")
    write(os.path.join(BRAND_DIR, "connekt-logo-on-light.svg"), on_light + "\n")
    write(os.path.join(BRAND_DIR, "connekt-mark.svg"), mark_svg("ckm", "currentColor") + "\n")

    app_icon = (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">'
        f'<rect width="64" height="64" rx="14" fill="{ICON_BG_DARK}"/>'
        f'<g transform="translate(32 32) scale(1.14) translate(-32 -32)">{mark_svg_body("cki", INK_LIGHT)}</g></svg>'
    )
    write(os.path.join(BRAND_DIR, "connekt-app-icon.svg"), app_icon + "\n")

    if not args.no_png:
        render_png(on_dark, aspect, 256, os.path.join(BRAND_DIR, "connekt-logo-on-dark.png"))
        render_png(on_light, aspect, 256, os.path.join(BRAND_DIR, "connekt-logo-on-light.png"))
        render_png(app_icon, 1.0, 512, os.path.join(BRAND_DIR, "connekt-app-icon.png"))

    # Android launcher icons.
    write(os.path.join(ANDROID_RES, "drawable", "ic_launcher_background.xml"), solid_background(ICON_BG_DARK))
    write(os.path.join(ANDROID_RES, "drawable", "ic_launcher_foreground.xml"), launcher_foreground(INK_LIGHT, ICON_BG_DARK))
    write(os.path.join(ANDROID_RES_B, "drawable", "ic_launcher_background.xml"), solid_background(ICON_BG_LIGHT))
    write(os.path.join(ANDROID_RES_B, "drawable", "ic_launcher_foreground.xml"), launcher_foreground(INK_DARK, ICON_BG_LIGHT))
    for res, ink, bg in ((ANDROID_RES, INK_LIGHT, ICON_BG_DARK), (ANDROID_RES_B, INK_DARK, ICON_BG_LIGHT)):
        write(os.path.join(res, "mipmap-anydpi", "ic_launcher.xml"), legacy_icon(ink, bg, False))
        write(os.path.join(res, "mipmap-anydpi", "ic_launcher_round.xml"), legacy_icon(ink, bg, True))
    write(os.path.join(ANDROID_RES, "mipmap-anydpi-v26", "ic_launcher.xml"), ADAPTIVE)
    write(os.path.join(ANDROID_RES, "mipmap-anydpi-v26", "ic_launcher_round.xml"), ADAPTIVE)

    # Lucide icons for Android + web sprite.
    symbols = []
    for name in LUCIDE_ICONS:
        paths = load_lucide(name)
        write(
            os.path.join(ANDROID_RES, "drawable", "ic_lc_" + name.replace("-", "_") + ".xml"),
            lucide_vector_drawable(paths),
        )
        inner = "".join(f'<path d="{d}"/>' for d in paths)
        symbols.append(f'<symbol id="i-{name}" viewBox="0 0 24 24">{inner}</symbol>')

    sprite = '<svg xmlns="http://www.w3.org/2000/svg" style="display:none">' + "".join(symbols) + "</svg>"
    web_logo, _ = lockup_svg(args.name, "wl", "currentColor", "currentColor", title=False)
    web_logo_tag = web_logo.replace("<svg ", '<svg class="brand-logo" ', 1)
    favicon = base64.b64encode(app_icon.encode("utf-8")).decode("ascii")
    favicon_tag = f'<link rel="icon" type="image/svg+xml" href="data:image/svg+xml;base64,{favicon}" />'

    web_mobile = os.path.join(ROOT, "examples", "web-demo", "mobile.html")
    for target_html in (WEB_INDEX, web_mobile):
        if not os.path.exists(target_html):
            continue
        with open(target_html, "r", encoding="utf-8") as f:
            html = f.read()
        html = inject(html, "ICONS", sprite)
        html = inject(html, "LOGO", web_logo_tag)
        html = inject(html, "FAVICON", favicon_tag)
        with open(target_html, "w", encoding="utf-8") as f:
            f.write(html)
        print("updated", os.path.relpath(target_html, ROOT))


if __name__ == "__main__":
    main()

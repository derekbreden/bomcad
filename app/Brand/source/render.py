#!/usr/bin/env python3
"""Render flat previews and contact sheets from the layer SVGs.

Needs rsvg-convert (Homebrew librsvg). Output goes to ../previews/.
Run: python3 render.py            (all variants)
     python3 render.py b-slate-steel
"""
import math
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(os.path.dirname(HERE), "previews")
SIZES = [1024, 256, 128, 64, 32, 16]
LABELS = {
    "a-layout-blue": "A  layout blue",
    "b-slate-steel": "B  slate and steel",
    "c-blue-manila": "C  layout blue, manila tag",
}


def squircle(x, y, size, n=5.0, steps=240):
    """macOS-like continuous-corner square as a superellipse |x|^n + |y|^n = 1."""
    r = size / 2
    cx, cy = x + r, y + r
    p = []
    for i in range(steps):
        t = 2 * math.pi * i / steps
        c, s = math.cos(t), math.sin(t)
        p.append((cx + r * math.copysign(abs(c) ** (2 / n), c),
                  cy + r * math.copysign(abs(s) ** (2 / n), s)))
    return "M" + " L".join(f"{a:.2f},{b:.2f}" for a, b in p) + " Z"


def inner(path):
    text = open(path).read()
    return re.sub(r"^.*?<svg[^>]*>|</svg>\s*$", "", text, flags=re.S)


def flat_svg(variant):
    src = os.path.join(HERE, variant)
    layers = "".join(inner(os.path.join(src, f)) for f in ("background.svg", "part.svg", "tag.svg"))
    # macOS grid: an 824 body centred on the 1024 canvas, with the system's drop shadow.
    body = squircle(100, 100, 824)
    return f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">
<defs>
<clipPath id="body"><path d="{body}"/></clipPath>
<filter id="drop" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="14"/></filter>
<linearGradient id="sheen" x1="0" y1="0" x2="0" y2="1">
<stop offset="0" stop-color="#fff" stop-opacity="0.22"/><stop offset="0.45" stop-color="#fff" stop-opacity="0"/></linearGradient>
</defs>
<path d="{body}" fill="#000" opacity="0.32" transform="translate(0,12)" filter="url(#drop)"/>
<g clip-path="url(#body)"><g transform="translate(100,100) scale({824 / 1024})">{layers}</g>
<path d="{body}" fill="url(#sheen)"/></g>
<path d="{body}" fill="none" stroke="#fff" stroke-opacity="0.28" stroke-width="3"/>
</svg>
'''


def rsvg(svg_path, png_path, width=None):
    cmd = ["rsvg-convert", svg_path, "-o", png_path]
    if width:
        cmd[1:1] = ["-w", str(width), "-h", str(width)]
    subprocess.run(cmd, check=True)


def sheet_svg(variant):
    label = LABELS.get(variant, variant)
    w = 1640
    band_h = 360
    parts = []
    for i, (bg, fg) in enumerate((("#E9E9EC", "#3A3A3C"), ("#1C1C1E", "#D8D8DC"))):
        y0 = 70 + i * band_h
        parts.append(f'<rect x="0" y="{y0}" width="{w}" height="{band_h}" fill="{bg}"/>')
        x = 40
        for s in [256, 128, 64, 32, 16]:
            parts.append(f'<image href="{variant}-{s}.png" x="{x}" y="{y0 + 40}" width="{s}" height="{s}"/>')
            parts.append(f'<text x="{x}" y="{y0 + band_h - 30}" fill="{fg}" font-family="Helvetica" font-size="18">{s}</text>')
            x += s + 50
        # 16 and 32 magnified with hard pixels, to judge the grid.
        for s, k in ((32, 6), (16, 8)):
            parts.append(f'<image href="{variant}-{s}.png" x="{x}" y="{y0 + 40}" width="{s * k}" height="{s * k}" '
                         'style="image-rendering:pixelated" image-rendering="optimizeSpeed"/>')
            parts.append(f'<text x="{x}" y="{y0 + band_h - 30}" fill="{fg}" font-family="Helvetica" font-size="18">{s} at {k}x</text>')
            x += s * k + 50
    return (f'<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" '
            f'width="{w}" height="{70 + 2 * band_h}" viewBox="0 0 {w} {70 + 2 * band_h}">'
            f'<rect width="100%" height="100%" fill="#fff"/>'
            f'<text x="40" y="46" font-family="Helvetica" font-weight="bold" font-size="26" fill="#111">{label}</text>'
            + "".join(parts) + "</svg>")


def compare_svg(variants):
    col = 470
    w = 40 + col * len(variants)
    parts = []
    for i, v in enumerate(variants):
        x = 40 + i * col
        parts.append(f'<text x="{x}" y="46" font-family="Helvetica" font-weight="bold" font-size="24" fill="#111">{LABELS.get(v, v)}</text>')
        parts.append(f'<image href="{v}/{v}-256.png" x="{x}" y="70" width="256" height="256"/>')
        for j, bg in enumerate(("#E9E9EC", "#1C1C1E")):
            y = 350 + j * 150
            parts.append(f'<rect x="{x - 20}" y="{y - 20}" width="{col - 20}" height="140" fill="{bg}"/>')
            parts.append(f'<image href="{v}/{v}-32.png" x="{x}" y="{y + 34}" width="32" height="32"/>')
            parts.append(f'<image href="{v}/{v}-16.png" x="{x + 52}" y="{y + 42}" width="16" height="16"/>')
            parts.append(f'<image href="{v}/{v}-32.png" x="{x + 100}" y="{y}" width="100" height="100" '
                         'style="image-rendering:pixelated" image-rendering="optimizeSpeed"/>')
    parts.append('<text x="40" y="660" font-family="Helvetica" font-size="16" fill="#555">'
                 'Each column: 256, then 32 and 16 at true size and 32 magnified, on light and dark.</text>')
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="690" viewBox="0 0 {w} 690">'
            f'<rect width="100%" height="100%" fill="#fff"/>' + "".join(parts) + "</svg>")


def dock_svg(variant):
    """A Dock-like strip on a drawn wallpaper: the icon at 128 among five plain neighbours."""
    w, h = 1060, 440
    cell, gap = 128, 26
    n = 6
    bar_w = n * cell + (n - 1) * gap + 40
    bx, by = (w - bar_w) / 2, h - cell - 60
    neighbours = [("#FF9F0A", "#F2700F"), ("#34C759", "#1E9E43"), None,
                  ("#F5F5F7", "#D9D9DE"), ("#5E5CE6", "#3A36C7"), ("#FF375F", "#D41A45")]
    wallpaper = (
        '<rect width="100%" height="100%" fill="#2A1B5C"/>'
        '<circle cx="180" cy="120" r="260" fill="#E8508F"/>'
        '<circle cx="620" cy="60" r="240" fill="#F7B733"/>'
        '<circle cx="960" cy="260" r="300" fill="#2BB3C9"/>'
        '<circle cx="420" cy="420" r="260" fill="#6C3BD6"/>')
    icons = []
    for i, c in enumerate(neighbours):
        x = bx + 20 + i * (cell + gap)
        y = by + 16
        if c is None:
            icons.append(f'<image href="{variant}/{variant}-128.png" x="{x}" y="{y}" width="128" height="128"/>')
            continue
        body = squircle(x + 12.5, y + 12.5, 103)
        icons.append(f'<linearGradient id="n{i}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{c[0]}"/>'
                     f'<stop offset="1" stop-color="{c[1]}"/></linearGradient>'
                     f'<path d="{body}" fill="#000" opacity="0.3" transform="translate(0,1.5)" filter="url(#ish)"/>'
                     f'<path d="{body}" fill="url(#n{i})"/>')
    bar = f'<rect x="{bx}" y="{by}" width="{bar_w}" height="{cell + 32}" rx="30"/>'
    return f'''<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">
<defs>
<filter id="soft" x="-30%" y="-30%" width="160%" height="160%"><feGaussianBlur stdDeviation="60"/></filter>
<filter id="frost" x="-10%" y="-10%" width="120%" height="120%"><feGaussianBlur stdDeviation="22"/></filter>
<filter id="ish" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="2"/></filter>
<clipPath id="bar">{bar}</clipPath>
</defs>
<rect width="100%" height="100%" fill="#8A4FB8"/>
<g filter="url(#soft)">{wallpaper}</g>
<g clip-path="url(#bar)"><rect width="100%" height="100%" fill="#8A4FB8"/><g filter="url(#frost)"><g filter="url(#soft)">{wallpaper}</g></g>
<rect width="100%" height="100%" fill="#fff" opacity="0.22"/></g>
<rect x="{bx}" y="{by}" width="{bar_w}" height="{cell + 32}" rx="30" fill="none" stroke="#fff" stroke-opacity="0.45" stroke-width="1.5"/>
{"".join(icons)}
<text x="24" y="36" font-family="Helvetica" font-size="18" fill="#fff" opacity="0.85">{LABELS.get(variant, variant)} at 128 px in a Dock-like bar (third from left)</text>
</svg>'''


def main():
    variants = sys.argv[1:] or sorted(d for d in os.listdir(HERE) if os.path.isdir(os.path.join(HERE, d)) and not d.startswith((".", "_")))
    for v in variants:
        d = os.path.join(OUT, v)
        os.makedirs(d, exist_ok=True)
        flat = os.path.join(d, f"{v}-flat.svg")
        open(flat, "w").write(flat_svg(v))
        for s in SIZES:
            rsvg(flat, os.path.join(d, f"{v}-{s}.png"), s)
        sheet = os.path.join(d, "contact-sheet.svg")
        open(sheet, "w").write(sheet_svg(v))
        rsvg(sheet, os.path.join(d, "contact-sheet.png"))
        os.remove(sheet)
    if "b-slate-steel" in variants:
        dock = os.path.join(OUT, "dock.svg")
        open(dock, "w").write(dock_svg("b-slate-steel"))
        rsvg(dock, os.path.join(OUT, "dock-strip.png"))
        os.remove(dock)
    all_v = sorted(x for x in os.listdir(OUT) if os.path.isdir(os.path.join(OUT, x)))
    cmp_path = os.path.join(OUT, "compare.svg")
    open(cmp_path, "w").write(compare_svg(all_v))
    rsvg(cmp_path, os.path.join(OUT, "compare.png"))
    os.remove(cmp_path)


if __name__ == "__main__":
    main()

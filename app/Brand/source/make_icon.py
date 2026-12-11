#!/usr/bin/env python3
"""Assemble ../AppIcon.icon (Icon Composer bundle) from one variant's layers.

The background becomes the icon's fill, so the system owns the shape and the
glass. The part and the tag are separate groups so each gets its own depth,
highlight and shadow. Run: python3 make_icon.py [variant]
"""
import json
import os
import re
import shutil
import subprocess
import tempfile
import sys

sys.dont_write_bytecode = True  # keep source/ free of __pycache__
from make_layers import VARIANTS

HERE = os.path.dirname(os.path.abspath(__file__))
BRAND = os.path.dirname(HERE)

FILLS = {
    # (light top, light bottom, dark top, dark bottom)
    "b-slate-steel": ("#7D8B93", "#4F5B62", "#3E484E", "#1F2629"),
    "a-layout-blue": ("#2D56DA", "#142C84", "#1C3AA3", "#0A1A55"),
    "c-blue-manila": ("#2D56DA", "#142C84", "#1C3AA3", "#0A1A55"),
}


# The tinted copy of the tag swaps these colours of the variant's palette.
TINTED_TAG = {"tag": "#F2F2F2", "tag_ink": "#7A7A7A", "eyelet": "#C8C8C8"}


def color(hex_):
    r, g, b = (int(hex_[i:i + 2], 16) / 255 for i in (1, 3, 5))
    return f"srgb:{r:.5f},{g:.5f},{b:.5f},1.00000"


def gradient(top, bottom):
    return {"linear-gradient": [color(top), color(bottom)],
            "orientation": {"start": {"x": 0.5, "y": 0}, "stop": {"x": 0.5, "y": 1}}}


def without_painted_shadow(svg):
    # The flat previews paint the tag's shadow; on glass the system casts it.
    return re.sub(r'<polygon [^>]*opacity="0\.35"[^>]*/>\n', "", svg)


def main():
    variant = sys.argv[1] if len(sys.argv) > 1 else "b-slate-steel"
    src = os.path.join(HERE, variant)
    out = os.path.join(BRAND, "AppIcon.icon")
    shutil.rmtree(out, ignore_errors=True)
    os.makedirs(os.path.join(out, "Assets"))
    shutil.copy(os.path.join(src, "part.svg"), os.path.join(out, "Assets", "part.svg"))
    with open(os.path.join(src, "tag.svg")) as f:
        tag = without_painted_shadow(f.read())
    with open(os.path.join(out, "Assets", "tag.svg"), "w") as f:
        f.write(tag)
    # Tinted icons are built from luminance, where a saturated tag goes dark and
    # sinks into the fill. This copy keeps the tag as light as the part.
    tinted = tag
    for k, val in TINTED_TAG.items():
        tinted = tinted.replace(f'"{VARIANTS[variant][k]}"', f'"{val}"')
    with open(os.path.join(out, "Assets", "tag-tinted.svg"), "w") as f:
        f.write(tinted)

    lt, lb, dt, db = FILLS[variant]
    doc = {
        "fill-specializations": [
            {"value": gradient(lt, lb)},
            {"appearance": "dark", "value": gradient(dt, db)},
        ],
        # Groups are listed front to back.
        "groups": [
            {
                "name": "Tag",
                "layers": [{
                    "name": "tag",
                    "image-name-specializations": [
                        {"value": "tag.svg"},
                        {"appearance": "tinted", "value": "tag-tinted.svg"},
                    ],
                    "glass": True,
                }],
                "lighting": "combined",
                "specular": True,
                "shadow": {"kind": "layer-color", "opacity": 0.5},
                "translucency": {"enabled": True, "value": 0.25},
            },
            {
                "name": "Part",
                "layers": [{"name": "part", "image-name": "part.svg", "glass": True}],
                "lighting": "combined",
                "specular": True,
                "shadow": {"kind": "neutral", "opacity": 0.5},
                # The three face tones carry the form; keep the glass mostly opaque.
                "translucency": {"enabled": True, "value": 0.15},
            },
        ],
        "supported-platforms": {"squares": ["macOS"]},
    }
    with open(os.path.join(out, "icon.json"), "w") as f:
        json.dump(doc, f, indent=2)
        f.write("\n")


ICTOOL = "/Applications/Xcode.app/Contents/Applications/Icon Composer.app/Contents/Executables/ictool"
RENDITIONS = ["Default", "Dark", "ClearLight", "ClearDark", "TintedLight", "TintedDark"]


def render_appearances():
    """Render the bundle the way the system does, one tile per appearance."""
    icon = os.path.join(BRAND, "AppIcon.icon")
    with tempfile.TemporaryDirectory() as tmp:
        tiles = []
        for i, r in enumerate(RENDITIONS):
            png = os.path.join(tmp, f"{r}.png")
            subprocess.run([ICTOOL, icon, "--export-image", "--output-file", png, "--platform", "macOS",
                            "--rendition", r, "--width", "512", "--height", "512", "--scale", "1"],
                           check=True, stdout=subprocess.DEVNULL)
            x, y = 20 + (i % 3) * 400, 20 + (i // 3) * 420
            bg = "#1C1C1E" if "Dark" in r else "#E9E9EC"
            tiles.append(f'<rect x="{x}" y="{y}" width="380" height="400" fill="{bg}"/>'
                         f'<image href="{r}.png" x="{x + 10}" y="{y + 10}" width="360" height="360"/>'
                         f'<text x="{x + 10}" y="{y + 392}" font-family="Helvetica" font-size="16" fill="#888">{r}</text>')
        sheet = os.path.join(tmp, "sheet.svg")
        with open(sheet, "w") as f:
            f.write('<svg xmlns="http://www.w3.org/2000/svg" width="1220" height="880">'
                    '<rect width="100%" height="100%" fill="#fff"/>' + "".join(tiles) + "</svg>")
        subprocess.run(["rsvg-convert", sheet, "-o", os.path.join(BRAND, "previews", "appicon-appearances.png")],
                       check=True)


if __name__ == "__main__":
    main()
    if os.path.exists(ICTOOL):
        render_appearances()

#!/usr/bin/env python3
"""Write the layer SVGs for each icon variant.

Every layer is a 1024 x 1024 canvas that stands for the whole icon body (the
squircle), which is how Icon Composer places layers. The part is drawn from its
real dimensions in an isometric view, so the faces and the bore stay true when
the numbers change. Run from anywhere: python3 make_layers.py
"""
import math
import os

HERE = os.path.dirname(os.path.abspath(__file__))

C30, S30 = math.cos(math.radians(30)), 0.5


def iso(o, s, x, y, z):
    """Model point (x right-down, y left-down, z up) to canvas point."""
    return (o[0] + s * (x - y) * C30, o[1] + s * ((x + y) * S30 - z))


def pts(p):
    return " ".join(f"{x:.1f},{y:.1f}" for x, y in p)


def ellipse_path(cx, cy, rx, ry):
    return (f"M{cx - rx:.1f},{cy:.1f} a{rx:.1f},{ry:.1f} 0 1,0 {2 * rx:.1f},0 "
            f"a{rx:.1f},{ry:.1f} 0 1,0 {-2 * rx:.1f},0 Z")


def svg(body, comment):
    return ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" '
            'width="1024" height="1024">\n'
            f"<!-- {comment} -->\n{body}</svg>\n")


# ---------------------------------------------------------------- variants
VARIANTS = {
    "a-layout-blue": dict(
        bg=("#2D56DA", "#1C3AA3", "#142C84"),
        top="#E6ECF6", left="#AEBCD6", right="#7486AB",
        rim="#FFFFFF", bore="#26314F", bore_wall="#56658A", ledge="#C9D3E6",
        tag="#FFFFFF", tag_edge="#C9D3E8", tag_ink="#1F3FB4", eyelet="#D3DCEE",
        string="#0E1E5C", shadow="#06103A",
    ),
    "b-slate-steel": dict(
        bg=("#7D8B93", "#66737A", "#4F5B62"),
        # Each face runs from its lit end to its far end, as bead-blasted metal does;
        # neutral grey with a trace of warmth so it stays metal against the cool slate.
        top=("#F7F8F8", "#E4E8EA"), left=("#BCC3C8", "#A8B1B7"), right=("#5F6970", "#50595F"),
        rim="#FFFFFF", bore="#2A3238", bore_wall="#707B82",
        tag="#2F6DF0", tag_edge="#1E55CF", tag_ink="#FFFFFF", eyelet="#8FB1FA",
        string="#1B2830", shadow="#1E272C",
        # Small-size simplification: a plain bore, a heavier string tied at the
        # tag's hole, and the tag pushed further onto the part.
        simple=True, r_bore=0.22, string_w=30,
        tag_at=(498.0, 716.0), tag_angle=-20.0,
    ),
    "c-blue-manila": dict(
        bg=("#2D56DA", "#1C3AA3", "#142C84"),
        top="#E6ECF6", left="#AEBCD6", right="#7486AB",
        rim="#FFFFFF", bore="#26314F", bore_wall="#56658A", ledge="#C9D3E6",
        tag="#F3DE9C", tag_edge="#D9BF72", tag_ink="#1C3AA3", eyelet="#FFF6D8",
        string="#0E1E5C", shadow="#06103A",
    ),
}


# Block: long side runs down-right, with a step milled across its far end.
# The vertical edges land on whole pixels of the 32 px icon: in the flat macOS
# preview the body is 824 of 1024, so one 32 px pixel is 32 / 0.8047 = 39.77
# canvas units. S * cos30 * (BY, XS, BX + BY) = (6, 5, 14) of those units, and
# O puts the left silhouette edge on pixel 6.
U = 32 / (824 / 1024)
S = 6 * U / C30
BX, BY, BZ = 14 * U / (S * C30) - 1.0, 1.00, 0.95
XS, ZS = 5 * U / (S * C30), 0.48     # where the step starts along x, and its height
O = (6 * U - 100 / (824 / 1024) + 6 * U, 176.0)   # top-back corner, model (0, 0, BZ)
R_CB, R_BORE, CB_DEPTH = 0.29, 0.18, 0.08  # counterbore radius, bore radius, ledge depth


def part_geometry():
    """Face polygons and bore ellipses of the part, in canvas units."""
    o = (O[0], O[1] + S * BZ)
    P = lambda x, y, z: iso(o, S, x, y, z)
    g = dict(
        top_hi=[P(0, 0, BZ), P(XS, 0, BZ), P(XS, BY, BZ), P(0, BY, BZ)],
        riser=[P(XS, 0, BZ), P(XS, BY, BZ), P(XS, BY, ZS), P(XS, 0, ZS)],
        top_lo=[P(XS, 0, ZS), P(BX, 0, ZS), P(BX, BY, ZS), P(XS, BY, ZS)],
        right=[P(BX, 0, ZS), P(BX, BY, ZS), P(BX, BY, 0), P(BX, 0, 0)],
        left=[P(0, BY, BZ), P(XS, BY, BZ), P(XS, BY, ZS), P(BX, BY, ZS), P(BX, BY, 0), P(0, BY, 0)],
        hi_edge=P(XS, BY * 0.55, BZ),
    )
    g["cx"], g["cy"] = P(XS / 2, BY / 2, BZ)
    # A circle of radius r on a horizontal face projects to an axis-aligned
    # ellipse with semi-axes r*S*sqrt(1.5) and r*S*sqrt(0.5).
    kx, ky = S * math.sqrt(1.5), S * math.sqrt(0.5)
    g["rx1"], g["ry1"] = R_CB * kx, R_CB * ky
    g["rx2"], g["ry2"] = R_BORE * kx, R_BORE * ky
    g["dz"] = CB_DEPTH * S
    return g


def face_fill(v, key, poly, defs):
    """A flat colour, or a two-stop gradient along the face from its first to its third corner."""
    c = v[key]
    if isinstance(c, str):
        return c
    (x0, y0), (x1, y1) = poly[0], poly[2]
    gid = f"f-{key}-{len(defs)}"
    defs.append(f'<linearGradient id="{gid}" gradientUnits="userSpaceOnUse" x1="{x0:.1f}" y1="{y0:.1f}" '
                f'x2="{x1:.1f}" y2="{y1:.1f}"><stop offset="0" stop-color="{c[0]}"/>'
                f'<stop offset="1" stop-color="{c[1]}"/></linearGradient>')
    return f"url(#{gid})"


def part_svg_simple(v):
    """The part with a plain through bore: holds together down to 32 px."""
    g = part_geometry()
    kx, ky = S * math.sqrt(1.5), S * math.sqrt(0.5)
    rx, ry = v["r_bore"] * kx, v["r_bore"] * ky
    cx, cy = g["cx"], g["cy"]
    g.update(rx2=rx, ry2=ry, dz=0.0)
    defs, out = [], []
    for key, face in (("left", "left"), ("right", "right"), ("right", "riser"), ("top", "top_lo"), ("top", "top_hi")):
        fill = face_fill(v, key, g[face], defs)
        out.append(f'<polygon points="{pts(g[face])}" fill="{fill}"/>')
    for line in ([g["top_hi"][3], g["top_hi"][2], g["top_hi"][1]], [g["top_lo"][3], g["top_lo"][2], g["top_lo"][1]]):
        out.append(f'<polyline points="{pts(line)}" fill="none" stroke="{v["rim"]}" '
                   'stroke-width="12" stroke-linejoin="round" opacity="0.9"/>')
    # The bore: dark, with the lit band of its far wall just under the rim.
    defs.append(f'<clipPath id="bo"><path d="{ellipse_path(cx, cy, rx, ry)}"/></clipPath>')
    out.append(f'<path d="{ellipse_path(cx, cy, rx, ry)}" fill="{v["bore"]}"/>')
    out.append(f'<path clip-path="url(#bo)" fill-rule="evenodd" fill="{v["bore_wall"]}" '
               f'd="{ellipse_path(cx, cy, rx, ry)} {ellipse_path(cx, cy + ry * 0.7, rx, ry)}"/>')
    return f'<defs>{"".join(defs)}</defs>\n' + "\n".join(out) + "\n", g


def part_svg(v):
    if v.get("simple"):
        return part_svg_simple(v)
    g = part_geometry()
    top_hi, riser, top_lo, right, left = (g[k] for k in ("top_hi", "riser", "top_lo", "right", "left"))
    cx, cy, rx1, ry1, rx2, ry2, dz = (g[k] for k in ("cx", "cy", "rx1", "ry1", "rx2", "ry2", "dz"))
    out = []
    out.append(f'<polygon points="{pts(left)}" fill="{v["left"]}"/>')
    out.append(f'<polygon points="{pts(right)}" fill="{v["right"]}"/>')
    out.append(f'<polygon points="{pts(riser)}" fill="{v["right"]}"/>')
    out.append(f'<polygon points="{pts(top_lo)}" fill="{v["top"]}"/>')
    out.append(f'<polygon points="{pts(top_hi)}" fill="{v["top"]}"/>')
    # Rim light on the front top edges, heavy enough to hold at 64 px.
    for line in ([top_hi[3], top_hi[2], top_hi[1]], [top_lo[3], top_lo[2], top_lo[1]]):
        out.append(f'<polyline points="{pts(line)}" fill="none" stroke="{v["rim"]}" '
                   'stroke-width="10" stroke-linejoin="round" opacity="0.9"/>')
    # Counterbore: wall band, then ledge, then the bore going down out of sight.
    out.append(f'<defs><clipPath id="cb"><path d="{ellipse_path(cx, cy, rx1, ry1)}"/></clipPath>'
               f'<clipPath id="bo"><path d="{ellipse_path(cx, cy + dz, rx2, ry2)}"/></clipPath></defs>')
    out.append('<g clip-path="url(#cb)">')
    out.append(f'<path d="{ellipse_path(cx, cy, rx1, ry1)}" fill="{v["bore_wall"]}"/>')
    out.append(f'<path d="{ellipse_path(cx, cy + dz, rx1, ry1)}" fill="{v["ledge"]}"/>')
    out.append(f'<path d="{ellipse_path(cx, cy + dz, rx2, ry2)}" fill="{v["bore"]}"/>')
    # Lit band of the bore's far wall just under the ledge.
    out.append(f'<path clip-path="url(#bo)" fill-rule="evenodd" fill="{v["bore_wall"]}" '
               f'd="{ellipse_path(cx, cy + dz, rx2, ry2)} {ellipse_path(cx, cy + dz + ry2 * 0.8, rx2, ry2)}"/>')
    out.append("</g>")
    return "\n".join(out) + "\n", g


# Tag in its own frame: hole end at the left, clipped corners there.
TW, TH, CLIP = 350.0, 210.0, 62.0
HOLE_X, HOLE_R, RING_R = 72.0, 24.0, 46.0
TAG_ANGLE = -16.0
TAG_AT = (534.0, 742.0)     # canvas position of the tag frame's origin (its left tip)


def tag_frame():
    h = TH / 2
    return [(0, -h + CLIP), (CLIP, -h), (TW, -h), (TW, h), (CLIP, h), (0, h - CLIP)]


def tag_place(v=None):
    v = v or {}
    return v.get("tag_at", TAG_AT), v.get("tag_angle", TAG_ANGLE)


def to_canvas(px, py, v=None):
    (tx, ty), ang = tag_place(v)
    a = math.radians(ang)
    return (tx + px * math.cos(a) - py * math.sin(a),
            ty + px * math.sin(a) + py * math.cos(a))


def tag_svg(v):
    (tx, ty), ang = tag_place(v)
    g = [f'<g transform="translate({tx:.1f},{ty:.1f}) rotate({ang})">']
    # Contact shadow, offset down the page so it falls on the part and background alike.
    g.append(f'<polygon points="{pts([(x + 4, y + 16) for x, y in tag_frame()])}" '
             f'fill="{v["shadow"]}" opacity="0.35" stroke="{v["shadow"]}" '
             'stroke-width="14" stroke-linejoin="round"/>')
    g.append(f'<polygon points="{pts(tag_frame())}" fill="{v["tag"]}" stroke="{v["tag"]}" '
             'stroke-width="14" stroke-linejoin="round"/>')
    # Reinforcing ring and hole.
    g.append(f'<circle cx="{HOLE_X}" cy="0" r="{RING_R}" fill="{v["eyelet"]}"/>')
    g.append(f'<circle cx="{HOLE_X}" cy="0" r="{HOLE_R}" fill="{v["shadow"]}" opacity="0.85"/>')
    # Rules: a part number (short, heavy) and a line of text (long, lighter).
    x0 = 136
    g.append(f'<rect x="{x0}" y="-52" width="150" height="34" rx="17" fill="{v["tag_ink"]}"/>')
    g.append(f'<rect x="{x0}" y="14" width="150" height="24" rx="12" fill="{v["tag_ink"]}" opacity="0.55"/>')
    g.append("</g>")
    return "\n".join(g) + "\n"


def string_svg(v, b):
    """The loop: out of the bore, over the step, through the tag's hole."""
    hx, hy = to_canvas(HOLE_X, 0, v)
    sx, sy = b["cx"], b["cy"] + b["dz"] + b["ry2"] * 0.1
    if v.get("simple"):
        # Taut enough to read as tied: one shallow curve, bore to hole.
        d = (f"M{sx:.1f},{sy:.1f} C{sx + 70:.1f},{sy + 20:.1f} "
             f"{hx - 10:.1f},{hy - 110:.1f} {hx:.1f},{hy:.1f}")
        return (f'<path d="{d}" fill="none" stroke="{v["string"]}" stroke-width="{v["string_w"]}" '
                'stroke-linecap="round"/>\n')
    # One slack curve from the bore, over the step, down to the hole.
    d = (f"M{sx:.1f},{sy:.1f} C{sx + 90:.1f},{sy + 10:.1f} "
         f"{hx - 40:.1f},{hy - 200:.1f} {hx:.1f},{hy:.1f}")
    return (f'<path d="{d}" fill="none" stroke="{v["string"]}" stroke-width="18" '
            'stroke-linecap="round" stroke-linejoin="round"/>\n')


def string_loop_svg(v):
    """The part of the string that wraps round the tag's end, drawn above the tag."""
    if v.get("simple"):
        return ""
    a = to_canvas(HOLE_X, 0)
    b = to_canvas(-10, 30)
    c = to_canvas(-6, 60)
    d = f"M{a[0]:.1f},{a[1]:.1f} Q{b[0]:.1f},{b[1]:.1f} {c[0]:.1f},{c[1]:.1f}"
    return (f'<path d="{d}" fill="none" stroke="{v["string"]}" stroke-width="16" '
            'stroke-linecap="round"/>\n')


def background_svg(v):
    t, m, b = v["bg"]
    return (f'<defs><linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">'
            f'<stop offset="0" stop-color="{t}"/><stop offset="0.6" stop-color="{m}"/>'
            f'<stop offset="1" stop-color="{b}"/></linearGradient></defs>\n'
            '<rect width="1024" height="1024" fill="url(#bg)"/>\n')


def main():
    for name, v in VARIANTS.items():
        d = os.path.join(HERE, name)
        os.makedirs(d, exist_ok=True)
        part, b = part_svg(v)
        if v.get("simple"):
            # The string lies over the tag and ends in its hole, so it belongs to the tag's layer.
            part_body, tag_body = part, tag_svg(v) + string_svg(v, b)
            part_note, tag_note = "the part", "the parts tag, with the string from the bore to its hole"
        else:
            part_body, tag_body = part + string_svg(v, b), tag_svg(v) + string_loop_svg(v)
            part_note, tag_note = "the part, with the string leaving its bore", "the parts tag"
        files = {
            "background.svg": (background_svg(v), f"bomcad icon {name}: background, full canvas"),
            "part.svg": (part_body, f"bomcad icon {name}: {part_note}"),
            "tag.svg": (tag_body, f"bomcad icon {name}: {tag_note}"),
        }
        for fn, (body, comment) in files.items():
            with open(os.path.join(d, fn), "w") as f:
                f.write(svg(body, comment))


if __name__ == "__main__":
    main()

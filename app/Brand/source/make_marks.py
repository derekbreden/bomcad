#!/usr/bin/env python3
"""Write ../wordmark.svg and ../mark.svg, and the favicons.

The wordmark is built from geometry, not a font: every bowl is an elliptical
ring, every stem a rectangle, so b, o, c, a and d share one bowl and the name
reads as one engineered word. Run: python3 make_marks.py
"""
import os
import subprocess
import sys

sys.dont_write_bytecode = True  # keep source/ free of __pycache__
from make_layers import VARIANTS, part_geometry, tag_frame, to_canvas, pts, ellipse_path
from make_layers import HOLE_X, RING_R, R_CB

HERE = os.path.dirname(os.path.abspath(__file__))
BRAND = os.path.dirname(HERE)

INK = "#1F2629"          # wordmark on light; on dark use #F3F5F6
MARK = "#2F6DF0"         # the tag blue of the recommended variant

# Wordmark metrics, in font units (y down, baseline at BASE).
BASE = 800
XH = 520                 # x-height
ASC = 760                # ascender (b, d)
OVER = 10                # round letters overshoot the baseline and x-height
W = 88                   # vertical stroke
H = 74                   # horizontal stroke at the top and bottom of a bowl
RX = 258                 # bowl outer half-width


JOIN = 34                # how much a bowl or arch thins where it runs into a stem


def ring(cx, rx=RX, stem=0):
    """Bowl: outer and inner ellipse, filled even-odd.

    stem = -1 or +1 puts a stem on that side: the counter is widened into the
    stem by JOIN, so the bowl thins where it meets the stem instead of piling
    up a dark corner. The stem, drawn on top, hides the widened part.
    """
    ry = XH / 2 + OVER
    cy = BASE - XH / 2
    irx = rx - W + (JOIN / 2 if stem else 0)
    icx = cx + stem * JOIN / 2
    return (f'<path fill-rule="evenodd" d="{ellipse_path(cx, cy, rx, ry)} '
            f'{ellipse_path(icx, cy, irx, ry - H)}"/>')


def rect(x, top, w=W, bottom=BASE):
    return f'<rect x="{x:.1f}" y="{top:.1f}" width="{w:.1f}" height="{bottom - top:.1f}"/>'


def arch(x0, x1, spring):
    """Top half of a ring from x0 to x1 (outer edges), springing at y = spring."""
    rx = (x1 - x0) / 2
    cx = x0 + rx
    ry = spring - (BASE - XH - OVER)
    # The counter reaches JOIN into the left stem, so the arch thins as it leaves it.
    il, ir = x0 + W - JOIN, x1 - W
    irx, iry = (ir - il) / 2, ry - H
    return (f'<path d="M{x0:.1f},{spring:.1f} A{rx:.1f},{ry:.1f} 0 0,1 {x1:.1f},{spring:.1f} '
            f'L{ir:.1f},{spring:.1f} A{irx:.1f},{iry:.1f} 0 0,0 {il:.1f},{spring:.1f} Z"/>')


def c_shape(cx, rx):
    """Ring opened on the right, cut by a vertical line so both terminals end flat."""
    ry = XH / 2 + OVER
    cy = BASE - XH / 2
    irx, iry = rx - W, ry - H
    cut = cx + rx * 0.56            # where the opening starts; wide enough to stay open at 16 px
    def y_at(a, b, x):
        return b * (1 - ((x - cx) / a) ** 2) ** 0.5
    yo, yi = y_at(rx, ry, cut), y_at(irx, iry, cut)
    return (f'<path d="M{cut:.1f},{cy - yo:.1f} A{rx:.1f},{ry:.1f} 0 1,0 {cut:.1f},{cy + yo:.1f} '
            f'L{cut:.1f},{cy + yi:.1f} A{irx:.1f},{iry:.1f} 0 1,1 {cut:.1f},{cy - yi:.1f} Z"/>')


def wordmark():
    g = []
    x = 0.0
    side = 62                       # space between letters, optically: bowls tighter than stems
    # b: stem, then a bowl whose inner edge meets the stem's right edge.
    g.append(rect(x, BASE - ASC))
    g.append(ring(x + RX, stem=-1))
    x += 2 * RX + side
    # o
    g.append(ring(x + RX))
    x += 2 * RX + side
    # m: three stems and two arches, springing below the x-height.
    gap = 220                       # counter width of each arch
    spring = BASE - XH + 150
    g.append(rect(x, BASE - XH))
    # Stems start 4 units inside the arches so no hairline seam shows at the join.
    g.append(rect(x + W + gap, spring - 4))
    g.append(rect(x + 2 * (W + gap), spring - 4))
    g.append(arch(x, x + 2 * W + gap, spring))
    g.append(arch(x + W + gap, x + 3 * W + 2 * gap, spring))
    x += 3 * W + 2 * gap + side
    # c: a slightly narrower bowl.
    crx = RX - 14
    g.append(c_shape(x + crx, crx))
    x += 2 * crx * 0.95 + side    # the open side of c needs less room
    # a: single-storey, a narrower bowl than d's so the two are not one shape twice.
    arx = RX - 24
    g.append(ring(x + arx, arx, stem=1))
    g.append(rect(x + 2 * arx - W, BASE - XH))
    x += 2 * arx + side
    # d
    g.append(ring(x + RX, stem=1))
    g.append(rect(x + 2 * RX - W, BASE - ASC))
    x += 2 * RX
    pad = 20
    top = BASE - ASC - pad
    width, height = x + 2 * pad, ASC + OVER + 2 * pad
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{-pad} {top} {width:.0f} {height}" '
            f'width="{width / 10:.0f}" height="{height / 10:.0f}">\n'
            '<!-- bomcad wordmark: outlines, no font. Ink #1F2629 on light, #F3F5F6 on dark. -->\n'
            f'<title>bomcad</title>\n<g fill="{INK}">\n' + "\n".join(g) + "\n</g>\n</svg>\n")


def mark(color=MARK):
    """Part and tag in one colour; edges and holes are knocked out with a mask."""
    v = VARIANTS["b-slate-steel"]
    p = part_geometry()
    cut = 22                        # knockout width between faces, holds at 32 px
    faces = [p["left"], p["right"], p["riser"], p["top_lo"], p["top_hi"]]
    tag = [to_canvas(x, y, v) for x, y in tag_frame()]
    hole = to_canvas(HOLE_X, 0, v)
    m = ['<mask id="k" maskUnits="userSpaceOnUse" x="0" y="0" width="1024" height="1024">',
         '<rect width="1024" height="1024" fill="#000"/>']
    m += [f'<polygon points="{pts(f)}" fill="#fff"/>' for f in faces]
    # Face edges as knockouts: the riser and both top faces separate from the sides.
    for f in (p["top_hi"], p["top_lo"], p["riser"]):
        m.append(f'<polygon points="{pts(f)}" fill="none" stroke="#000" stroke-width="{cut}" stroke-linejoin="round"/>')
    k = v["r_bore"] / R_CB
    m.append(f'<path d="{ellipse_path(p["cx"], p["cy"], p["rx1"] * k, p["ry1"] * k)}" fill="#000"/>')
    # The tag stands clear of the part by a gap, then its hole is punched.
    m.append(f'<polygon points="{pts(tag)}" fill="#000" stroke="#000" stroke-width="{14 + 2 * cut}" stroke-linejoin="round"/>')
    m.append(f'<polygon points="{pts(tag)}" fill="#fff" stroke="#fff" stroke-width="14" stroke-linejoin="round"/>')
    m.append(f'<circle cx="{hole[0]:.1f}" cy="{hole[1]:.1f}" r="{RING_R * 0.62:.1f}" fill="#000"/>')
    m.append("</mask>")
    xs = [x for f in faces + [tag] for x, _ in f]
    ys = [y for f in faces + [tag] for _, y in f]
    pad = 24
    x0, y0, x1, y1 = min(xs) - pad, min(ys) - pad, max(xs) + pad, max(ys) + pad
    side = max(x1 - x0, y1 - y0)
    cx, cy = (x0 + x1) / 2, (y0 + y1) / 2
    vb = f"{cx - side / 2:.0f} {cy - side / 2:.0f} {side:.0f} {side:.0f}"
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{vb}" width="512" height="512">\n'
            '<!-- bomcad mark: the part and its tag in one colour. -->\n'
            f'<defs>{"".join(m)}</defs>\n'
            f'<rect x="0" y="0" width="1024" height="1024" fill="{color}" mask="url(#k)"/>\n</svg>\n')


def touch_icon():
    """180 px home-screen icon: full-bleed square, the system rounds it."""
    src = os.path.join(HERE, "b-slate-steel")
    body = ""
    for f in ("background.svg", "part.svg", "tag.svg"):
        t = open(os.path.join(src, f)).read()
        body += t[t.index(">", t.index("<svg")) + 1:t.rindex("</svg>")]
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">{body}</svg>'


def main():
    with open(os.path.join(BRAND, "wordmark.svg"), "w") as f:
        f.write(wordmark())
    with open(os.path.join(BRAND, "mark.svg"), "w") as f:
        f.write(mark())
    subprocess.run(["rsvg-convert", "-w", "32", "-h", "32", os.path.join(BRAND, "mark.svg"),
                    "-o", os.path.join(BRAND, "favicon-32.png")], check=True)
    tmp = os.path.join(BRAND, "previews", "touch-icon.svg")
    with open(tmp, "w") as f:
        f.write(touch_icon())
    subprocess.run(["rsvg-convert", "-w", "180", "-h", "180", tmp,
                    "-o", os.path.join(BRAND, "favicon-180.png")], check=True)
    os.remove(tmp)


if __name__ == "__main__":
    main()

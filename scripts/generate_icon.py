#!/usr/bin/env python3
"""
BOMCAD macOS App Icon Generator (Zero External Dependencies).

Generates a precision macOS squircle icon featuring a machined isometric CAD cube
framed by drafting caliper jaws and a warm-orange (#ff7a3c) measurement beam,
using an analytic signed-distance-field (SDF) renderer in pure Python + zlib.

Outputs all required macOS AppIcon.appiconset PNG sizes (16..1024px) plus
Assets.xcassets/Contents.json and AppIcon.appiconset/Contents.json.
"""

from __future__ import annotations

import json
import math
import struct
import time
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ASSETS_DIR = ROOT / "app" / "BOMCAD" / "Resources" / "Assets.xcassets"
ICONSET_DIR = ASSETS_DIR / "AppIcon.appiconset"

# macOS AppIcon.appiconset manifest slots
ICON_SLOTS = [
    ("16x16", "1x", 16, "icon_16x16.png"),
    ("16x16", "2x", 32, "icon_16x16@2x.png"),
    ("32x32", "1x", 32, "icon_32x32.png"),
    ("32x32", "2x", 64, "icon_32x32@2x.png"),
    ("128x128", "1x", 128, "icon_128x128.png"),
    ("128x128", "2x", 256, "icon_128x128@2x.png"),
    ("256x256", "1x", 256, "icon_256x256.png"),
    ("256x256", "2x", 512, "icon_256x256@2x.png"),
    ("512x512", "1x", 512, "icon_512x512.png"),
    ("512x512", "2x", 1024, "icon_512x512@2x.png"),
]


# ---------------------------------------------------------------------------
# Minimal PNG Writer (RGBA 8-bit, Paeth/Sub filtering + zlib)
# ---------------------------------------------------------------------------

def _png_chunk(tag: bytes, payload: bytes) -> bytes:
    crc = zlib.crc32(tag)
    crc = zlib.crc32(payload, crc) & 0xFFFFFFFF
    return struct.pack(">I", len(payload)) + tag + payload + struct.pack(">I", crc)


def write_png_rgba(path: Path, width: int, height: int, rgba: bytearray) -> None:
    stride = width * 4
    raw = bytearray((stride + 1) * height)
    dst = 0
    for y in range(height):
        raw[dst] = 0  # Filter type 0 (None)
        dst += 1
        src = y * stride
        raw[dst : dst + stride] = rgba[src : src + stride]
        dst += stride

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), level=9)
    png_bytes = (
        b"\x89PNG\r\n\x1a\n"
        + _png_chunk(b"IHDR", ihdr)
        + _png_chunk(b"IDAT", idat)
        + _png_chunk(b"IEND", b"")
    )
    path.write_bytes(png_bytes)


# ---------------------------------------------------------------------------
# SDF Geometry Primitives
# ---------------------------------------------------------------------------

def sd_squircle(x: float, y: float, r: float, p: float = 4.6) -> float:
    ax = abs(x) / r
    ay = abs(y) / r
    if ax < 1e-9 and ay < 1e-9:
        return -r
    ax_p = ax ** p
    ay_p = ay ** p
    s = ax_p + ay_p
    f = s ** (1.0 / p) - 1.0
    # Gradient normalization for exact Euclidean-like edge antialiasing
    gx = (ax ** (p - 1.0)) if ax > 1e-9 else 0.0
    gy = (ay ** (p - 1.0)) if ay > 1e-9 else 0.0
    g_norm = math.hypot(gx, gy) * (s ** (1.0 / p - 1.0))
    if g_norm < 1e-6:
        return f * r
    return (f * r) / g_norm


def sd_segment(px: float, py: float, ax: float, ay: float, bx: float, by: float) -> float:
    pax = px - ax
    pay = py - ay
    bax = bx - ax
    bay = by - ay
    denom = bax * bax + bay * bay
    h = (pax * bax + pay * bay) / denom
    if h < 0.0:
        h = 0.0
    elif h > 1.0:
        h = 1.0
    dx = pax - bax * h
    dy = pay - bay * h
    return math.hypot(dx, dy)


def sd_convex_poly(px: float, py: float, verts: tuple[tuple[float, float], ...]) -> float:
    """Exact signed distance to a CCW polygon (negative inside, positive outside)."""
    d2 = 1e9
    sign = 1.0
    n = len(verts)
    vx0, vy0 = verts[n - 1]
    for i in range(n):
        vx1, vy1 = verts[i]
        ex = vx0 - vx1
        ey = vy0 - vy1
        wx = px - vx1
        wy = py - vy1
        denom = ex * ex + ey * ey
        t = (wx * ex + wy * ey) / denom
        if t < 0.0:
            t = 0.0
        elif t > 1.0:
            t = 1.0
        bx = wx - ex * t
        by = wy - ey * t
        cand = bx * bx + by * by
        if cand < d2:
            d2 = cand
        # Winding crossing test
        c1 = py >= vy1
        c2 = py < vy0
        c3 = ex * wy > ey * wx
        if (c1 and c2 and c3) or ((not c1) and (not c2) and (not c3)):
            sign = -sign
        vx0, vy0 = vx1, vy1
    return sign * math.sqrt(d2)


def sd_rounded_box(px: float, py: float, cx: float, cy: float, hx: float, hy: float, r: float) -> float:
    qx = abs(px - cx) - (hx - r)
    qy = abs(py - cy) - (hy - r)
    ox = qx if qx > 0.0 else 0.0
    oy = qy if qy > 0.0 else 0.0
    outside = math.hypot(ox, oy)
    inside = min(max(qx, qy), 0.0)
    return outside + inside - r


def smoothstep(edge0: float, edge1: float, x: float) -> float:
    t = (x - edge0) / (edge1 - edge0)
    if t <= 0.0:
        return 0.0
    if t >= 1.0:
        return 1.0
    return t * t * (3.0 - 2.0 * t)


# ---------------------------------------------------------------------------
# Master 1024x1024 Studio Icon Renderer
# ---------------------------------------------------------------------------

def render_master(size: int = 1024) -> bytearray:
    buf = bytearray(size * size * 4)
    inv_half = 2.0 / size
    aa = 1.35 * inv_half  # crisp sub-pixel analytic AA band

    # macOS squircle parameters (authentic Apple continuous rounded-square silhouette)
    sq_r = 0.805
    sq_p = 5.55

    # Isometric CAD cube geometry (centered slightly upward to balance caliper beam)
    cy = 0.12
    cr = 0.375
    dx = cr * 0.8660254037844386
    dy = cr * 0.5

    v_c = (0.0, cy)
    v_t = (0.0, cy + cr)
    v_ur = (dx, cy + dy)
    v_lr = (dx, cy - dy)
    v_b = (0.0, cy - cr)
    v_ll = (-dx, cy - dy)
    v_ul = (-dx, cy + dy)

    # CCW face polygons for exact SDF shading
    face_top = (v_t, v_ul, v_c, v_ur)
    face_left = (v_ul, v_ll, v_b, v_c)
    face_right = (v_c, v_b, v_lr, v_ur)
    cube_hull = (v_t, v_ul, v_ll, v_b, v_lr, v_ur)

    # Wireframe edge segments
    outer_edges = (
        (v_t, v_ur),
        (v_ur, v_lr),
        (v_lr, v_b),
        (v_b, v_ll),
        (v_ll, v_ul),
        (v_ul, v_t),
    )
    inner_edges = (
        (v_ul, v_c),
        (v_ur, v_c),
        (v_c, v_b),
    )

    # Recessed bore on top face (isometric ellipse centered at (0, cy + cr * 0.5))
    bore_cx = 0.0
    bore_cy = cy + cr * 0.50
    bore_rx = cr * 0.35
    bore_ry = bore_rx * 0.577350269  # isometric Foreshortening (tan 30 deg)

    # Precision drafting caliper jaws gripping closely around the isometric cube
    # Inner vertical measuring faces sit tightly alongside the cube width (±dx = ±0.325)
    jaw_in = dx + 0.048       # 0.373
    jaw_mid = jaw_in + 0.088  # 0.461
    jaw_out = jaw_in + 0.142  # 0.515
    jaw_top = cy + dy + 0.068     # 0.376
    jaw_knee = cy - dy + 0.015    # -0.052
    jaw_bot = -0.525

    # Right caliper jaw (CCW) — chamfered knife-edge measuring tip facing inward toward cube
    jaw_right = (
        (jaw_in, jaw_top),
        (jaw_in, jaw_bot),
        (jaw_out, jaw_bot),
        (jaw_out, jaw_knee - 0.095),
        (jaw_mid, jaw_knee),
        (jaw_mid, jaw_top - 0.105),
    )
    # Left caliper jaw (CCW mirror)
    jaw_left = tuple((-x, y) for (x, y) in reversed(jaw_right))

    # Warm-orange measurement dimension bar spanning cleanly between the caliper jaws
    beam_y = -0.445
    beam_hx = jaw_in - 0.040
    beam_hy = 0.026
    arrow_x0 = jaw_in - 0.010
    arrow_x1 = jaw_in - 0.088
    arrow_hy = 0.060

    arrow_right = (
        (arrow_x0, beam_y),
        (arrow_x1, beam_y + arrow_hy),
        (arrow_x1, beam_y - arrow_hy),
    )
    arrow_left = (
        (-arrow_x0, beam_y),
        (-arrow_x1, beam_y - arrow_hy),
        (-arrow_x1, beam_y + arrow_hy),
    )

    # Caliper Vernier scale tick x-positions along the orange beam
    tick_specs = (
        (-0.21, 0.030, 0.0085),
        (-0.14, 0.022, 0.0075),
        (-0.07, 0.022, 0.0075),
        (0.00, 0.044, 0.0105),
        (0.07, 0.022, 0.0075),
        (0.14, 0.022, 0.0075),
        (0.21, 0.030, 0.0085),
    )

    # Precompute pixel x coordinates
    xs = [(x + 0.5) * inv_half - 1.0 for x in range(size)]
    idx = 0

    for py_i in range(size):
        # v goes +1 (top) down to -1 (bottom)
        v = 1.0 - (py_i + 0.5) * inv_half
        in_sq_y = abs(v) <= 0.90
        in_cube_y = (v <= 0.56) and (v >= -0.35)
        in_jaw_y = (v <= jaw_top + 0.06) and (v >= jaw_bot - 0.06)
        in_beam_y = (v <= beam_y + 0.09) and (v >= beam_y - 0.09)

        for u in xs:
            if not in_sq_y or abs(u) > 0.90:
                idx += 4
                continue

            # --- 1. Squircle & soft Dock drop shadow ---
            d_sq = sd_squircle(u, v, sq_r, sq_p)
            sq_cov = smoothstep(aa, -aa, d_sq)

            # Premultiplied RGBA accumulator (0..1 float)
            r = 0.0
            g = 0.0
            b = 0.0
            a = 0.0

            if sq_cov < 1.0:
                d_sh = sd_squircle(u, v + 0.032, sq_r * 0.992, sq_p)
                if d_sh < 0.095:
                    sh_t = smoothstep(0.095, -0.015, d_sh)
                    sh_a = 0.36 * sh_t * sh_t
                    a = sh_a

            if sq_cov > 0.0:
                # Charcoal-slate studio gradient (#26323a upper-left -> #141a1e lower-right)
                gx_t = (u + 0.805) / 1.61
                gy_t = (0.805 - v) / 1.61
                grad = 0.58 * gy_t + 0.42 * gx_t
                if grad < 0.0:
                    grad = 0.0
                elif grad > 1.0:
                    grad = 1.0

                # Subtle radial studio key light slightly upper-left
                rad_d = math.hypot(u + 0.22, v - 0.34)
                key = max(0.0, 1.0 - rad_d * 0.85)
                key_boost = key * key * 0.055

                bg_r = (0.148 * (1.0 - grad) + 0.074 * grad) + key_boost * 0.88
                bg_g = (0.192 * (1.0 - grad) + 0.098 * grad) + key_boost * 0.96
                bg_b = (0.222 * (1.0 - grad) + 0.114 * grad) + key_boost * 1.05

                # Ultra-subtle engineering blueprint grid inside squircle
                grid_pitch = 0.16
                g_ux = abs(((u + 0.8) % grid_pitch) - grid_pitch * 0.5)
                g_vy = abs(((v + 0.8) % grid_pitch) - grid_pitch * 0.5)
                g_dist = min(g_ux, g_vy)
                if g_dist < 0.0045:
                    g_a = 0.032 * smoothstep(0.0045, 0.001, g_dist) * smoothstep(-0.02, -0.14, d_sq)
                    bg_r += (0.85 - bg_r) * g_a
                    bg_g += (0.91 - bg_g) * g_a
                    bg_b += (0.94 - bg_b) * g_a

                # --- 2. Ground shadow beneath isometric CAD cube & calipers ---
                if in_cube_y and abs(u) <= 0.45:
                    d_csh = sd_convex_poly(u, v + 0.042, cube_hull)
                    if d_csh < 0.09:
                        sh = 0.42 * smoothstep(0.09, -0.025, d_csh)
                        bg_r *= 1.0 - sh
                        bg_g *= 1.0 - sh
                        bg_b *= 1.0 - sh

                # --- 3. Subtle horizontal datum contact ticks between cube & caliper jaws ---
                if abs(v - (cy + dy * 0.10)) < 0.024 and abs(u) >= dx - 0.005 and abs(u) <= jaw_in + 0.005:
                    d_w = sd_segment(abs(u), v, dx + 0.008, cy + dy * 0.10, jaw_in - 0.004, cy + dy * 0.10)
                    w_a = smoothstep(0.0075 + aa, 0.0075 - aa, d_w) * 0.72
                    if w_a > 0.0:
                        bg_r += (1.00 - bg_r) * w_a
                        bg_g += (0.478 - bg_g) * w_a
                        bg_b += (0.235 - bg_b) * w_a

                # --- 4. Isometric CAD Cube ---
                if in_cube_y and abs(u) <= 0.42:
                    d_hull = sd_convex_poly(u, v, cube_hull)
                    if d_hull < 0.035:
                        # Shaded faces
                        d_top = sd_convex_poly(u, v, face_top)
                        if d_top < aa:
                            cov = smoothstep(aa, -aa, d_top)
                            t = (v - cy) / cr
                            fr = 0.255 + 0.075 * t
                            fg = 0.312 + 0.082 * t
                            fb = 0.352 + 0.088 * t

                            # Machined recessed concentric bore on top face
                            ex = (u - bore_cx) / bore_rx
                            ey = (v - bore_cy) / bore_ry
                            er = math.hypot(ex, ey)
                            if er < 1.24:
                                # Outer chamfer ring
                                ring_d = abs(er - 1.0) * bore_ry
                                ring_a = smoothstep(0.011 + aa, 0.011 - aa, ring_d) * 0.72
                                # Inner recessed pocket
                                bore_cov = smoothstep(0.92 + aa / bore_ry, 0.92 - aa / bore_ry, er)
                                if bore_cov > 0.0:
                                    # Inner wall directional shading
                                    wall = 0.5 + 0.5 * (ey * 0.75 - ex * 0.5)
                                    br = 0.115 + 0.055 * wall
                                    bg2 = 0.148 + 0.068 * wall
                                    bb2 = 0.172 + 0.078 * wall
                                    fr = fr * (1.0 - bore_cov) + br * bore_cov
                                    fg = fg * (1.0 - bore_cov) + bg2 * bore_cov
                                    fb = fb * (1.0 - bore_cov) + bb2 * bore_cov
                                if ring_a > 0.0:
                                    fr += (0.914 - fr) * ring_a
                                    fg += (0.933 - fg) * ring_a
                                    fb += (0.941 - fb) * ring_a

                                # Warm-orange center datum point inside top bore
                                if er < 0.42:
                                    dot_d = math.hypot(u - bore_cx, (v - bore_cy) * 1.45) - 0.032
                                    dot_cov = smoothstep(aa, -aa, dot_d)
                                    if dot_cov > 0.0:
                                        fr = fr * (1.0 - dot_cov) + 1.00 * dot_cov
                                        fg = fg * (1.0 - dot_cov) + 0.478 * dot_cov
                                        fb = fb * (1.0 - dot_cov) + 0.235 * dot_cov

                            bg_r = bg_r * (1.0 - cov) + fr * cov
                            bg_g = bg_g * (1.0 - cov) + fg * cov
                            bg_b = bg_b * (1.0 - cov) + fb * cov

                        d_left = sd_convex_poly(u, v, face_left)
                        if d_left < aa:
                            cov = smoothstep(aa, -aa, d_left)
                            t = (v - (cy - cr)) / (cr * 1.5)
                            fr = 0.168 + 0.068 * t
                            fg = 0.212 + 0.078 * t
                            fb = 0.244 + 0.086 * t
                            bg_r = bg_r * (1.0 - cov) + fr * cov
                            bg_g = bg_g * (1.0 - cov) + fg * cov
                            bg_b = bg_b * (1.0 - cov) + fb * cov

                        d_right = sd_convex_poly(u, v, face_right)
                        if d_right < aa:
                            cov = smoothstep(aa, -aa, d_right)
                            t = (v - (cy - cr)) / (cr * 1.5)
                            fr = 0.112 + 0.044 * t
                            fg = 0.145 + 0.052 * t
                            fb = 0.170 + 0.058 * t
                            bg_r = bg_r * (1.0 - cov) + fr * cov
                            bg_g = bg_g * (1.0 - cov) + fg * cov
                            bg_b = bg_b * (1.0 - cov) + fb * cov

                        # Crisp warm-white (#e9eef0) CAD wireframe edges
                        d_out_e = 1e9
                        for (ea, eb) in outer_edges:
                            de = sd_segment(u, v, ea[0], ea[1], eb[0], eb[1])
                            if de < d_out_e:
                                d_out_e = de
                        d_in_e = 1e9
                        for (ea, eb) in inner_edges:
                            de = sd_segment(u, v, ea[0], ea[1], eb[0], eb[1])
                            if de < d_in_e:
                                d_in_e = de

                        edge_cov = smoothstep(0.0145 + aa, 0.0145 - aa, d_out_e)
                        in_cov = smoothstep(0.0115 + aa, 0.0115 - aa, d_in_e) * 0.88
                        ec = edge_cov if edge_cov > in_cov else in_cov
                        if ec > 0.0:
                            bg_r = bg_r * (1.0 - ec) + 0.914 * ec
                            bg_g = bg_g * (1.0 - ec) + 0.933 * ec
                            bg_b = bg_b * (1.0 - ec) + 0.941 * ec

                # --- 5. Precision Drafting Caliper Jaws (Left & Right) ---
                if in_jaw_y and abs(u) >= jaw_in - 0.04 and abs(u) <= jaw_out + 0.06:
                    d_j = (
                        sd_convex_poly(u, v, jaw_right)
                        if u >= 0.0
                        else sd_convex_poly(u, v, jaw_left)
                    )
                    # Subtle shadow behind caliper jaws
                    if d_j > 0.0 and d_j < 0.045:
                        jsh = 0.34 * smoothstep(0.045, 0.0, d_j)
                        bg_r *= 1.0 - jsh
                        bg_g *= 1.0 - jsh
                        bg_b *= 1.0 - jsh
                    if d_j < aa:
                        jcov = smoothstep(aa, -aa, d_j)
                        # Brushed machined warm-white aluminum gradient (#eef2f4 -> #bcc7ce)
                        jt = (v - jaw_bot) / (jaw_top - jaw_bot)
                        if jt < 0.0:
                            jt = 0.0
                        elif jt > 1.0:
                            jt = 1.0
                        jr = 0.77 + 0.16 * jt
                        jg = 0.81 + 0.14 * jt
                        jb = 0.84 + 0.12 * jt
                        # Crisp specular highlight along inner measuring edge + subtle machined bolt recess
                        edge_hi = smoothstep(0.022, 0.002, abs(abs(u) - jaw_in)) * 0.08
                        jr = min(1.0, jr + edge_hi)
                        jg = min(1.0, jg + edge_hi)
                        jb = min(1.0, jb + edge_hi)

                        bolt_cx = (jaw_in + jaw_out) * 0.5 + 0.006
                        bolt_cy = beam_y
                        bolt_d = math.hypot(abs(u) - bolt_cx, v - bolt_cy)
                        if bolt_d < 0.036:
                            b_in = smoothstep(0.022 + aa, 0.022 - aa, bolt_d)
                            jr = jr * (1.0 - b_in) + 0.15 * b_in
                            jg = jg * (1.0 - b_in) + 0.19 * b_in
                            jb = jb * (1.0 - b_in) + 0.22 * b_in

                        bg_r = bg_r * (1.0 - jcov) + jr * jcov
                        bg_g = bg_g * (1.0 - jcov) + jg * jcov
                        bg_b = bg_b * (1.0 - jcov) + jb * jcov

                # --- 6. Warm-Orange (#ff7a3c) Measurement Dimension Beam & Ticks ---
                if in_beam_y and abs(u) <= jaw_in + 0.02:
                    d_bar = sd_rounded_box(u, v, 0.0, beam_y, beam_hx, beam_hy, 0.012)
                    d_ar = sd_convex_poly(u, v, arrow_right)
                    d_al = sd_convex_poly(u, v, arrow_left)
                    d_dim = min(d_bar, d_ar, d_al)

                    # Vernier scale tick marks projecting upward from the dimension bar
                    for tx, th, tw in tick_specs:
                        dt = sd_rounded_box(u, v, tx, beam_y + beam_hy + th * 0.5 - 0.005, tw, th * 0.5, 0.003)
                        if dt < d_dim:
                            d_dim = dt

                    # Soft warm-orange ambient glow behind dimension bar
                    if d_dim > 0.0 and d_dim < 0.065:
                        glow = 0.16 * smoothstep(0.065, 0.0, d_dim)
                        bg_r += (1.00 - bg_r) * glow
                        bg_g += (0.478 - bg_g) * glow
                        bg_b += (0.235 - bg_b) * glow

                    if d_dim < aa:
                        ocov = smoothstep(aa, -aa, d_dim)
                        # Signature warm orange (#ff7a3c) with subtle top bevel highlight (#ff9661)
                        ot = (v - (beam_y - arrow_hy)) / (arrow_hy * 2.0)
                        if ot < 0.0:
                            ot = 0.0
                        elif ot > 1.0:
                            ot = 1.0
                        orr = 1.00
                        ogg = 0.455 + 0.095 * ot
                        obb = 0.210 + 0.075 * ot
                        bg_r = bg_r * (1.0 - ocov) + orr * ocov
                        bg_g = bg_g * (1.0 - ocov) + ogg * ocov
                        bg_b = bg_b * (1.0 - ocov) + obb * ocov

                # --- 7. Crisp macOS Squircle Hairline Rim & Top Specular ---
                if d_sq > -0.022:
                    rim_t = smoothstep(-0.018, -0.003, d_sq)
                    top_spec = smoothstep(-0.2, 0.80, v)
                    rim_alpha = rim_t * (0.085 + 0.135 * top_spec)
                    bg_r += (1.0 - bg_r) * rim_alpha
                    bg_g += (1.0 - bg_g) * rim_alpha
                    bg_b += (1.0 - bg_b) * rim_alpha

                # Composite squircle (src over shadow dst) in premultiplied RGBA
                inv_sq = 1.0 - sq_cov
                r = bg_r * sq_cov + r * inv_sq
                g = bg_g * sq_cov + g * inv_sq
                b = bg_b * sq_cov + b * inv_sq
                a = sq_cov + a * inv_sq

            # Un-premultiply and write sRGB bytes
            if a > 1e-5:
                inv_a = 255.0 / a
                ri = int(r * inv_a + 0.5)
                gi = int(g * inv_a + 0.5)
                bi = int(b * inv_a + 0.5)
                ai = int(a * 255.0 + 0.5)
                buf[idx] = 255 if ri > 255 else (0 if ri < 0 else ri)
                buf[idx + 1] = 255 if gi > 255 else (0 if gi < 0 else gi)
                buf[idx + 2] = 255 if bi > 255 else (0 if bi < 0 else bi)
                buf[idx + 3] = 255 if ai > 255 else (0 if ai < 0 else ai)
            idx += 4

    return buf


# ---------------------------------------------------------------------------
# Premultiplied-Alpha 2x2 Box Halving Downsampler
# ---------------------------------------------------------------------------

def downsample_half(src: bytearray, src_size: int) -> bytearray:
    dst_size = src_size // 2
    dst = bytearray(dst_size * dst_size * 4)
    row_stride = src_size * 4
    out_i = 0

    for y in range(dst_size):
        r0 = (y * 2) * row_stride
        r1 = r0 + row_stride
        for x in range(dst_size):
            c = x * 8
            p0 = r0 + c
            p1 = p0 + 4
            p2 = r1 + c
            p3 = p2 + 4

            a0 = src[p0 + 3]
            a1 = src[p1 + 3]
            a2 = src[p2 + 3]
            a3 = src[p3 + 3]
            a_sum = a0 + a1 + a2 + a3

            if a_sum > 0:
                r_sum = src[p0] * a0 + src[p1] * a1 + src[p2] * a2 + src[p3] * a3
                g_sum = src[p0 + 1] * a0 + src[p1 + 1] * a1 + src[p2 + 1] * a2 + src[p3 + 1] * a3
                b_sum = src[p0 + 2] * a0 + src[p1 + 2] * a1 + src[p2 + 2] * a2 + src[p3 + 2] * a3
                dst[out_i] = (r_sum + (a_sum >> 1)) // a_sum
                dst[out_i + 1] = (g_sum + (a_sum >> 1)) // a_sum
                dst[out_i + 2] = (b_sum + (a_sum >> 1)) // a_sum
                dst[out_i + 3] = (a_sum + 2) >> 2
            out_i += 4

    return dst


# ---------------------------------------------------------------------------
# Asset Catalog Writer
# ---------------------------------------------------------------------------

def write_asset_catalogs() -> None:
    ASSETS_DIR.mkdir(parents=True, exist_ok=True)
    ICONSET_DIR.mkdir(parents=True, exist_ok=True)

    root_contents = {
        "info": {"author": "xcode", "version": 1},
    }
    (ASSETS_DIR / "Contents.json").write_text(
        json.dumps(root_contents, indent=2) + "\n", encoding="utf-8"
    )

    images_json = []
    for size_label, scale, _px, filename in ICON_SLOTS:
        images_json.append(
            {
                "filename": filename,
                "idiom": "mac",
                "scale": scale,
                "size": size_label,
            }
        )

    appicon_contents = {
        "images": images_json,
        "info": {"author": "xcode", "version": 1},
    }
    (ICONSET_DIR / "Contents.json").write_text(
        json.dumps(appicon_contents, indent=2) + "\n", encoding="utf-8"
    )


def main() -> None:
    t0 = time.perf_counter()
    write_asset_catalogs()

    print("Rendering 1024x1024 master BOMCAD macOS icon (analytic SDF)...")
    mip: dict[int, bytearray] = {1024: render_master(1024)}

    cur_size = 1024
    while cur_size > 16:
        nxt = cur_size // 2
        mip[nxt] = downsample_half(mip[cur_size], cur_size)
        cur_size = nxt

    for _size_label, _scale, px, filename in ICON_SLOTS:
        out_path = ICONSET_DIR / filename
        write_png_rgba(out_path, px, px, mip[px])

    elapsed = time.perf_counter() - t0
    print(f"Generated {len(ICON_SLOTS)} AppIcon PNGs in {ICONSET_DIR} ({elapsed:.2f}s)")


if __name__ == "__main__":
    main()

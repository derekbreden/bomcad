"""The pump mount sample: a small assembly with a catalog, a print, fits, rules, a change and a guide.

The model dimensions are in millimetres. Python 3 writes three files next to this script:

  cad/pump-mount.mesh  the assembly as a flat scene file with six closed solids
  cad/bracket.stl      the bracket alone, binary STL
  docs/assembly.pdf    an exploded view and a one-page assembly guide

prints/bracket.gcode.3mf is a slice of cad/bracket.stl by Bambu Studio's command line (see the
README).

With --before PATH it writes instead the assembly as it was before the recorded change (a 3 mm
foot), as a flat scene file, for drawing the change's "before" picture.

World frame: millimetres, +Z up. The base plate's lower corner is the origin.
"""

import json
import math
import pathlib
import struct
import sys
import zlib

HERE = pathlib.Path(__file__).resolve().parent

# Base plate.
BASE_X, BASE_Y, BASE_T = 100.0, 60.0, 5.0
BASE_CORNER = 6.5
MOUNT_BORE, MOUNT_RECESS = 2.25, 4.0

# L-bracket: a foot on the plate and an upright, extruded along Y.
FOOT_X0, FOOT_X1 = 10.0, 50.0
FOOT_T = 4.0
FOOT_T_BEFORE = 3.0
UPRIGHT_T = 4.0
BRACKET_Y0, BRACKET_Y1 = 10.0, 50.0

# Pump spindle along +X, measured from the face that meets the upright.
PUMP_R = 15.0
PUMP_LEN = 45.0
PUMP_Y, PUMP_Z = 30.0, 32.0
PUMP_GAP = 0.20  # fixed fit: 0.05 to 0.30

# Screws: two heads on the foot.
SCREW_HEAD_R, SCREW_HEAD_H = 4.0, 3.0
SCREW_XY = [(20.0, 20.0), (20.0, 40.0)]

# Cover: a plate over the pump, resting on the top of the upright.
COVER_X1 = 97.0
COVER_Y0, COVER_Y1 = 13.0, 47.0
COVER_GAP = 1.50  # clear fit: 0.5 and up
COVER_T = 2.0
UPRIGHT_TOP = PUMP_Z + PUMP_R + COVER_GAP
COVER_X0 = FOOT_X1 - UPRIGHT_T

SLOTS, SLOT_R, SLOT_PITCH, SLOT_LENGTH = 7, 1.25, 5.0, 21.0

SEGMENTS = 48  # Divisible by four for the plate corners and six for the socket heads.

# sRGB finishes. A turned component can have several finishes on one continuous surface.
SILVER = 0xB7BEC2
STEEL = 0x939FA4
GRAPHITE = 0x38434B
SEAL = 0x16202A
BRONZE = 0xB76332
MARINE = 0x007C79


class Body:
    """A single part made from oriented rings, welded on the scene's 0.1 µm lattice."""

    def __init__(self, finish, vertices=(), triangles=()):
        self.finish = finish
        self.vertices = list(vertices)
        self.tris = list(triangles)
        self.colors = [finish] * len(self.tris)
        self.lookup = {xyz: i for i, xyz in enumerate(self.vertices)}

    def vertex(self, xyz):
        p = tuple(round(c, 4) for c in xyz)
        if p not in self.lookup:
            self.lookup[p] = len(self.vertices)
            self.vertices.append(p)
        return self.lookup[p]

    def bridge(self, ring0, ring1, color=None):
        """Join corresponding edges. Repeated vertices close a fan or a sharp corner."""
        assert len(ring0) == len(ring1)
        a = [self.vertex(p) for p in ring0]
        b = [self.vertex(p) for p in ring1]
        for i in range(len(a)):
            for tri in [(a[i - 1], a[i], b[i]), (a[i - 1], b[i], b[i - 1])]:
                if len(set(tri)) == 3:
                    self.tris.append(tri)
                    self.colors.append(self.finish if color is None else color)


def round_rect(x0, x1, y0, y1, r, corners=(True, True, True, True)):
    """Four quarter arcs, counterclockwise from the top right. A width of 2r makes a slot."""
    points = []
    for i, (x, y, dx, dy) in enumerate([(x1, y1, -1, -1), (x0, y1, 1, -1), (x0, y0, 1, 1), (x1, y0, -1, 1)]):
        radius = r if corners[i] else 0
        for k in range(SEGMENTS // 4 + 1):
            angle = math.pi * i / 2 + math.tau * k / SEGMENTS
            points.append((x + radius * (dx + math.cos(angle)), y + radius * (dy + math.sin(angle))))
    return points


def plate(x0, x1, y0, y1, z, thickness, radius, bevel, finish, cuts, rows):
    """Tile the two planar faces around the holes. Only the outside perimeter gets a bevel."""
    body = Body(finish)
    low, high = z, z + thickness
    boundary = {}

    def at_z(loop, h):
        return [(x, y, h) for x, y in loop]

    def outline(left, right, bottom, top, offset):
        west, east = left == x0, right == x1
        south, north = bottom == y0, top == y1
        return round_rect(
            left + west * offset,
            right - east * offset,
            bottom + south * offset,
            top - north * offset,
            radius - offset,
            (east and north, west and north, west and south, east and south),
        )

    xs = [x0, *cuts, x1]
    for bottom, top, holes in rows:
        for left, right, (x, y, steps) in zip(xs, xs[1:], holes):
            inset = outline(left, right, bottom, top, bevel)
            rim = outline(left, right, bottom, top, 0)
            for i in range(len(rim)):
                p, q = rim[i - 1], rim[i]
                if p == q:
                    continue
                if (q, p) in boundary:
                    del boundary[q, p]
                else:
                    boundary[p, q] = inset[i - 1]
            loop = at_z(inset, high)
            # Each step is a distance down from the top, radius, and distance between end centres.
            for depth, r, length in steps:
                opening = at_z(round_rect(x - r, x + r, y - length / 2 - r, y + length / 2 + r, r), high - depth)
                body.bridge(loop, opening)
                loop = opening
            body.bridge(loop, at_z(inset, low))

    # Edges left unpaired by adjacent tiles constitute one counterclockwise outline.
    edges = {p: (q, u) for (p, q), u in boundary.items()}
    rim, inset = [], []
    p = next(iter(edges))
    while edges:
        rim.append(p)
        p, u = edges.pop(p)
        inset.append(u)
    body.bridge(at_z(inset, low), at_z(rim, low + bevel))
    body.bridge(at_z(rim, low + bevel), at_z(rim, high - bevel))
    body.bridge(at_z(rim, high - bevel), at_z(inset, high))
    return body


def base_plate():
    r = BASE_CORNER
    bore = [
        (0, MOUNT_RECESS + 0.3, 0),
        (0.3, MOUNT_RECESS, 0),
        (2.5, MOUNT_RECESS, 0),
        (2.5, MOUNT_BORE, 0),
        (BASE_T, MOUNT_BORE, 0),
    ]
    rows = [
        (bottom, top, [(r, y, bore), (BASE_X - r, y, bore)])
        for bottom, top, y in [(0, BASE_Y / 2, r), (BASE_Y / 2, BASE_Y, BASE_Y - r)]
    ]
    return plate(0, BASE_X, 0, BASE_Y, 0, BASE_T, r, 0.55, SILVER, [BASE_X / 2], rows)


def cover_plate():
    pitch = SLOT_PITCH
    xs = [(FOOT_X1 + COVER_X1) / 2 + (k - (SLOTS - 1) / 2) * pitch for k in range(SLOTS)]
    straight = SLOT_LENGTH - 2 * SLOT_R
    slot = [(0, SLOT_R, straight), (COVER_T, SLOT_R, straight)]
    openings = [(x, (COVER_Y0 + COVER_Y1) / 2, slot) for x in xs]
    return plate(
        COVER_X0,
        COVER_X1,
        COVER_Y0,
        COVER_Y1,
        UPRIGHT_TOP,
        COVER_T,
        3,
        0.22,
        BRONZE,
        [x - pitch / 2 for x in xs[1:]],
        [(COVER_Y0, COVER_Y1, openings)],
    )


def turn(body, axis, center, profile, start=None, segments=SEGMENTS, phase=0):
    """Follow a lathe profile of (axial position, radius, finish) about X or Z."""
    loop = start
    for depth, r, color in profile:
        ring = []
        for k in range(segments):
            angle = phase + math.tau * k / segments
            u, v = center[0] + r * math.cos(angle), center[1] + r * math.sin(angle)
            ring.append((depth, u, v) if axis == "x" else (u, v, depth))
        if loop:
            body.bridge(loop, ring, color)
        loop = ring
    return loop


def socket(body, axis, center, plane, across, depth, outer, color):
    """A hexagonal key recess, with a short lead-in chamfer."""
    n = len(outer) // 6

    def hexagon(h, width):
        radius = width / math.sqrt(3)
        corners = [
            (center[0] + radius * math.cos(i * math.pi / 3), center[1] + radius * math.sin(i * math.pi / 3))
            for i in range(6)
        ]
        ring = []
        for i in range(6):
            for k in range(n):
                u, v = [a + k * (b - a) / n for a, b in zip(corners[i], corners[(i + 1) % 6])]
                ring.append((h, u, v) if axis == "x" else (u, v, h))
        return ring

    lead = across * 0.05
    lip = hexagon(plane, across + 2 * lead)
    inside = hexagon(plane - lead, across)
    bottom = hexagon(plane - depth, across)
    body.bridge(outer, lip, color)
    body.bridge(lip, inside, STEEL)
    body.bridge(inside, bottom, GRAPHITE)
    body.bridge(bottom, hexagon(plane - depth, 0), SEAL)


def screw(center, z):
    r, h = SCREW_HEAD_R, SCREW_HEAD_H
    body = Body(STEEL)
    top = turn(
        body,
        "z",
        center,
        [
            (z, 0, STEEL),
            (z, r - 0.2, STEEL),
            (z + 0.2, r, STEEL),
            (z + h - 0.35, r, STEEL),
            (z + h, r - 0.35, SILVER),
        ],
    )
    socket(body, "z", center, z + h, 3, 1.7, top, STEEL)
    return body


def pump(x0):
    body = Body(GRAPHITE)
    c = PUMP_Y, PUMP_Z
    r, end = PUMP_R, x0 + PUMP_LEN
    # Retain the full cylinder's subdivision pitch on the flange where fit is sampled.
    rim = x0 + PUMP_LEN / 16
    face = end - 5
    flange = turn(
        body,
        "x",
        c,
        [
            (x0, 0, STEEL),
            (x0, r, STEEL),
            (rim, r, STEEL),
            (rim + 0.5, r - 0.5, SILVER),
            (rim + 0.5, r - 1, STEEL),
            (rim + 1.4, r - 1, SEAL),
            (rim + 1.4, r - 0.6, GRAPHITE),
            (rim + 2, r, GRAPHITE),
            (end - 17, r, GRAPHITE),
            (end - 16.5, r - 0.5, GRAPHITE),
            (end - 16.5, r - 1, GRAPHITE),
            (end - 15.9, r - 1, SEAL),
            (end - 15.9, r, BRONZE),
            (end - 14.5, r, BRONZE),
            (end - 14.5, r - 0.6, SEAL),
            (end - 13.7, r - 0.6, SEAL),
            (end - 13.7, r, STEEL),
            (face - 0.9, r, STEEL),
            (face, r - 0.9, SILVER),
            (face, r - 1.6, SILVER),
        ],
    )
    hub = turn(body, "x", c, [(face, 7, STEEL)])
    # Six captive socket heads on the annular end face.
    arc = SEGMENTS // 6
    count = 2 * (arc + 1)
    for k in range(6):
        angles = [(k * arc + i) % SEGMENTS for i in range(arc + 1)]
        sector = [flange[i] for i in angles] + [hub[i] for i in reversed(angles)]
        angle = math.pi * (k + 0.5) / 3
        xy = c[0] + 10.2 * math.cos(angle), c[1] + 10.2 * math.sin(angle)
        phase = angle - math.pi * arc / count
        head = turn(
            body,
            "x",
            xy,
            [
                (face, 1.95, SILVER),
                (face - 0.2, 1.75, STEEL),
                (face - 0.2, 1.5, SEAL),
                (face + 0.2, 1.5, GRAPHITE),
                (face + 0.4, 1.3, STEEL),
            ],
            sector,
            count,
            phase,
        )
        # Rotate the circular rim to match the hexagon's starting vertex.
        shift = round(-phase * count / math.tau)
        socket(body, "x", xy, face + 0.4, 1.5, 0.8, head[shift:] + head[:shift], GRAPHITE)
    turn(
        body,
        "x",
        c,
        [
            (face, 6.3, GRAPHITE),
            (face + 0.9, 6.3, GRAPHITE),
            (face + 1.3, 5.9, STEEL),
            (face + 1.3, 4.7, SEAL),
            (face + 1.8, 4.7, BRONZE),
            (face + 2.3, 4.2, BRONZE),
            (end - 0.4, 4.2, BRONZE),
            (end, 3.8, BRONZE),
            (end, 2.7, BRONZE),
            (end - 0.3, 2.4, STEEL),
            (face - 3, 2.4, GRAPHITE),
            (face - 3, 0, SEAL),
        ],
        hub,
    )
    return body


def ear_clip(poly):
    """Triangles of a simple counter-clockwise polygon, as index triples."""
    idx = list(range(len(poly)))
    tris = []

    def cross(o, a, b):
        return (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])

    while len(idx) > 3:
        for k in range(len(idx)):
            i, j, l = idx[k - 1], idx[k], idx[(k + 1) % len(idx)]
            a, b, c = poly[i], poly[j], poly[l]
            if cross(a, b, c) <= 0:
                continue
            if any(
                m not in (i, j, l)
                and cross(a, b, poly[m]) >= 0
                and cross(b, c, poly[m]) >= 0
                and cross(c, a, poly[m]) >= 0
                for m in idx
            ):
                continue
            tris.append((i, j, l))
            idx.pop(k)
            break
        else:
            raise ValueError("not a simple counter-clockwise polygon")
    tris.append(tuple(idx))
    return tris


def prism_xz(poly, y0, y1):
    """A polygon in the XZ plane (counter-clockwise, x right, z up) extruded from y0 to y1."""
    n = len(poly)
    v = [(x, y0, z) for x, z in poly] + [(x, y1, z) for x, z in poly]
    tris = ear_clip(poly)
    out = tris + [(c + n, b + n, a + n) for a, b, c in tris]
    for i in range(n):
        j = (i + 1) % n
        out += [(i, i + n, j + n), (i, j + n, j)]
    return v, out


def signed_volume(v, tris):
    total = 0.0
    for a, b, c in tris:
        (ax, ay, az), (bx, by, bz), (cx, cy, cz) = v[a], v[b], v[c]
        total += ax * (by * cz - bz * cy) - ay * (bx * cz - bz * cx) + az * (bx * cy - by * cx)
    return total / 6.0


def solids(foot_t):
    foot_top = BASE_T + foot_t
    bracket = [
        (FOOT_X0, BASE_T),
        (FOOT_X1, BASE_T),
        (FOOT_X1, UPRIGHT_TOP),
        (FOOT_X1 - UPRIGHT_T, UPRIGHT_TOP),
        (FOOT_X1 - UPRIGHT_T, foot_top),
        (FOOT_X0, foot_top),
    ]
    parts = {
        "base": base_plate(),
        "bracket": Body(MARINE, *prism_xz(bracket, BRACKET_Y0, BRACKET_Y1)),
        "pump": pump(FOOT_X1 + PUMP_GAP),
        **{f"screw-{i}": screw(center, foot_top) for i, center in enumerate(SCREW_XY, 1)},
        "cover": cover_plate(),
    }
    for name, body in parts.items():
        if signed_volume(body.vertices, body.tris) <= 0:
            raise SystemExit(f"{name} is not wound outward")
        edges = [(tri[i - 1], tri[i]) for tri in body.tris for i in range(3)]
        directed = set(edges)
        if len(directed) != len(edges) or directed != {(b, a) for a, b in edges}:
            raise SystemExit(f"{name} is not a closed solid")
    return parts


def unit(v):
    length = math.sqrt(sum(c * c for c in v))
    return tuple(c / length for c in v)


def face_normal(p, q, r):
    u = [t - s for s, t in zip(p, q)]
    w = [t - s for s, t in zip(p, r)]
    return unit((u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]))


def f32(x):
    """`x` as the nearest single-precision value."""
    return struct.unpack("<f", struct.pack("<f", x))[0]


def shortest_f32(x):
    """The shortest decimal that reads back as the single-precision value `x`."""
    for digits in range(1, 18):
        text = f"{x:.{digits}g}"
        if f32(float(text)) == x:
            return float(text)
    return x


def srgb_to_linear(c):
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def write_mesh(path, parts):
    """The flat scene file (version 3, as bomcad reads and writes it): a little-endian u32 header
    length, a JSON header naming each solid's colour (linear) and where its arrays lie, then the
    arrays of f32 positions, normals, optional linear RGB and u32 indices. Millimetres, +Z up."""
    rows, blob = [], bytearray()

    def push(fmt, values):
        at = len(blob) // 4
        for v in values:
            blob.extend(struct.pack(fmt, v))
        return [at * 4, len(blob) // 4 - at]

    def rgb(hex_color):
        return [srgb_to_linear(((hex_color >> shift) & 255) / 255) for shift in [16, 8, 0]]

    crease = math.cos(math.pi / 6)
    for name, part in parts.items():
        # Keep planar edges sharp, sharing normals only across the facets of a curve.
        faces = []
        adjacent = [[] for _ in part.vertices]
        for a, b, c in part.tris:
            p, q, r = part.vertices[a], part.vertices[b], part.vertices[c]
            normal = face_normal(p, q, r)
            faces.append(normal)
            for i in (a, b, c):
                if normal not in adjacent[i]:
                    adjacent[i].append(normal)
        local, positions, normals, indices, colors = {}, [], [], [], []
        for tri, normal, finish in zip(part.tris, faces, part.colors):
            for i in tri:
                smooth = [n for n in adjacent[i] if sum(a * b for a, b in zip(n, normal)) > crease]
                key = i, tuple(smooth), finish
                if key not in local:
                    local[key] = len(positions)
                    positions.append(part.vertices[i])
                    normals.append(unit([sum(axis) for axis in zip(*smooth)]))
                    colors.append(rgb(finish))
                indices.append(local[key])
        pos = push("<f", [c for p in positions for c in p])
        nrm = push("<f", [c for n in normals for c in n])
        idx = push("<I", indices)
        row = {"fac": [len(blob), 0], "idx": idx, "name": name, "nrm": nrm, "pos": pos}
        if len(set(part.colors)) == 1:
            row["color"] = [shortest_f32(f32(c)) for c in rgb(part.finish)]
        else:
            row["col"] = push("<f", [c for color in colors for c in color])
        rows.append(row)
    head = json.dumps({"meshes": rows, "v": 3}, separators=(",", ":")).encode()
    head += b" " * (-len(head) % 4)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(struct.pack("<I", len(head)) + head + bytes(blob))


def write_stl(path, v, tris):
    out = bytearray(b"pump mount bracket, millimetres, +Z up".ljust(80, b" "))
    out += struct.pack("<I", len(tris))
    for a, b, c in tris:
        pa, pb, pc = v[a], v[b], v[c]
        out += struct.pack("<3f", *face_normal(pa, pb, pc))
        for p in (pa, pb, pc):
            out += struct.pack("<3f", *p)
        out += b"\0\0"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(bytes(out))


def pdf_text(s):
    return s.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")


def write_pdf(path, parts):
    """A5 assembly guide with an exploded axonometric view of the current model."""

    ink, slate, teal = "0.09 0.16 0.19", "0.29 0.37 0.39", "0 0.43 0.41"
    ops = []

    def text(x, y, s, size=10, font="Helvetica", color=ink):
        ops.append(f"BT {color} rg /{font} {size} Tf {x} {y} Td ({pdf_text(s)}) Tj ET")

    def rule(y):
        ops.append(f".80 .84 .85 RG .5 w 28 {y} m 392 {y} l S")

    def project(x, y, z):
        # Orthographic camera above the pump end looking back at the upright.
        return 63 + 1.72 * x + 1.03 * y, 323 - 0.47 * x + 0.78 * y + 1.79 * z

    def point(p):
        x, y = project(*p)
        return f"{x:.2f} {y:.2f}"

    def draw(body, dx, dz, axis=2):
        faces = []
        for tri, finish in zip(body.tris, body.colors):
            points = [(body.vertices[i][0] + dx, body.vertices[i][1], body.vertices[i][2] + dz) for i in tri]
            n = face_normal(*points)
            if n[0] * 0.47 - n[1] * 0.78 + n[2] * 0.46 <= 0:
                continue
            depth = sum(p[axis] for p in points)
            light = 0.75 + 0.36 * n[2] - 0.18 * n[1] - 0.18 * n[0]
            rgb = " ".join(f"{light * ((finish >> shift) & 255) / 255:.3f}" for shift in [16, 8, 0])
            a, b, c = map(point, points)
            faces.append((depth, f"{rgb} rg {rgb} RG {a} m {b} l {c} l h B"))
        ops.extend(command for _, command in sorted(faces))

    text(28, 550, "Assembling the pump mount", 20, "Bold")
    text(345, 552, "PM-0001", 10, "Code", teal)
    rule(532)
    ops.append("1 j .40 w")
    draw(parts["base"], 0, 0)
    draw(parts["bracket"], 0, 12)
    ops.append(f"q {slate} RG .5 w [2 2] 0 d")
    for x, y in SCREW_XY:
        ops.append(f"{point((x, y, BASE_T + FOOT_T + 12))} m {point((x, y, BASE_T + FOOT_T + 25))} l S")
    ops.append(f"{point((FOOT_X1, PUMP_Y, PUMP_Z + 12))} m {point((FOOT_X1 + 29, PUMP_Y, PUMP_Z + 12))} l S Q")
    draw(parts["screw-1"], 0, 25)
    draw(parts["screw-2"], 0, 25)
    draw(parts["pump"], 29, 12, axis=0)
    ops.append(f"q {slate} RG .5 w [2 2] 0 d")
    center = (COVER_X0 + FOOT_X1) / 2
    for y in (COVER_Y0 + 3, COVER_Y1 - 3):
        ops.append(f"{point((center, y, UPRIGHT_TOP + 12))} m {point((center, y, UPRIGHT_TOP + 40))} l S")
    ops.append("Q")
    draw(parts["cover"], 0, 40)

    sx, sy = SCREW_XY[0]
    for label, x, y, a, b, anchor in [
        ("Cover", 28, 479, 63, 119, (COVER_X0 + 5, 24, UPRIGHT_TOP + COVER_T + 40)),
        ("Bracket", 28, 432, 69, 125, (COVER_X0 + 1, BRACKET_Y0 + 2, UPRIGHT_TOP + 8)),
        ("M4 × 10", 28, 377, 72, 89, (sx - 3, sy - 1, BASE_T + FOOT_T + 27)),
        ("Base plate", 28, 293, 83, 104, (25, 7, BASE_T)),
        ("Pump", 365, 409, 358, 335, (FOOT_X1 + PUMP_GAP + PUMP_LEN + 17, PUMP_Y, PUMP_Z + 23)),
    ]:
        text(x, y, label, 9.5, "Bold", slate)
        px, py = project(*anchor)
        ops.append(f"{slate} RG .6 w {a} {y + 3} m {b} {y + 3} l {px:.2f} {py:.2f} l S")
        ops.append(f"{ink} rg {px - 1.3:.2f} {py - 1.3:.2f} 2.6 2.6 re f")

    steps = [
        (
            "Base plate",
            "PM-0002",
            "Face the long edge toward you. The four mounting",
            "holes have a wider opening on top.",
        ),
        (
            "Bracket",
            "PM-0003",
            "Place the foot 10 mm from the left and front edges",
            "of the plate, with the upright on the right.",
        ),
        (
            "Socket screws",
            "PM-0005",
            "Use the drill jig (PM-0007) to locate the holes.",
            "Fix the foot with both M4 × 10 screws.",
        ),
        (
            "Pump",
            "PM-0004",
            f"Shim the pump {PUMP_GAP:.2f} mm from the upright and bolt",
            "it in place with the port facing right.",
        ),
        ("Cover", "PM-0006", "Centre the slotted cover over the pump. Rest its", "wide lip on the upright."),
        (
            "Check the fit",
            "",
            "Allow 0.05 to 0.30 mm behind the pump and check",
            f"for a {COVER_GAP:.2f} mm gap under the cover.",
        ),
    ]
    for i, (label, part, first, second) in enumerate(steps):
        y = 252 - 38 * i
        rule(y)
        text(28, y - 18, str(i + 1), 13, "Bold", teal)
        text(48, y - 15, label, 10, "Bold")
        text(48, y - 28, part, 9, "Code", slate)
        text(152, y - 15, first)
        text(152, y - 28, second)

    content = zlib.compress("\n".join(ops).encode("cp1252"))
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        (
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 420 595] /Resources << /Font << "
            b"/Helvetica 4 0 R /Bold 5 0 R /Code 6 0 R >> >> /Contents 7 0 R >>"
        ),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>",
        b"<< /Filter /FlateDecode /Length "
        + str(len(content)).encode()
        + b" >>\nstream\n"
        + content
        + b"\nendstream",
    ]
    out = bytearray(b"%PDF-1.4\n")
    offsets = []
    for i, body in enumerate(objects, 1):
        offsets.append(len(out))
        out += f"{i} 0 obj\n".encode() + body + b"\nendobj\n"
    xref = len(out)
    out += f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n".encode()
    for o in offsets:
        out += f"{o:010d} 00000 n \n".encode()
    out += f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(bytes(out))


def main():
    if len(sys.argv) == 3 and sys.argv[1] == "--before":
        write_mesh(pathlib.Path(sys.argv[2]), solids(FOOT_T_BEFORE))
        return
    parts = solids(FOOT_T)
    write_mesh(HERE / "cad" / "pump-mount.mesh", parts)
    bracket = parts["bracket"]
    write_stl(HERE / "cad" / "bracket.stl", bracket.vertices, bracket.tris)
    write_pdf(HERE / "docs" / "assembly.pdf", parts)


if __name__ == "__main__":
    main()

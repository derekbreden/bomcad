"""The pump mount sample: a small assembly with a catalog, a print, fits, rules, a change and a guide.

Every number below is a named constant. The script needs only Python 3 and writes, next to itself:

  cad/pump-mount.mesh  the assembly as a flat scene file, one coloured solid per part
  cad/bracket.stl      the bracket alone, binary STL
  docs/assembly.pdf    a one-page assembly guide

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

HERE = pathlib.Path(__file__).resolve().parent

# Base plate.
BASE_X, BASE_Y, BASE_T = 100.0, 60.0, 5.0

# L-bracket: a foot on the plate and an upright, extruded along Y.
FOOT_X0, FOOT_X1 = 10.0, 50.0
FOOT_T = 4.0
FOOT_T_BEFORE = 3.0
UPRIGHT_T = 4.0
BRACKET_Y0, BRACKET_Y1 = 10.0, 50.0

# Pump: a cylinder along +X, bolted to the upright's outer face with a designed gap.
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

SEGMENTS = 48

COLORS = {
    "base": (0.55, 0.57, 0.60),
    "bracket": (0.10, 0.30, 0.70),
    "pump": (0.15, 0.15, 0.17),
    "screw-1": (0.75, 0.75, 0.72),
    "screw-2": (0.75, 0.75, 0.72),
    "cover": (0.80, 0.45, 0.10),
}


def box(x0, x1, y0, y1, z0, z1):
    v = [(x, y, z) for z in (z0, z1) for y in (y0, y1) for x in (x0, x1)]
    quads = [(0, 2, 3, 1), (4, 5, 7, 6), (0, 1, 5, 4), (2, 6, 7, 3), (0, 4, 6, 2), (1, 3, 7, 5)]
    return v, [t for q in quads for t in ((q[0], q[1], q[2]), (q[0], q[2], q[3]))]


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
            if any(m not in (i, j, l) and cross(a, b, poly[m]) >= 0 and cross(b, c, poly[m]) >= 0 and cross(c, a, poly[m]) >= 0 for m in idx):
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
    tris = [t for t in ear_clip(poly)]
    out = [t for t in tris] + [(c + n, b + n, a + n) for a, b, c in tris]
    for i in range(n):
        j = (i + 1) % n
        out += [(i, i + n, j + n), (i, j + n, j)]
    return v, out


def cylinder(axis, center, radius, a0, a1):
    """A closed cylinder along axis 'x' or 'z', from a0 to a1, about center (the other two coordinates)."""
    ring = [(radius * math.cos(2 * math.pi * k / SEGMENTS), radius * math.sin(2 * math.pi * k / SEGMENTS)) for k in range(SEGMENTS)]

    def at(a, u, w):
        if axis == "z":
            return (center[0] + u, center[1] + w, a)
        return (a, center[0] + u, center[1] + w)

    v = [at(a0, u, w) for u, w in ring] + [at(a1, u, w) for u, w in ring] + [at(a0, 0, 0), at(a1, 0, 0)]
    n = SEGMENTS
    lo, hi = 2 * n, 2 * n + 1
    tris = []
    for i in range(n):
        j = (i + 1) % n
        tris += [(i, j, j + n), (i, j + n, i + n), (lo, j, i), (hi, i + n, j + n)]
    return v, tris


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
    pump_x0 = FOOT_X1 + PUMP_GAP
    cover_z0 = PUMP_Z + PUMP_R + COVER_GAP
    out = {
        "base": box(0, BASE_X, 0, BASE_Y, 0, BASE_T),
        "bracket": prism_xz(bracket, BRACKET_Y0, BRACKET_Y1),
        "pump": cylinder("x", (PUMP_Y, PUMP_Z), PUMP_R, pump_x0, pump_x0 + PUMP_LEN),
        "cover": box(COVER_X0, COVER_X1, COVER_Y0, COVER_Y1, cover_z0, cover_z0 + COVER_T),
    }
    for k, (x, y) in enumerate(SCREW_XY, 1):
        out[f"screw-{k}"] = cylinder("z", (x, y), SCREW_HEAD_R, foot_top, foot_top + SCREW_HEAD_H)
    order = ["base", "bracket", "pump", "screw-1", "screw-2", "cover"]
    for name in order:
        v, t = out[name]
        if signed_volume(v, t) <= 0:
            raise SystemExit(f"{name} is not wound outward")
    return [(name, out[name]) for name in order]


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
    arrays of f32 positions, area-weighted normals and u32 indices. Millimetres, +Z up."""
    rows, blob = [], bytearray()

    def push(fmt, values):
        at = len(blob) // 4
        for v in values:
            blob.extend(struct.pack(fmt, v))
        return [at * 4, len(blob) // 4 - at]

    for name, (v, tris) in parts:
        # Each vertex once, in the order the triangles first use it.
        local, positions, indices = {}, [], []
        for tri in tris:
            for i in tri:
                if i not in local:
                    local[i] = len(positions)
                    positions.append(tuple(f32(float(f"{c:.4f}")) for c in v[i]))
                indices.append(local[i])
        sums = [[0.0, 0.0, 0.0] for _ in positions]
        for k in range(0, len(indices), 3):
            a, b, c = (positions[indices[k + j]] for j in range(3))
            u = [b[i] - a[i] for i in range(3)]
            w = [c[i] - a[i] for i in range(3)]
            n = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]]
            for j in range(3):
                s = sums[indices[k + j]]
                for i in range(3):
                    s[i] += n[i]
        normals = []
        for n in sums:
            length = math.sqrt(n[0] * n[0] + n[1] * n[1] + n[2] * n[2])
            normals.append([c / length for c in n] if length > 0 else [0.0, 0.0, 0.0])
        color = [shortest_f32(f32(srgb_to_linear(f32(c)))) for c in COLORS[name]]
        pos = push("<f", [c for p in positions for c in p])
        nrm = push("<f", [c for n in normals for c in n])
        idx = push("<I", indices)
        fac = push("<I", [])
        rows.append({"color": color, "fac": fac, "idx": idx, "name": name, "nrm": nrm, "pos": pos})
    head = json.dumps({"meshes": rows, "v": 3}, separators=(",", ":")).encode()
    head += b" " * (-len(head) % 4)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(struct.pack("<I", len(head)) + head + bytes(blob))


def write_stl(path, v, tris):
    out = bytearray(b"pump mount bracket, millimetres, +Z up".ljust(80, b" "))
    out += struct.pack("<I", len(tris))
    for a, b, c in tris:
        pa, pb, pc = v[a], v[b], v[c]
        u = [pb[i] - pa[i] for i in range(3)]
        w = [pc[i] - pa[i] for i in range(3)]
        n = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]]
        length = math.sqrt(sum(c * c for c in n)) or 1.0
        out += struct.pack("<3f", *(c / length for c in n))
        for p in (pa, pb, pc):
            out += struct.pack("<3f", *p)
        out += b"\0\0"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(bytes(out))


def pdf_text(s):
    return s.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")


def write_pdf(path):
    """One page, A5, Helvetica: the steps to put the pump mount together."""
    steps = [
        "1. Place the base plate (PM-0002) on the bench, the long side towards you.",
        "2. Stand the bracket (PM-0003) on the plate, its upright on the right.",
        "3. Fix the foot with two M4 x 10 screws (PM-0005).",
        "4. Bolt the pump (PM-0004) to the outer face of the upright,",
        "   leaving 0.05 to 0.30 mm between them.",
        "5. Lay the cover (PM-0006) over the pump, 1.5 mm clear of it.",
    ]
    ops = ["BT", "/F1 16 Tf", "40 540 Td", f"({pdf_text('Assembling the pump mount')}) Tj", "/F1 10 Tf", "0 -30 Td"]
    for s in steps:
        ops += [f"({pdf_text(s)}) Tj", "0 -18 Td"]
    ops += ["ET", "0.6 G", "1 w", "40 380 m 380 380 l S"]
    content = "\n".join(ops).encode()
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 420 595] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        b"<< /Length " + str(len(content)).encode() + b" >>\nstream\n" + content + b"\nendstream",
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
    v, tris = dict(parts)["bracket"]
    write_stl(HERE / "cad" / "bracket.stl", v, tris)
    write_pdf(HERE / "docs" / "assembly.pdf")


if __name__ == "__main__":
    main()

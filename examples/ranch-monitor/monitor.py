"""Generate the fictional Sunpulse SP-UNIT-01 mounting study. Distances are in mm."""
from pathlib import Path
import json
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "pump-mount"))
from pump_mount import Body, plate, round_rect, signed_volume, turn, write_mesh

ASA = 0x167874
LID = 0xF2F0E7
METAL = 0xADBAC1
BLACK = 0x20303C
PANEL = 0x101D33
COPPER = 0xC7873D
BOARD = 0x155742
SEAT = 40


def shape(x, y, width, height, radius):
    return round_rect(x-width/2, x+width/2, y-height/2, y+height/2, radius)


def level(ring, h):
    return [(x, y, h) for x, y in ring]


def tray(profile, color):
    """Counterclockwise rings run up the outside and down any inner walls."""
    body = Body(color)
    z, outline = profile[0]
    last = [(*outline[0], z)] * len(outline)
    for height, ring in profile:
        body.bridge(last, level(ring, height))
        last = level(ring, height)
    body.bridge(last, [last[0]] * len(last))
    return body


def block(width, depth, height, base, radius, color, bevel=0.2, x=0, y=0):
    outer = shape(x, y, width, depth, radius)
    inset = shape(x, y, width-2*bevel, depth-2*bevel, radius-bevel)
    return tray([(base, inset), (base+bevel, outer),
                 (base+height-bevel, outer), (base+height, inset)], color)


def housing():
    outer = shape(0, 0, 110, 76, 9)
    inner = shape(0, 0, 104, 70, 6)
    return tray([(0, shape(0, 0, 107, 73, 7.5)), (1.5, outer), (35.2, outer),
                 (35.6, shape(0, 0, 109.2, 75.2, 8.6)), (35.6, inner), (3, inner)], ASA)


def clamp():
    bore = [(0, 2.6, 0), (10, 2.6, 0), (10, 4.2, 0), (14, 4.2, 0)]
    rows = [
        (start, end, [(x, y, bore) for x in (-15, 15)])
        for start, end, y in [(-48, -20, -SEAT), (-20, 20, 0), (20, 48, SEAT)]
    ]
    return plate(-24, 24, -48, 48, -14, 14, 5, 0.8, METAL, [0], rows)


def gland(y):
    body = Body(BLACK)
    turn(body, "x", (y, 19), [
        (55, 0, BLACK), (55, 8.3, BLACK), (58, 8.3, BLACK), (58, 6.5, METAL),
        (61, 6.5, METAL), (61.4, 7.4, BLACK), (65.5, 7.4, BLACK),
        (67, 5.9, BLACK), (67, 3, BLACK), (66, 3, BLACK), (66, 0, 0x101820),
    ])
    return body


def panel():
    """Colour the exposed top face of the example collector with individual cells."""
    body = Body(PANEL)
    xs = [-44, -43]
    ys = [-27, -26]
    for start in [-22, 0, 22]:
        xs.extend([start-0.45, start+0.45])
    for start in [-9, 9]:
        ys.extend([start-0.4, start+0.4])
    xs.extend([43, 44])
    ys.extend([26, 27])
    for i, (left, right) in enumerate(zip(xs, xs[1:])):
        for j, (lo, hi) in enumerate(zip(ys, ys[1:])):
            tile = [(left, lo), (right, lo), (right, hi), (left, hi)]
            finish = (0x203D61 if (i+j) % 4 else 0x244971) if i % 2 and j % 2 else 0x7890A4
            for z, color in [(42, finish), (40.8, PANEL)]:
                boundary = level(tile if z == 42 else tile[::-1], z)
                body.bridge(boundary, [boundary[0]]*4, color)
            edges = [j == 0, i == len(xs)-2, j == len(ys)-2, i == 0]
            for k, outside in enumerate(edges):
                if not outside:
                    continue
                a, b = tile[k], tile[(k+1)%4]
                p, q = (a[0], a[1], 40.8), (b[0], b[1], 40.8)
                r, s = (b[0], b[1], 42), (a[0], a[1], 42)
                body.bridge([p, q, r, s], [p]*4)
    return body


def model():
    parts = {
        "SP-CLAMP-01 Mount": clamp(),
        "SP-ENC-01 Housing": housing(),
        "SP-ENC-01 Gasket": block(109, 75, 1.2, 35.6, 8.5, BLACK, .15),
        "SP-ENC-01 Lid": block(110, 76, 4, 36.8, 9, LID, .7),
        "SP-ENC-01 Solar window": panel(),
        "SP-ENC-01 Cable gland": gland(-17),
        "SP-ENC-01 Probe gland": gland(17),
        "SP-PCBA-01 Board": block(92, 60, 3.5, 8, 5, BOARD),
        "SP-PCBA-01 Radio": block(31, 22, 5, 11.5, 2, METAL, .6, -20, 12),
        "SP-PCBA-01 Controller": block(18, 18, 2.4, 11.5, .8, BLACK, .15, 7, -12),
        "SP-PCBA-01 Terminal": block(12, 27, 10, 11.5, 1, COPPER, .4, 33, 0),
    }
    for i, (x, y) in enumerate([(-47, -30), (-47, 30), (47, -30), (47, 30)], 1):
        stud = Body(METAL)
        turn(stud, "z", (x, y), [(40.8, 0, METAL), (40.8, 3.4, METAL), (41.1, 3.4, METAL),
            (41.8, 2.8, METAL), (41.8, 1.4, METAL), (41.4, 1.4, BLACK), (41.4, 0, BLACK)])
        parts[f"SP-ENC-01 Lid screw {i}"] = stud
    for name, body in parts.items():
        edges = [(tri[i-1], tri[i]) for tri in body.tris for i in range(3)]
        if len(set(edges)) != len(edges) or set(edges) != {(b, a) for a, b in edges}:
            raise ValueError(f"{name} is not closed")
        if signed_volume(body.vertices, body.tris) <= 0:
            raise ValueError(f"{name} is not wound outward")
    return parts


def catalog(parts):
    file = "cad/ranch-monitor.mesh"
    rows = []
    for key, name, kind, solids, children in [
        ("SP-UNIT-01", "Ranch Water Monitor Assembly", "assembly", list(parts), ["SP-CORE-01", "SP-CLAMP-01"]),
        ("SP-CORE-01", "Sealed Telemetry Core Subassembly", "assembly",
         [s for s in parts if not s.startswith("SP-CLAMP")], ["SP-ENC-01", "SP-PCBA-01"]),
        ("SP-CLAMP-01", "6061 Mount Clamp", "bought", ["SP-CLAMP-01 Mount"], []),
        ("SP-ENC-01", "ASA Weatherproof Enclosure", "bought", [s for s in parts if s.startswith("SP-ENC")], []),
        ("SP-PCBA-01", "LoRaWAN Mainboard Rev B", "bought", [s for s in parts if s.startswith("SP-PCBA")], []),
    ]:
        rows.append({"id": key, "name": name, "kind": kind, "models": [{"file": file, "solids": solids}]})
        if children:
            rows[-1]["bom"] = [{"part": child, "quantity": 1} for child in children]
    return {"schema": 1, "roots": ["SP-UNIT-01"], "parts": rows}


if __name__ == "__main__":
    parts = model()
    write_mesh(HERE / "cad/ranch-monitor.mesh", parts)
    (HERE / "parts.json").write_text(json.dumps(catalog(parts), indent=2) + "\n")

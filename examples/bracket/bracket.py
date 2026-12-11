"""A small motor-bracket assembly made with CadQuery, as a sample that bomcad did not make.

Every number a measurement should reproduce is a named constant below. The script checks
those numbers with OpenCascade before it writes anything, and refuses to export if a
check fails.

World frame: millimetres, +Z up. The base plate's lower corner is the origin.

Writes, next to this script:
  bracket.step    one assembly, one named product per part
  bracket.glb     binary glTF, one named node per part
  bracket.3mf     one named object per part, unit millimeter
  stl/<part>.stl  one binary STL per part
"""

import math
import pathlib
import re
import sys
import zipfile
from xml.sax.saxutils import escape

import cadquery as cq
from OCP.BRepExtrema import BRepExtrema_DistShapeShape

HERE = pathlib.Path(__file__).resolve().parent

# Base plate.
PLATE_X, PLATE_Y, PLATE_T = 120.0, 80.0, 6.0
PLATE_HOLE_D = 6.40  # clearance hole under each screw

# L-bracket: a foot on the plate and an upright wall.
FOOT_X0, FOOT_X1 = 10.0, 60.0
FOOT_Y0, FOOT_Y1 = 5.0, 75.0
FOOT_T = 5.0
UPRIGHT_T = 5.0
UPRIGHT_TOP = 56.8
SLOT_W, SLOT_L = 6.6, 16.0  # slot width (Y) and overall length (X)
SCREW_XY = [(25.0, 11.0), (45.0, 11.0), (25.0, 69.0), (45.0, 69.0)]

# NEMA 17 motor body, its shaft, and the pilot hole the shaft passes through.
MOTOR_SIDE, MOTOR_LEN = 42.3, 40.0
MOTOR_Z0 = 12.5
MOTOR_X1 = FOOT_X1 - UPRIGHT_T  # motor face rests against the upright's inner face
SHAFT_D, SHAFT_LEN = 5.0, 24.0
PILOT_HOLE_D = 22.00  # the stated hole: through the bracket upright, on the shaft axis

# Cover: a flat lid resting on top of the upright.
COVER_T = 3.0

# Screws: M6-sized, head on the bracket foot, shank through the slot into the plate.
SCREW_HEAD_D, SCREW_HEAD_H = 10.0, 4.0
SCREW_SHANK_D = 6.0

# Carriage: a block hovering over the plate that slides along -X towards the bracket.
CARRIAGE_X0, CARRIAGE_X1 = 72.0, 82.0
CARRIAGE_Y0, CARRIAGE_Y1 = 25.0, 55.0
CARRIAGE_Z0, CARRIAGE_Z1 = 7.0, 20.0

# Limit switch: a block sunk into the plate on purpose.
SWITCH_X0, SWITCH_Y0 = 80.0, 5.0
SWITCH_SIZE = (10.0, 10.0, 8.0)
SWITCH_SINK = 0.4

# The designed numbers a measurement should reproduce.
CLEARANCE_MOTOR_COVER = 2.00  # motor top to cover underside
CLEARANCE_MOTOR_FOOT = 1.50  # motor bottom to bracket foot
CLEARANCE_CARRIAGE_PLATE = 1.00  # carriage bottom to plate top
INTERFERENCE_SWITCH_PLATE = 10.0 * 10.0 * 0.4  # mm^3, limit switch sunk into base plate
CARRIAGE_TRAVEL_MINUS_X = 12.00  # carriage free travel along -X before it touches the bracket
CARRIAGE_TRAVEL_PLUS_Z = 11.15  # carriage free travel along +Z before it touches the motor shaft

# Tessellation for the mesh formats (glb, 3mf, stl): chord error in mm, angle in radians.
MESH_TOL = 0.01
MESH_ANG = math.radians(5.0)

FOOT_TOP = PLATE_T + FOOT_T
MOTOR_Y0 = PLATE_Y / 2 - MOTOR_SIDE / 2
MOTOR_CZ = MOTOR_Z0 + MOTOR_SIDE / 2
COVER_Z0 = MOTOR_Z0 + MOTOR_SIDE + CLEARANCE_MOTOR_COVER


def box(x0, y0, z0, dx, dy, dz):
    return cq.Workplane("XY").box(dx, dy, dz, centered=False).translate((x0, y0, z0))


def cylinder_z(x, y, z0, d, h):
    return cq.Workplane("XY").circle(d / 2).extrude(h).translate((x, y, z0))


def base_plate():
    plate = box(0, 0, 0, PLATE_X, PLATE_Y, PLATE_T)
    for x, y in SCREW_XY:
        plate = plate.cut(cylinder_z(x, y, -1, PLATE_HOLE_D, PLATE_T + 2))
    return plate


def bracket():
    foot = box(FOOT_X0, FOOT_Y0, PLATE_T, FOOT_X1 - FOOT_X0, FOOT_Y1 - FOOT_Y0, FOOT_T)
    upright = box(FOOT_X1 - UPRIGHT_T, FOOT_Y0, FOOT_TOP,
                  UPRIGHT_T, FOOT_Y1 - FOOT_Y0, UPRIGHT_TOP - FOOT_TOP)
    body = foot.union(upright)
    for x, y in SCREW_XY:
        slot = (cq.Workplane("XY").slot2D(SLOT_L, SLOT_W).extrude(FOOT_T + 2)
                .translate((x, y, PLATE_T - 1)))
        body = body.cut(slot)
    pilot = (cq.Workplane("YZ").circle(PILOT_HOLE_D / 2).extrude(UPRIGHT_T + 2)
             .translate((FOOT_X1 - UPRIGHT_T - 1, PLATE_Y / 2, MOTOR_CZ)))
    return body.cut(pilot)


def motor():
    body = box(MOTOR_X1 - MOTOR_LEN, MOTOR_Y0, MOTOR_Z0, MOTOR_LEN, MOTOR_SIDE, MOTOR_SIDE)
    body = body.edges("|X").fillet(4.0)
    shaft = (cq.Workplane("YZ").circle(SHAFT_D / 2).extrude(SHAFT_LEN)
             .translate((MOTOR_X1, PLATE_Y / 2, MOTOR_CZ)))
    return body.union(shaft)


def cover():
    return box(FOOT_X0, FOOT_Y0, COVER_Z0, FOOT_X1 - FOOT_X0, FOOT_Y1 - FOOT_Y0, COVER_T)


def screw(x, y):
    head = cylinder_z(x, y, FOOT_TOP, SCREW_HEAD_D, SCREW_HEAD_H)
    shank = cylinder_z(x, y, 0, SCREW_SHANK_D, FOOT_TOP)
    return head.union(shank)


def carriage():
    return box(CARRIAGE_X0, CARRIAGE_Y0, CARRIAGE_Z0, CARRIAGE_X1 - CARRIAGE_X0,
               CARRIAGE_Y1 - CARRIAGE_Y0, CARRIAGE_Z1 - CARRIAGE_Z0)


def limit_switch():
    dx, dy, dz = SWITCH_SIZE
    return box(SWITCH_X0, SWITCH_Y0, PLATE_T - SWITCH_SINK, dx, dy, dz)


def parts():
    """(name, solid, sRGB colour) for every part, in assembly order."""
    listed = [
        ("base_plate", base_plate(), (0.62, 0.64, 0.68)),
        ("bracket", bracket(), (0.20, 0.42, 0.78)),
        ("motor", motor(), (0.18, 0.18, 0.20)),
        ("cover", cover(), (0.85, 0.55, 0.15)),
        ("carriage", carriage(), (0.30, 0.65, 0.35)),
        ("limit_switch", limit_switch(), (0.80, 0.20, 0.20)),
    ]
    for i, (x, y) in enumerate(SCREW_XY, start=1):
        listed.append((f"screw_{i}", screw(x, y), (0.75, 0.75, 0.72)))
    return [(name, wp.val(), color) for name, wp, color in listed]


def distance(a, b):
    tool = BRepExtrema_DistShapeShape(a.wrapped, b.wrapped)
    if not tool.IsDone():
        raise RuntimeError("distance query failed")
    return tool.Value()


def check(solids):
    """Refuse to export unless the kernel agrees with every designed number."""
    s = dict(solids)
    failures = []

    def expect(label, got, want, tol=1e-6):
        print(f"{label}: designed {want:.4f}, kernel {got:.4f}", file=sys.stderr)
        if abs(got - want) > tol:
            failures.append(label)

    for name, solid in solids:
        if not solid.isValid() or len(solid.Solids()) != 1:
            failures.append(f"{name} is not one valid solid")

    expect("motor-cover clearance", distance(s["motor"], s["cover"]), CLEARANCE_MOTOR_COVER)
    expect("motor-bracket foot clearance (bottom face)",
           s["motor"].BoundingBox().zmin - FOOT_TOP, CLEARANCE_MOTOR_FOOT)
    expect("carriage-plate clearance", distance(s["carriage"], s["base_plate"]),
           CLEARANCE_CARRIAGE_PLATE)
    expect("switch-plate overlap volume (mm^3)",
           s["limit_switch"].intersect(s["base_plate"]).Volume(), INTERFERENCE_SWITCH_PLATE)
    expect("carriage-bracket distance along -X", distance(s["carriage"], s["bracket"]),
           CARRIAGE_TRAVEL_MINUS_X)
    moved = s["carriage"].translate(cq.Vector(-CARRIAGE_TRAVEL_MINUS_X, 0, 0))
    expect("carriage-bracket distance after the full travel", distance(moved, s["bracket"]), 0.0)
    expect("carriage-motor distance along +Z", distance(s["carriage"], s["motor"]),
           CARRIAGE_TRAVEL_PLUS_Z)
    hole_diameters = [2 * f._geomAdaptor().Cylinder().Radius() for f in s["bracket"].Faces()
                      if f.geomType() == "CYLINDER"
                      and abs(f.Center().x - (FOOT_X1 - UPRIGHT_T / 2)) < 1e-6]
    if len(hole_diameters) != 1:
        failures.append(f"expected one pilot hole face in bracket, found {len(hole_diameters)}")
    else:
        expect("pilot hole diameter", hole_diameters[0], PILOT_HOLE_D)

    for name_a, solid_a in solids:
        for name_b, solid_b in solids:
            if name_a >= name_b:
                continue
            common = solid_a.intersect(solid_b).Volume()
            expected = INTERFERENCE_SWITCH_PLATE if {name_a, name_b} == {"limit_switch", "base_plate"} else 0.0
            if abs(common - expected) > 1e-6:
                failures.append(f"unexpected overlap {name_a}/{name_b}: {common:.6f} mm^3")

    if failures:
        raise SystemExit("bracket.py: design check failed: " + "; ".join(failures))


def write_3mf(path, solids):
    resources, items = [], []
    for i, (name, solid) in enumerate(solids, start=1):
        vertices, triangles = solid.tessellate(MESH_TOL, MESH_ANG)
        if not vertices or not triangles:
            raise SystemExit(f"bracket.py: {name} did not tessellate")
        vs = "".join(f'<vertex x="{v.x:.6f}" y="{v.y:.6f}" z="{v.z:.6f}"/>' for v in vertices)
        ts = "".join(f'<triangle v1="{a}" v2="{b}" v3="{c}"/>' for a, b, c in triangles)
        resources.append(f'<object id="{i}" name="{escape(name)}" type="model"><mesh>'
                         f'<vertices>{vs}</vertices><triangles>{ts}</triangles></mesh></object>')
        items.append(f'<item objectid="{i}"/>')
    model = ('<?xml version="1.0" encoding="UTF-8"?>\n'
             '<model unit="millimeter" xml:lang="en-US" '
             'xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">'
             f'<resources>{"".join(resources)}</resources><build>{"".join(items)}</build></model>')
    content_types = ('<?xml version="1.0" encoding="UTF-8"?>\n'
                     '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
                     '<Default Extension="rels" '
                     'ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
                     '<Default Extension="model" '
                     'ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>')
    rels = ('<?xml version="1.0" encoding="UTF-8"?>\n'
            '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
            '<Relationship Target="/3D/3dmodel.model" Id="rel0" '
            'Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>')
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name, text in [("[Content_Types].xml", content_types), ("_rels/.rels", rels),
                           ("3D/3dmodel.model", model)]:
            info = zipfile.ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, text)


def main():
    listed = parts()
    solids = [(name, solid) for name, solid, _ in listed]
    check(solids)

    assembly = cq.Assembly(name="bracket_assembly")
    for name, solid, rgb in listed:
        assembly.add(solid, name=name, color=cq.Color(*rgb))

    step = HERE / "bracket.step"
    assembly.export(str(step))
    # Pin the header timestamp so the same script writes the same bytes.
    text = step.read_text()
    stamped = re.sub(r"(FILE_NAME\('[^']*',)'[^']*'", r"\1'2026-01-01T00:00:00'", text, count=1)
    if stamped == text:
        raise SystemExit("bracket.py: no FILE_NAME timestamp found in bracket.step")
    step.write_text(stamped)
    assembly.export(str(HERE / "bracket.glb"), tolerance=MESH_TOL, angularTolerance=MESH_ANG)
    write_3mf(HERE / "bracket.3mf", solids)
    stl_dir = HERE / "stl"
    stl_dir.mkdir(exist_ok=True)
    for name, solid in solids:
        solid.exportStl(str(stl_dir / f"{name}.stl"), MESH_TOL, MESH_ANG, False)
    print(f"wrote {len(solids)} parts to {HERE.name}/", file=sys.stderr)


if __name__ == "__main__":
    main()

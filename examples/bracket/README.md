# bracket: a sample made by another CAD kernel

A small motor-bracket assembly built with [CadQuery](https://github.com/CadQuery/cadquery)
2.7 (OpenCascade 7.8), so bomcad can be shown measuring files it did not make. Every
number below is a named constant in [`bracket.py`](bracket.py), and the script refuses to
export unless OpenCascade's own distance, volume and face queries agree with each one.

World frame: millimetres, +Z up. The base plate's lower corner is the origin.

## Parts

| part | what it is | extent (mm) | faces | triangles |
| --- | --- | --- | --- | --- |
| `base_plate` | 120 × 80 × 6 plate, four Ø6.40 holes under the screws | x 0–120, y 0–80, z 0–6 | 10 | 2332 |
| `bracket` | L-bracket: 5 mm foot with four 6.6 × 16 slots, 5 mm upright with a Ø22.00 pilot hole | x 10–60, y 5–75, z 6–56.8 | 25 | 2952 |
| `motor` | NEMA 17 body 42.3 × 42.3 × 40 with 4 mm rounded edges, Ø5 × 24 shaft along +X | x 15–79, y 18.85–61.15, z 12.5–54.8 | 12 | 1164 |
| `cover` | 50 × 70 × 3 lid resting on the upright | x 10–60, y 5–75, z 56.8–59.8 | 6 | 12 |
| `carriage` | 10 × 30 × 13 block hovering over the plate | x 72–82, y 25–55, z 7–20 | 6 | 12 |
| `limit_switch` | 10 × 10 × 8 block sunk 0.4 into the plate | x 80–90, y 5–15, z 5.6–13.6 | 6 | 12 |
| `screw_1` … `screw_4` | Ø10 × 4 head on the foot, Ø6 shank through slot and plate | at (25, 11), (45, 11), (25, 69), (45, 69) | 5 each | 1148 each |

Ten solids, 11 076 triangles in all (at 0.01 mm / 5°, the importer's defaults).

## Designed numbers

| check | parts | designed | where |
| --- | --- | --- | --- |
| clearance | `motor` ↔ `cover` | **2.00 mm** | motor top z 54.8, cover underside z 56.8 |
| clearance | `carriage` ↔ `base_plate` | **1.00 mm** | carriage bottom z 7, plate top z 6 |
| clearance, straight down only | `motor` bottom ↔ `bracket` foot top | **1.50 mm** | z 12.5 over z 11; the two parts also touch (below), so their smallest gap is 0 |
| interference | `limit_switch` ∩ `base_plate` | **40.00 mm³** | 10 × 10 × 0.4 slab, x 80–90, y 5–15, z 5.6–6.0; the only overlap in the assembly |
| hole | `bracket` pilot hole | **Ø22.00 mm** | through the upright (x 55–60), axis along X at y 40, z 33.65; the Ø5.00 motor shaft runs through it with 8.50 mm radial clearance |
| free travel along −X | `carriage` → `bracket` | **12.00 mm** | carriage face x 72 meets the bracket's outer face x 60 |
| free travel along +Z | `carriage` → `motor` shaft | **11.15 mm** | carriage top z 20 meets the shaft's underside z 31.15 |

Faces that touch by design (gap 0, no overlap): bracket foot on base plate, motor front face
on the upright's inner face (x 55), cover on the upright's top (z 56.8), each screw head on
the bracket foot. Screw shanks clear the plate holes by 0.20 mm and the slots by 0.30 mm
on each side.

Curved faces are meshed to within 0.01 mm of the true surface, so a measurement that ends
on a curved face (the shaft, the pilot hole, screw shanks) can differ from the designed
number by up to 0.01 mm per curved side. All the flat-to-flat numbers above are exact in the
mesh up to 32-bit float rounding.

## Files

| file | size | what it declares |
| --- | --- | --- |
| [`bracket.step`](bracket.step) | 264 kB | STEP AP214 (`AUTOMOTIVE_DESIGN`), length unit `SI_UNIT(.MILLI.,.METRE.)`, one assembly `bracket_assembly` of ten named products, colours as sRGB `COLOUR_RGB`. STEP has no up axis; the geometry is +Z up. |
| [`bracket-b.step`](bracket-b.step) | 264 kB | Revision B of the STEP assembly. The carriage placement shifts +14 mm along X and −1.5 mm along Z, turning a 1 mm gap into a 150 mm³ overlap with the plate. The cover thickens upwards from 3 to 3.75 mm, adding 2,625 mm³. |
| [`bracket-c.step`](bracket-c.step) | 264 kB | Revision C keeps the thicker cover and the shift along X. Lifting the carriage 2 mm from B restores a 1.5 mm gap above the plate. |
| [`bracket.mesh`](bracket.mesh) | 404 kB | bomcad scene file written by `step/import.mjs` from `bracket.step`: millimetres, +Z up, linear RGB. |
| [`bracket.glb`](bracket.glb) | 369 kB | binary glTF 2.0, one named node per part. The glTF standard says metres and +Y up. This file stores vertex positions in **millimetres**, in the +Z-up model frame, with no scale anywhere; the root node `bracket_assembly` carries a −90° rotation about X (quaternion `[-0.7071, 0, 0, 0.7071]`) that turns +Z up into +Y up. A viewer that follows the standard shows a 120 m long assembly, +Y up. Material colours are linear, as glTF specifies. |
| [`bracket.3mf`](bracket.3mf) | 119 kB | 3MF core, `unit="millimeter"`, +Z up (3MF's build-plate frame), one named object and one untransformed build item per part, no colours. |
| [`stl/<part>.stl`](stl/) | 696 kB in all | one binary STL per part. STL declares no unit and no up axis; the values are millimetres, +Z up, in assembly coordinates. |

The mesh formats (glb, 3mf, stl) are tessellated at 0.01 mm chord error and 5°, the same as
the importer's defaults, so all four meshes have the same 11 076 triangles.

## Rebuilding

```sh
python examples/bracket/bracket.py             # needs CadQuery 2.7
node step/import.mjs examples/bracket/bracket.step --out examples/bracket/bracket.mesh
```

The STEP header timestamp is pinned, and the geometry is the same on every run. OpenCascade
writes the colour style records in an order that can change between runs, so `bracket.step`
(and with it the `src` digest in `bracket.mesh`) can differ byte for byte; rebuild the mesh
whenever the STEP file changes. `node --test step/tests/` fails if they disagree.

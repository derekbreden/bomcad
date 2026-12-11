# step: reading STEP, IGES and BREP

`step/import.mjs` turns a B-rep CAD file into a bomcad scene file, so bomcad can measure
parts made in any CAD program that exports STEP.

```sh
cd step && npm install          # once: fetches occt-import-js into step/node_modules
node step/import.mjs part.step --out part.mesh
node step/import.mjs part.step > part.mesh      # same bytes on stdout
```

Options:

| option | default | meaning |
| --- | --- | --- |
| `--out FILE` | stdout | where to write the scene file |
| `--linear MM` | `0.01` | largest distance, in millimetres, between the true surface and its triangles |
| `--angular DEG` | `5` | largest angle, in degrees, between neighbouring triangles along a curve |

Diagnostics go to stderr: one line with the size and run time on success, or one line naming
the file and the problem on failure.

## What it reads

| extension | format |
| --- | --- |
| `.step`, `.stp` | STEP (ISO 10303-21), with assembly structure, product names and colours |
| `.iges`, `.igs` | IGES |
| `.brep` | OpenCascade's native BREP text format (no units in the format; read as millimetres) |

The reader is [occt-import-js](https://github.com/kovacsv/occt-import-js) 0.0.23, which is
OpenCascade Technology compiled to WebAssembly. It runs on Node 18 or newer with no other
native code.

## What it writes

A flat scene file, version 3: a little-endian u32 header length, a JSON header padded with
spaces to a multiple of 4 bytes, then little-endian arrays.

- One mesh per solid, in the order the file lists them, with every assembly placement
  applied. Shells that belong to no solid, and loose faces, also come through as meshes.
- Each mesh is named after its STEP product (or shape) name. When a name repeats, the later
  ones become `name/2`, `name/3`, and so on. A solid with no name is `solid-<n>`, counting
  meshes from 1.
- Coordinates are millimetres, +Z up, whatever length unit the file declares: a file in
  inches or metres is scaled to millimetres on reading. The axes are the file's own;
  STEP has no "up" of its own, and bomcad takes +Z as up.
- `fac` holds one inclusive triangle range per B-rep face, so a face picked in bomcad is a
  face of the original model.
- `color` is linear RGB, or `null` when the file gives the solid no colour. STEP stores
  sRGB; OpenCascade converts to linear RGB as it reads, so the values are stored as
  OpenCascade gives them (the tests check this against the sample's known sRGB colour).
- `src` is the SHA-256 of the input file.

## How the bomcad binary finds it

When bomcad is asked to open a `.step`, `.stp`, `.iges`, `.igs` or `.brep` file, it runs
this script with `node` and reads the scene from its stdout. It looks for the script in this
order:

1. the path in the environment variable `BOMCAD_STEP_HELPER`;
2. `step/import.mjs` next to the bomcad binary.

`node` (18 or newer) must be on `PATH`, and `npm install` must have been run in `step/`.
The script and occt-import-js are not built into the bomcad binary.

## Tolerances and what they mean for a measured gap

OpenCascade meshes each face so that no triangle lies farther than `--linear` from the true
surface and no two neighbouring triangles along a curve differ by more than `--angular`;
whichever limit is stricter wins. The defaults, 0.01 mm and 5°, give at most 0.01 mm chord
error on every curved face (below about 10.5 mm radius the 5° limit is the stricter one).

Triangle corners lie on the true surface and the flat triangles between them cut inside a
convex surface and outside a concave one. So:

- flat faces are exact, apart from 32-bit float rounding (about 0.00001 mm at 100 mm from
  the origin);
- a gap between two curved faces can read up to 0.02 mm (0.01 mm per side) away from the
  true gap; a gap between a flat face and a curved face, up to 0.01 mm;
- an overlap volume between curved parts carries an error of about the curved overlap area
  times 0.01 mm.

Use `--linear 0.001` when a measurement needs to be finer than that; the file gets larger
and the import slower. These limits are OpenCascade's targets for its mesher, not a proof.

## Limits and refusals

The script never writes a partial scene. It writes `--out` to a temporary file and renames
it only when the whole scene is built. It exits with code 1, writes nothing to stdout, and
names the file and the problem when:

- the file cannot be read, is empty, or has an extension it does not know;
- OpenCascade cannot parse it, or it holds no shapes;
- a shape has no triangles, or OpenCascade could not mesh one of its faces;
- the B-rep face ranges skip, overlap or fall short of the triangles;
- a coordinate or normal is not finite, or does not fit in a 32-bit float;
- a triangle names a vertex that does not exist.

Bad command-line arguments exit with code 2 and print the usage.

Other limits:

- The whole file, and the whole mesh as JavaScript arrays, are held in memory at once.
- Product and manufacturing information (tolerances, annotations) and layers are not read.
  Per-face colours are used only when the solid has no colour of its own and every face has
  the same one.
- A run takes about 1.2 s for the 264 kB sample in `examples/bracket/`. Roughly 0.4 s is
  reading and meshing; most of the rest is Node compiling the 11 MB WebAssembly module.
  `node --liftoff-only step/import.mjs …` skips the optimising compile and brings that run to
  about 0.4 s, at the cost of about 20% more time on files that take seconds to mesh.

## Tests

```sh
node --test step/tests/
```

The tests decode the scene for `examples/bracket/bracket.step` with their own decoder, check
names, face ranges, units and colours, check that `examples/bracket/bracket.mesh` is current,
and trip every refusal above.

## Licences

The script in this directory is MIT, like the rest of bomcad.

It loads, at run time, packages installed by `npm install` that are not part of bomcad:

- **occt-import-js** 0.0.23: its `package.json` declares the licence `LGPL-2.1`, and its
  `LICENSE.md` and `dist/license.occt-import-js.txt` are the GNU Lesser General Public License
  version 2.1.
- **OpenCascade Technology**, compiled into `occt-import-js.wasm`: the package ships its
  licence as `dist/license.occt.txt`, the GNU Lesser General Public License version 2.1.

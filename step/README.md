# step: reading STEP, IGES and BREP

STEP holds exact surfaces; bomcad measures triangles. This folder turns a B-rep CAD file into a
bomcad scene file, so bomcad can measure parts made in any CAD program, or in code, that
exports STEP.

One conversion, two hosts:

| file | what it is |
| --- | --- |
| [`convert.cjs`](convert.cjs) | The conversion: the file's bytes in, the scene file's bytes out, through occt-import-js. Plain JavaScript with no host APIs. |
| [`import.mjs`](import.mjs) | The Node host: the `bomcad` command runs it with `node`. |
| [`jsc.js`](jsc.js) | The JavaScriptCore host: the Mac app runs it in-process, where there is no Node. |
| [`NOTICE.txt`](NOTICE.txt) | The licence notice the app ships beside occt-import-js. |

```sh
cd step && npm ci               # once: installs occt-import-js into step/node_modules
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
the file and the problem on failure. The app always uses the defaults.

## What it reads

| extension | format |
| --- | --- |
| `.step`, `.stp` | STEP (ISO 10303-21), with assembly structure, product names and colours |
| `.iges`, `.igs` | IGES |
| `.brep` | OpenCascade's native BREP text format (no units in the format; read as millimetres) |

The reader is [occt-import-js](https://github.com/kovacsv/occt-import-js) 0.0.23, which is
OpenCascade Technology compiled to WebAssembly (a 7.6 MB module and its loader).

## What it writes

A flat scene file, version 3: a little-endian u32 header length, a JSON header padded with
spaces to a multiple of 4 bytes, then little-endian arrays. Both hosts write the same bytes for
the same file.

- One mesh per solid, in the order the file lists them, with every assembly placement
  applied. A product placed several times in an assembly is a solid at each placement. Shells
  that belong to no solid, and loose faces, also come through as meshes.
- Each mesh is named after its STEP product (or shape) name; a product placed several times
  gives its name to each. When a name repeats, the later ones become `name/2`, `name/3`, and so
  on. A solid with no name is `solid-<n>`, counting meshes from 1.
- Coordinates are millimetres, +Z up, whatever length unit the file declares: a file in
  centimetres, inches or metres is scaled to millimetres on reading. The axes are the file's
  own; STEP has no "up" of its own, and bomcad takes +Z as up.
- `fac` holds one inclusive triangle range per B-rep face, so a face picked in bomcad is a
  face of the original model.
- `color` is linear RGB, or `null` when the file gives the solid no colour. STEP stores
  sRGB; OpenCascade converts to linear RGB as it reads, so the values are stored as
  OpenCascade gives them (the tests check this against the sample's known sRGB colour). A
  colour set on one placement of a product, rather than on the product, is not read.
- `src` is the SHA-256 of the input file.

## How bomcad runs it

**The command line** runs `node step/import.mjs <file> --out <scene>` whenever it opens a
`.step` or `.stp` file. It looks for the script in this order:

1. the path in the environment variable `BOMCAD_STEP_HELPER`;
2. `step/import.mjs` beside or above the bomcad binary, then in or above the current directory.

`node` (18 or newer) must be on `PATH`, and `npm ci` must have been run in `step/`. The
script and occt-import-js are not built into the bomcad binary.

**The Mac app** is sandboxed and has no Node. Its build copies `convert.cjs`, `jsc.js`,
`NOTICE.txt` and, unmodified, occt-import-js's `occt-import-js.js`, `occt-import-js.wasm`,
`license.occt.txt` and `license.occt-import-js.txt` from `step/node_modules/occt-import-js/dist/`
into `Bomcad.app/Contents/Resources/step/` (a build phase in `app/project.yml`; the build stops
and says to run `npm ci` in `step/` when they are missing). When the engine starts, the app's
`StepImport` module registers a converter with the engine (`bc_engine_set_step_converter`) that
evaluates the loader, `convert.cjs` and `jsc.js` in a JavaScriptCore context, hands the
WebAssembly module its bytes directly (nothing is fetched), and converts on a queue of its own,
one file at a time. The context is kept while files keep coming and let go after 20 seconds
idle, which returns its memory.

The engine keeps every conversion in its cache, keyed by the file's digest and the converter's
version, so a file converts once and opens at once after that; a changed file converts again.
Conversions run one at a time and only when a part is shown, its details are read or its
thumbnail is drawn: opening a folder of STEP files converts none of them. While the stage
waits on a conversion it says "Reading the STEP file…"; for a file that cannot be read it
shows the reason, in the words listed under "Limits and refusals".

JavaScriptCore compiles WebAssembly only in a process allowed to make executable memory: the
app has the entitlement `com.apple.security.cs.allow-jit`. Without it the module runs in
JavaScriptCore's interpreter, 15 to 60 times slower: the bracket sample took 6.3 s instead of
0.4 s, a 9.7 MB vendor assembly 213 s instead of 4.2 s, a 72 MB one 18 minutes instead of 19 s.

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

Neither host ever writes a partial scene. The Node host writes `--out` to a temporary file and
renames it only when the whole scene is built; it exits with code 1, writes nothing to stdout,
and names the file and the problem when:

- the file cannot be read, is empty, or has an extension it does not know;
- OpenCascade cannot parse it, or it holds no shapes;
- a shape has no triangles, or OpenCascade could not mesh one of its faces;
- the B-rep face ranges skip, overlap or fall short of the triangles;
- a coordinate or normal is not finite, or does not fit in a 32-bit float;
- a triangle names a vertex that does not exist.

Bad command-line arguments exit with code 2 and print the usage. In the app the same reasons
are what the stage shows when a STEP file cannot be shown.

Other limits:

- The whole file, OpenCascade's model of it and the whole mesh as JavaScript arrays are held in
  memory at once. A 72 MB STEP file of 25 solids took about 1 GB under Node and 2.3 GB under
  JavaScriptCore at its peak.
- Product and manufacturing information (tolerances, annotations) and layers are not read.
  Per-face colours are used only when the solid has no colour of its own and every face has
  the same one.
- A Node run takes about 1.2 s for the 264 kB sample in `examples/bracket/`. Roughly 0.4 s is
  reading and meshing; most of the rest is Node compiling the WebAssembly module.
  `node --liftoff-only step/import.mjs …` skips the optimising compile and brings that run to
  about 0.6 s, at the cost of about 20% more time on files that take seconds to mesh. In the
  app the module is compiled once per context, so a run of files pays it once.

## Tests

```sh
node --test step/tests/
cd app/Packages/BomcadKit && swift test --filter StepImportTests
```

[`tests/cases.json`](tests/cases.json) holds the cases both hosts run: repeated and missing
names, a product placed twice, centimetres and inches, and the refusals. The Node tests also
decode the scene for `examples/bracket/bracket.step` with their own decoder, check names, face
ranges, units and colours, check that `examples/bracket/bracket.mesh` is current, and trip
every refusal above. The Swift tests check that JavaScriptCore writes `bracket.mesh` byte for
byte, run the shared cases, and read a STEP part through the engine with the converter
registered. A test runner has no JIT entitlement, so under `swift test` each conversion runs in
the interpreter.

## Licences

The scripts in this directory are MIT, like the rest of bomcad.

They load, at run time, packages installed by `npm ci` that are not part of bomcad:

- **occt-import-js** 0.0.23: its `package.json` declares the licence `LGPL-2.1`, and its
  `LICENSE.md` and `dist/license.occt-import-js.txt` are the GNU Lesser General Public License
  version 2.1.
- **OpenCascade Technology**, compiled into `occt-import-js.wasm`: the package ships its
  licence as `dist/license.occt.txt`, the GNU Lesser General Public License version 2.1.

The app ships both as separate, unmodified files in `Contents/Resources/step/`, with their
licence texts and [`NOTICE.txt`](NOTICE.txt), which says where their source is and that a
build of one's own can take their place. Nothing of them is compiled into the engine library or
committed to this repository; the app build copies them from `step/node_modules`.
[`THIRD-PARTY.md`](../THIRD-PARTY.md) lists every third-party piece bomcad ships.

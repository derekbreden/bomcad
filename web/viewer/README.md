# bomcad viewer

`<bomcad-viewer>` shows a bomcad scene in a browser and lets a person point at it. A click
in pick mode writes the same pick text an agent reads, so the person and the agent name the
same face, edge or point. Plain ES modules: no build step and nothing fetched from a CDN.

## Embed

```html
<script type="module" src="/viewer/bomcad-viewer.js"></script>
<bomcad-viewer src="/scenes/part.mesh" style="height: 480px"></bomcad-viewer>
```

The element is 420 px tall unless styled otherwise and fills its width. `demo.html` is a working
page: it shows the view on the left and the last pick on the right. Serve the repository root
and open `/web/viewer/demo.html?src=../../examples/scenes/tube-collar.mesh`.

## Files to copy

Copy the whole `web/viewer/` directory except `tests/`, `demo.html` and this file:

```
bomcad-viewer.js  scene-file.js  digest.js  fit.js  edges.js  edges-worker.js
surface.js  regions.js  pick-text.js  vendor/three/
```

`vendor/three/` holds three.js 0.187.0 from npm, with its `LICENSE` (MIT): `three.module.js` and
`three.core.js` unchanged, and five addons (`TrackballControls`, `RoomEnvironment`,
`LineSegments2`, `LineSegmentsGeometry`, `LineMaterial`) whose `from 'three'` import is rewritten
to `from '../three.module.js'` so they load without an import map.

The scene file must come from the same origin as the page, or from a server that sends CORS
headers.

## Size on the wire

| | raw | gzip -9 |
|---|---|---|
| the component's own modules | 106 KB | 34 KB |
| three.js and its five addons | 2.2 MB | 436 KB |
| total | 2.3 MB | 470 KB |

The scene file is extra: the two example scenes are 58 KB and 207 KB.

## Attributes

| attribute | values | |
|---|---|---|
| `src` | URL | A flat scene file (versions 2 and 3), a GLB, or a binary/ASCII STL. Changing it loads the new file. |
| `measure` | boolean | Offers the Measure button alongside Select and Pick. |
| `mode` | `select` (default), `pick`, `measure` | What a click does. The component also draws a toggle for it. |
| `theme` | `auto` (default), `light`, `dark` | `auto` follows the page's `prefers-color-scheme`. |
| `transparent` | boolean | No background: the page shows through. |
| `find` | text | A body name, `body::feature`, or pick text. Lights and frames that spot. |
| `view` | `az,el` | The side to look from, in degrees: azimuth from +X toward +Y, elevation up from level. |
| `file` | path | What the `file:` line of a pick names. Defaults to the path of `src`. |

When `find` or `view` is not set on the element, the page URL's `?find=` and `?view=` are used.

## Coordinates

Millimetres, +Z up, right-handed, in every event and in every pick. A GLB is read in glTF's
metres and +Y up and carried back into that frame through its node transforms; a GLB from
`bomcad convert` carries the original millimetre numbers exactly.

## Looking

Drag to rotate freely, right-drag (or two fingers) to pan, wheel or pinch to zoom toward the
point under the cursor. `F` frames everything, `Esc` clears, `P` toggles pick mode. Edges are
drawn where two CAD faces meet; a solid that states no faces gets its creases (over 30°) and
open boundaries instead.

## Measuring

In measure mode, a click reports an edge length, arc radius, diameter or local gap.
For a gap, the ray leaves a flat face along its outward normal at the clicked point.
The first visible surface it meets must be a parallel face looking back at it.
A measurement describes that section of the model. Part-to-part clearance uses the fit check.

The `measure` event carries `detail.dimension` with the kind, solid name, length in
millimetres (`mm`) and two XYZ points. Draw the line with `showMeasurement(points)`.
An empty reading clears it and may include `detail.hint` for the next click.

## Pointing

In select mode, hovering names the body under the cursor; a click selects it and turns the rest
to x-ray. In pick mode, hovering lights the CAD face or the edge under the cursor, and a click
composes a pick (grammar version 1, see `crates/pick/fixtures/picks.json`):

```
file: examples/scenes/tube-collar.mesh
solid: tube-collar-water
face: cylinder · r=3.340 · axis x=0.000 y=15.000 z=0.000 · dir x=0.000 y=1.000 z=0.000
sources: hardware/…/tube_collar.rs:64 · cylinder · via cut at hardware/…/tube_collar.rs:64
click: x=-2.551 y=1.322 z=-2.154
```

A face reads as a plane, a cylinder or a curved surface; an edge as straight, an arc, a circle
or a curve. On a solid that states no faces (an STL or a plain mesh) a face is the region under
the cursor, as the Mac app selects it: the flat region within 1° of the triangle's normal and
0.05 mm of its plane, or, when that is a single facet, the smooth region up to 30° creases; its
plane passes through the point clicked. An edge pick also states the two faces it
divides, each with its source records. The text is copied to the clipboard when the page allows
it, and always sent in the `pick` event.

`find` reads the same text back: plane and cylinder faces (on a solid without faces, the region
at the pick's click point), edges, circles, `face:` points,
`click:` points and `box:` lines are matched against the geometry within 0.5 mm, lit, framed,
and every solid standing between the camera and them turns to x-ray. `solid:` lines narrow the
search to those bodies.

## Events

| event | `detail` |
|---|---|
| `load` | `{digest, solids, triangles, bounds: {min, max}, format}`. `digest` is the SHA-256 of the file's bytes, as the command line prints it; the element shows its first 12 hex digits. |
| `select` | `{solid, index, triangles, bounds}`, or `{solid: null}` when cleared. |
| `pick` | `{text, pick, request, solid, face, sources, features, point, digest}`. `pick` is the typed object for the face or edge (`{kind: "cylinder", r, axis, dir}` and the like, points as `[x, y, z]`); `request` is everything the text holds; `face` is the face number, or both face numbers for an edge; `sources` is the face's source records, or `null` when the file carries none; `features` lists the named features holding the clicked triangle. |
| `find` | `{query, found, solids, missing}`. |
| `error` | `{message, src}`. The file could not be fetched or read. Nothing of it is shown. |

## Methods

| method | |
|---|---|
| `find(text, {az, el}?)` | As the `find` attribute. Returns the `find` event's detail. |
| `frame(names?)` | Frames the named bodies, or everything. |
| `loadBytes(bytes, {file, name, inputUnit}?)` | Decodes a `Uint8Array` or `ArrayBuffer` (`.mesh`, `.glb`, or `.stl`) directly without a network fetch. For an STL or GLB, set `inputUnit` to `mm`, `in` or `m` if the exporter used different units. |
| `only(names)` | Keeps the named bodies solid and turns the rest to x-ray. |
| `highlight(names)` | Lights the named bodies. |
| `xray(names)` | Turns the named bodies to x-ray. |
| `select(name)` | Selects a body, as a click does. |
| `clear()` | Drops selection, highlights, x-ray and pick marks. |
| `snapshot()` | The current view as a PNG data URL. |

Properties: `mode` (read and write), `digest`, `pick` (the last pick's detail).

## Files it refuses

The element never shows part of a file as if it were whole. A file it cannot read shows a
message that names what is wrong, for example
`cut.mesh: solid 'tube-collar-water': \`nrm\` array runs past the end of the file (needs bytes 34440..68880 of 67760)`,
and fires `error`. Refused: a truncated header or array, a version other than 2 or 3, an index
past its vertices, face ranges that overlap or run past the triangles, source records that do
not match the faces, malformed features, and GLBs with required extensions, outside buffers,
sparse or normalized accessors, or non-triangle primitives.

## Browser support

Current Chrome, Edge, Firefox and Safari (16.4 and later): it needs WebGL 2, module workers and
static class fields. Edge chains are computed in a module worker and on the page's own thread
where no worker can start. The SHA-256 uses Web Crypto on secure origins (HTTPS, `localhost`,
`127.0.0.1`) and a built-in implementation elsewhere.

## Tests

```
node --test web/viewer/tests/
```

Scene file decoding and every refusal, the pick text against the shared fixture byte for byte
and read back, the fitting functions on geometry built in the tests, and the regions of clicks
on the sample against `crates/render/fixtures/regions.json`, which the app's own test writes.

# File formats

`bomcad-io` reads each format below into one scene: named solids as triangle meshes in
millimetres, +Z up, right-handed. Every reader checks what it produced (indices in range,
finite coordinates, at least one triangle per solid, face ranges ascending and disjoint, one
source group per face) and refuses the file otherwise, naming the file and the construct. A
reader never skips part of a file silently.

`--units` and `--up` (`LoadOptions`) apply only where the file does not state its own unit or up
axis. The table says which.

| format | extensions | unit | up | options apply to |
| --- | --- | --- | --- | --- |
| flat scene file | `.mesh`, `.step.mesh` | mm (stated by the format) | +Z (stated) | nothing |
| glTF 2.0 | `.glb`, `.gltf` | metres (the glTF standard) | +Y (the standard) | unit and up, unless the file carries `asset.extras.bomcad` |
| STL | `.stl` | mm | +Z | unit and up |
| 3MF | `.3mf` | the model's `unit` attribute (default mm) | +Z | unit when the attribute is absent; up |
| OBJ | `.obj` | mm | +Z | unit and up |
| STEP | `.step`, `.stp` | mm (the helper converts) | +Z | up |

`Scene.digest` is the SHA-256 of the file's own bytes (for `.gltf`, of the JSON file only; for
STEP, of the STEP file).

## Reading only some solids

`outline(path)` returns the solid names, digest, units and header facts; `load_selected(path,
keep)` returns only the solids at the given indices of those names, in that order;
`bounds_selected(path, keep)` returns their world bounds.

- Flat scene file, versions 2 and 3: `outline` parses the header only; `load_selected` and
  `bounds_selected` read only the kept rows' arrays.
- Shared scene (version 4): `outline` reads the header and opens no asset; `load_selected` and
  `bounds_selected` open only the assets of the instances holding a kept entry.
- Every other format: the file is loaded whole, then the solids are selected.

## Reading one solid at a time

`stream(path)` opens a file: it digests the file and, for a scene file, reads its header. Then
`Stream::outline` gives the names, stated colours and header facts; `Stream::groups` gives runs
of solid indices best read together (a shared scene's instance, else each solid alone; runs may
be read on different threads); `Stream::read_many(indices, solid, each)` decodes each solid into
one `Solid` the caller reuses, places it, checks it as every reader does, and hands it on; and
`Stream::read(i)` reads one solid. Every whole-file read of a scene file (`load`, `decode`,
`load_selected`, `bounds_selected`) is built on this reader.

- Flat scene file: each array is read from the file straight into the solid's storage.
- Shared scene: each instance's asset is mapped into memory (read whole where mapping is not
  available), checked against its digest once per stream, and its entries decoded from it.
- Every other format: the file is read whole on first need; each solid is then handed out once
  and let go, and reading it again reads the file again.

## Flat scene file (`.mesh`, `.step.mesh`)

```
offset 0   u32 little-endian    H, the header length in bytes; 4 + H is a multiple of 4
offset 4   H bytes              the JSON header, UTF-8, padded with spaces to length H
offset 4+H                      the data: little-endian f32 and u32 arrays
```

Header:

```json
{
  "v": 3,
  "src": "…", "cut": {…}, "…": "…",
  "meshes": [
    {
      "name": "pump/2",
      "color": [0.8, 0.2, 0.1],
      "pos": [offset, count], "nrm": [offset, count], "idx": [offset, count], "fac": [offset, count],
      "col": [offset, count], "uv": [offset, count],
      "face_sources": [[{"src": "…", "op": "…", "via": {…}}], …],
      "features": [{"id": "…", "label": "…", "source": "…", "triangles": [[first, last], …]}, …]
    }
  ]
}
```

- `v`: 2 or 3 for this flat layout (read identically), 4 for a shared scene (below). Anything
  else is refused. The writer writes 3.
- Every other top-level key (`src`, `cut`, generator facts) is passed through as `Scene.meta`
  and written back.
- Each array is `[offset, count]`: `offset` is a byte offset from the start of the data
  (a multiple of 4), `count` is the number of 4-byte elements. An array that ends past the end
  of the file is refused.
  - `pos`: f32 x, y, z per vertex, millimetres. `count` is 3 × vertices.
  - `nrm`: f32 per-vertex unit normals; same count as `pos`. Required.
  - `idx`: u32, three per triangle, counter-clockwise seen from outside. A multiple of 3.
  - `fac`: u32 pairs `[first, last]`, inclusive triangle ranges, one per CAD face, ascending and
    disjoint. May be empty (`count` 0).
  - `col` (optional): f32 linear RGB per vertex; same count as `pos`.
  - `uv` (optional): f32 u, v per vertex; `count` is 2 × vertices.
- `color` (optional): linear RGB in 0–1 (a fourth component is ignored).

Every reader gives a solid whose per-vertex colours are all one colour that colour as its own,
multiplied into any colour it states, and keeps no per-vertex colours for it: a picture,
`convert` and the web viewer then show the solid's colour, with edges and finish to match.
- `face_sources` (optional): one list per face range, each a list of records (objects or
  `null`) saying what made the face. Its length must equal the number of face ranges.
- `features` (optional): named construction features, passed through as written.

The writer lays each solid's arrays out in the order `pos`, `nrm`, `idx`, `fac`, `col`, `uv`,
solid after solid, and writes the same bytes for the same scene.

### Shared scene (version 4)

A version 4 header names instances instead of arrays, and carries no data of its own:

```json
{"v": 4, "src": "…", "meshes": [
  {"name": "compressor", "asset": "<sha-256 hex>",
   "transform": [[r00, r01, r02, tx], [r10, r11, r12, ty], [r20, r21, r22, tz]],
   "entries": [{"name": "compressor/1", "color": [r, g, b]}, {"name": "compressor/2", "color": null}]}
]}
```

- `asset` is the SHA-256 of a version 2 or 3 flat scene file, stored as `<hash>.mesh`. Its
  rows are matched to `entries` in order (the counts must agree); each entry gives the solid's
  name and colour.
- `transform` (optional) is a row-major 3×4 placement applied to positions; normals take the
  inverse transpose; a mirroring placement reverses triangle winding.
- Assets are looked for in each directory of `BOMCAD_ASSETS` (colon-separated), then in
  `.cache/meshes/scene-assets` in the scene file's directory and each directory above it. A
  missing asset is an error naming its hash. An asset whose bytes do not hash to its name is
  refused. Nothing is fetched over the network.

## glTF 2.0 (`.glb`, `.gltf`)

Read:

- The default scene (`scene`, else the first), else every node that is no node's child.
  Node transforms (`matrix` or translation/rotation/scale) are applied down the hierarchy.
- One solid per node that has a mesh. All TRIANGLES primitives of that mesh become one solid:
  - a single primitive is kept exactly as written;
  - several primitives each become one CAD face range, in primitive order, and positions that
    are exactly equal after the node transform are welded so a closed part is a closed solid;
    normals are then recomputed, area-weighted.
- Name: the node's name, else the mesh's name, else `node-<index>`. A name that more than one
  solid would get becomes `name/1`, `name/2`, … in reading order.
- Indexed (u8, u16 or u32 indices) and non-indexed triangles; f32 positions; optional f32
  normals (area-weighted normals are computed when absent); `COLOR_0` and `TEXCOORD_0` as f32
  or normalized u8/u16; interleaved buffer views (`byteStride`).
- Buffers from the GLB binary chunk, base64 `data:` URIs, or files beside a `.gltf`.
- Colour: the material's `baseColorFactor` (linear). When a merged mesh's primitives differ in
  colour, per-vertex colours are kept as well.
- Required extensions that only affect materials or lights (`KHR_materials_*`,
  `KHR_texture_transform`, `KHR_lights_punctual`) are accepted.
- Units: the standard's metres, unless `asset.extras.bomcad` states millimetres or the caller
  says otherwise (`--units`, a project's `[files] units` or `[scenes]` entry). Many CAD tools
  write millimetres into a glTF without saying so; `unstated_gltf_extent(path)` reads the longest
  side of what such a file holds from its JSON alone (each position accessor's `min` and `max`,
  placed by its nodes), and a project reports a glTF longer than 10 m read as metres as a problem
  that asks for its unit ([`PROJECT.md`](../project/PROJECT.md)). Nothing is guessed.

Refused, naming the feature and the mesh or node: primitive modes other than 4 (points,
lines, strips, fans), Draco (`KHR_draco_mesh_compression`), meshopt (`EXT_meshopt_compression`
and other bufferView extensions), quantized or normalized positions and normals
(`KHR_mesh_quantization`), sparse accessors, morph targets, skins, node extensions such as
`EXT_mesh_gpu_instancing`, any other required extension, `extras.bomcad` on one of several
primitives, and buffer URIs that are not local files.

### What `write_glb` writes

- One node and one mesh per solid, both named by the solid; one primitive per mesh with
  `POSITION`, `NORMAL`, optional `COLOR_0` and `TEXCOORD_0`, and u32 indices.
- Mesh data stays in millimetres, +Z up. One root node, `bomcad`, carries scale 0.001 and the
  rotation −90° about X (quaternion `[-0.7071068, 0, 0, 0.7071068]`), so a viewer that follows
  the standard shows the model upright at true size.
- Colour: a material per coloured solid, `baseColorFactor` `[r, g, b, 1]` (linear),
  metallic 0, roughness 0.6.
- Each primitive's `extras.bomcad`:

  ```json
  {"faces": [[first, last], …], "face_sources": [[record, …], …] | null, "features": [ … ]}
  ```

  These are the solid's face ranges, face sources and features exactly as in the scene. The
  reader also accepts the same block on the mesh (`meshes[i].extras.bomcad`), where it wins
  over per-primitive faces.
- `asset.extras.bomcad`:

  ```json
  {"version": 1, "units": "mm", "up": "+Z", "digest": "<digest of the scene written>", "meta": { … }}
  ```

  `meta` is the scene's header facts. When this block is present the reader ignores `--units`
  and `--up`, since the file states its frame, and reads back the same names, triangles,
  normals, faces, sources and features that were written.
- The same scene gives the same bytes.

## STL (`.stl`)

- Binary when the file is exactly 84 + 50 × (triangle count) bytes, else ASCII when it begins
  with `solid`. The facet normals and the attribute bytes are not used.
- One solid, named by the file stem (`motor.stl` → `motor`). Corners with exactly equal
  coordinates are welded (`-0` equals `0`) so a closed shell is closed; normals are computed,
  area-weighted.
- Refused: a binary file whose size disagrees with its triangle count, an ASCII facet without
  three vertices, unknown ASCII keywords, an empty file.

## 3MF (`.3mf`)

- The zip container; the model part named by `_rels/.rels` (else `3D/3dmodel.model`). A
  container with no model part is refused.
- Objects with `<mesh>` (vertices and triangles) or `<components>`; build items and components
  with their `transform`s (3MF's 12-number row-vector form); the production extension's
  `p:path` on components and build items, which points into other model parts of the same
  container (Bambu Studio and OrcaSlicer projects use it).
- One solid per mesh reached from each build item. Name: the build item's object's `name`, else
  `object-<id>`; repeated names become `name/1`, `name/2`, ….
- Unit: the root model's `unit` (`micron`, `millimeter`, `centimeter`, `inch`, `foot`,
  `meter`), recorded in `meta.unit`. A micron file is scaled to millimetres and reported as
  millimetres. Model `<metadata>` goes into `meta.metadata`.
- Colour: the object's `pid`/`pindex` into `<basematerials>` `displaycolor` or the materials
  extension's `<m:colorgroup>` `<m:color color>` (sRGB, converted to linear). A triangle's own
  `pid` and `p1`/`p2`/`p3` colour its corners, over the object's colour; where triangles meeting
  at a vertex differ, the vertex is split and the solid keeps per-vertex colours.
- Normals are computed, area-weighted.
- Refused: required extensions other than production and materials (for example beam lattice
  or slices), mesh contents other than vertices and triangles, references to missing objects
  or parts, component cycles.

## OBJ (`.obj`)

- `v` (optionally with a weight of 1 or a trailing RGB colour), `f` with `v`, `v/vt`, `v//vn`
  or `v/vt/vn` corners and positive or negative (relative) indices. Polygons are
  fan-triangulated.
- Each `o` or `g` name starts or reopens a solid of that name; faces before any `o`/`g` belong
  to a solid named by the file stem. Groups with no faces hold no geometry and make no solid.
- Colour: a vertex's trailing RGB, else the `Kd` of the material its face uses (`usemtl`, from
  the `.mtl` files `mtllib` names, beside the OBJ; a library that cannot be read colours
  nothing). Both are sRGB, converted to linear. A group's vertices without either take white
  when others in the group have a colour.
- `vn`, `vt`, `vp`, `s` are accepted and not used: normals are computed, area-weighted.
- Refused: `l` and `p` (lines and points), free-form statements (`cstype`, `curv`, `surf`, …),
  any other unknown statement, indices out of range.

## STEP (`.step`, `.stp`)

STEP holds exact surfaces, so it is converted to a flat scene file first, by a converter the
host registers with `set_step_converter` (the `StepConverter` trait: `version` and
`convert(step, out)`). Both converters run the same JavaScript, [`step/convert.cjs`](../../step/convert.cjs),
over OpenCascade compiled to WebAssembly; [`step/README.md`](../../step/README.md) says what it
keeps (product names, assembly placement, colours, millimetres, one face range per B-rep face).

- **Unless a host registers one**, as on the command line, the converter is `NodeConverter`: it
  runs `node <helper> <file> --out <scene>`, where the helper is `step/import.mjs`, found from
  `BOMCAD_STEP_HELPER`, else beside or above the bomcad executable's directory, else in or above
  the current directory. When Node or the helper is missing, or the helper fails, the error says
  what is missing and how to supply it (the helper's last lines of stderr are included). Nothing
  is cached: each read converts.
- **The Mac app** registers its own through `bc_engine_set_step_converter` (`bomcad.h`): the
  same script under JavaScriptCore, with the engine's cache directory.

With a cache directory, each conversion is kept as `<cache>/step/<key>.mesh`, the key a digest
of the STEP file's SHA-256 and the converter's version: a file converts once, again when its
bytes or the converter change, and a refusal is not kept. Conversions run one at a time across
the process, whoever asks (a stage, a thumbnail, a details pane); with a cache, a second
request for a file being converted waits for it and reads the kept result. The cache is kept
under `STEP_CACHE_BYTES` (2 GiB): after each conversion, and when the engine starts, the least
recently used conversions are deleted until the rest fit (`trim_step_cache`); reading a kept
conversion marks it used. The converter's scene is checked as any
flat scene file is. Names, faces and face sources are whatever the converter writes;
`Scene.format` is `step` and the digest is the STEP file's.

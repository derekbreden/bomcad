# pump-mount: a sample project with a catalog

A pump bolted to an L-bracket on a base plate, under a cover. It holds one of each thing a
project folder can hold ([`PROJECT.md`](https://github.com/derekbreden/bomcad/blob/main/crates/project/PROJECT.md)), and it is the app's
built-in sample (**Open the Sample**). The formats it uses are also printed by `bomcad reference`,
and by the app's `reference` tool for a connected agent.

| File | What |
| --- | --- |
| [`bomcad.toml`](bomcad.toml) | Name, id, the default scene, where guides are, and two fits. |
| [`parts.json`](parts.json) | The catalog: one assembly, three made parts, two bought parts, one tool; a bom with quantities and `solids`. |
| [`cad/pump-mount.mesh`](cad/pump-mount.mesh) | The assembly: `base`, `bracket`, `pump`, `screw-1`, `screw-2`, `cover`. |
| [`cad/bracket.stl`](cad/bracket.stl) | The bracket alone. |
| [`prints/bracket.gcode.3mf`](prints/bracket.gcode.3mf) | The bracket sliced by Bambu Studio standing on its foot: 0.28 mm layers, PETG, walls and 15% infill. |
| [`bomcad.rules.toml`](bomcad.rules.toml) | Three rules: a clearance, no interference, and a trial move. |
| [`changes/`](changes) | One recorded change with two pairs of before and after pictures. |
| [`docs/assembly.pdf`](docs/assembly.pdf) | A one-page assembly guide, with its facts in `assembly.pdf.json`. |

World frame: millimetres, +Z up; the base plate's lower corner is the origin.

## Designed numbers

| | parts | designed |
| --- | --- | --- |
| clearance, fit `pump-on-bracket` (fixed, 0.05 to 0.30) | `pump` ↔ `bracket` | **0.20 mm**: pump end x 50.2, upright face x 50 |
| clearance, fit `cover-over-pump` (clear, 0.5 and up) | `cover` ↔ `pump` | **1.50 mm**: pump top z 47, cover underside z 48.5 |
| free travel along +X | `pump` | nothing in its way for 20 mm |
| volumes | `base`, `bracket` | 30 000 mm³ and 12 720 mm³ |

Faces that touch by design: the bracket foot on the plate, the screw heads on the foot, the cover
on the top of the upright (z 48.5).

## Rebuilding

```sh
python3 pump_mount.py
```

The script needs only Python 3. It writes the assembly (`cad/pump-mount.mesh`, a flat scene file
with each part's colour, in millimetres with +Z up), the bracket alone (`cad/bracket.stl`) and the
guide (`docs/assembly.pdf`); every dimension is a named constant at its top. To change the
design, edit a constant (the bracket's foot is `FOOT_T`, 4 mm) and run the script again: the app
and `bomcad` see the new files at once. The slice in `prints/` is not remade; the print check then
says it was sliced from an older model and how to slice it again.

The print is a real slice of `cad/bracket.stl` by Bambu Studio 02.08.02.61's command line, with
its stock profiles `Bambu Lab A1 mini 0.4 nozzle`, `0.28mm Extra Draft @BBL A1M` and `Bambu PETG
Basic @BBL A1M 0.4 nozzle` on the Textured PEI Plate, made as
[`PRINT.md`](https://github.com/derekbreden/bomcad/blob/main/crates/print/PRINT.md#test-file) makes the print crate's test file: each
preset merged with its parents into one file, the plate set with `"curr_bed_type": "Textured PEI
Plate"` in the process file, then, in a scratch folder with an empty data folder:

```sh
BambuStudio --datadir "$PWD/data" \
  --load-settings "machine.json;process.json" --load-filaments "filament.json" \
  --arrange 1 --orient 0 --ensure-on-bed --slice 0 \
  --outputdir "$PWD/out" --export-3mf bracket.gcode.3mf bracket.stl
```

The change's pictures are drawn from the assembly before and after it in the app's studio look:
pair 1 from the thumbnails' camera, with `bomcad -s SCENE render OUT.png --stage --cam 1,-1.25,0.8
--size 480x360`, and pair 2 close on the foot from the side, with `--cam 0,-1,0 --target 16,30,7.5
--span 8 --hide pump,cover` in place of the camera; `python3 pump_mount.py --before before.mesh`
writes the assembly as it was before.

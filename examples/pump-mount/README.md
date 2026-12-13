# Pump mount

![A vented cover above a diaphragm pump, a printed bracket and a counterbored base plate](changes/2026-12-10-0930-thicker-foot/1-after.png)

Choose **File → Open the Sample** in bomcad. In **Checks**, open **Pump bolted to the bracket**
to see the 0.20 mm gap. In **Changes**, compare the 3 mm and 4 mm bracket feet. The
[illustrated assembly guide](docs/assembly.pdf) shows how the parts go together. In
**Materials**, see what a pump mount costs and what the stock covers.

## Costs and stock

The sellers, part numbers and links are invented for the sample; every link goes to
`example.com`. Prices are in US dollars and an hour of work costs $40.

| Part | Bought as | Unit cost | Labor | On hand |
| --- | --- | --- | --- | --- |
| Pump mount | Put together here | | 12 min | |
| Base plate | Machined to order, $18.50 | $18.50 | 3 min | 3 |
| Bracket | Printed here from 9 g of PETG | | 5 min | 1 |
| Pump | $24.00 | $24.00 | | 2 |
| Screw, M4 × 10 | Box of 50, $4.20 | $0.084 | | 3, an estimate |
| Cover | Cut and bent to order, $9.75 | $9.75 | 2 min | 1, and 4 on order |
| PETG filament | 1 kg spool, $22.00 | $0.022 a gram | | not weighed |

One pump mount costs $52.62 in parts and takes 22 minutes ($14.67 of work). The stock covers
one build: the bracket on the shelf means no filament is needed. Set the build to 2 and the
plan prints a second bracket from 9 g of filament whose spool was never weighed, so it orders
a spool; it needs one more screw than the 3 counted, so it orders a box of 50; and it needs
one more cover, which the 4 on order cover. **Copy order list** in the inspector gives the
two order lines, $26.20, by seller.

## Measurements

The model uses millimetres, with +Z up and the origin at the lower corner of the base plate.

| Feature | Design | Measurement |
| --- | --- | --- |
| Pump to upright | 0.05 to 0.30 mm | **0.20 mm** between x = 50 and x = 50.2 |
| Cover over pump | At least 0.50 mm | **1.50 mm** between z = 47 and z = 48.5 |
| Pump removal | 20 mm along +X | Clear at all 10 test positions |
| Base plate | 100 × 60 × 5 mm with four counterbores and rounded corners | 29,059 mm³ |
| Printed bracket | 40 × 40 × 43.5 mm with a 4 mm foot | 12,720 mm³ |

The foot rests on the plate, the screw heads sit on the foot and the cover touches the top
of the upright. The assembly shows screw heads only. The pump, including its fittings, is
one solid.

## Try a design change

Choose **File → Save a Copy of the Sample…**. In the copy, open **Bracket** in **3D**
so bomcad keeps that version. In [`pump_mount.py`](pump_mount.py), change `FOOT_T` from `4.0` to `6.0` and run
`python3 pump_mount.py` in the copy. Python 3 rebuilds the assembly, bracket STL and
[illustrated guide](docs/assembly.pdf) without any additional packages.

Use **Compare** to see the thicker foot. In **Checks**, the print needs a fresh slice because
the supplied file was sliced with a 4 mm foot. Set `FOOT_T`
back to `4.0` and rerun the script to restore the original model.

## Project files

| File | Contents |
| --- | --- |
| [`bomcad.toml`](bomcad.toml) | Project name, ID, default scene, guide paths, currency and labor rate, and two fits |
| [`parts.json`](parts.json) | One assembly, three made parts, three bought parts and one tool, with bill of materials, solid names, sellers and prices, and minutes of work |
| [`stock.json`](stock.json) | What is on hand, on order and where it is kept |
| [`cad/pump-mount.mesh`](cad/pump-mount.mesh) | Six coloured solids named `base`, `bracket`, `pump`, `screw-1`, `screw-2` and `cover` |
| [`cad/bracket.stl`](cad/bracket.stl) | The bracket alone |
| [`prints/bracket.gcode.3mf`](prints/bracket.gcode.3mf) | PETG bracket sliced upright on its foot with 0.28 mm layers and 15% infill |
| [`bomcad.rules.toml`](bomcad.rules.toml) | Cover clearance, interference and pump removal checks |
| [Recorded change](changes/2026-12-10-0930-thicker-foot/) | Two pairs of before and after views |
| [Assembly guide](docs/assembly.pdf) | One page with an exploded view and six steps, indexed by [its metadata](docs/assembly.pdf.json) |

The [project format](https://github.com/derekbreden/bomcad/blob/main/crates/project/PROJECT.md)
is also available from `bomcad reference` and the app's `reference` tool for connected agents.

## Reproduce the print

Bambu Studio 02.08.02.61 sliced the bracket on the Textured PEI Plate with its stock
`Bambu Lab A1 mini 0.4 nozzle`, `0.28mm Extra Draft @BBL A1M` and
`Bambu PETG Basic @BBL A1M 0.4 nozzle` profiles. Follow the
[preset preparation steps](https://github.com/derekbreden/bomcad/blob/main/crates/print/PRINT.md#test-file)
to merge each preset with its parents. Set `"curr_bed_type": "Textured PEI Plate"` in the
process file. Run the command in a scratch folder with the three settings files, the STL
and an empty data folder.

```sh
BambuStudio --datadir "$PWD/data" \
  --load-settings "machine.json;process.json" --load-filaments "filament.json" \
  --arrange 1 --orient 0 --ensure-on-bed --slice 0 \
  --outputdir "$PWD/out" --export-3mf bracket.gcode.3mf bracket.stl
```

## Reproduce the change views

[The assembly](changes/2026-12-10-0930-thicker-foot/1-after.png) and
[the close view of the foot](changes/2026-12-10-0930-thicker-foot/2-after.png)
use the cameras in [the view definitions](changes/2026-12-10-0930-thicker-foot/views.json).
With the stock dimensions, run these commands from the project folder.

```sh
out=$(mktemp -d)
python3 pump_mount.py --before "$out/before.mesh"
for phase in before after; do
  scene=cad/pump-mount.mesh
  if [ "$phase" = before ]; then scene="$out/before.mesh"; fi
  bomcad -s "$scene" render "$out/1-$phase.png" --stage --size 480x360 \
    --cam 1,-1.25,0.8 --target 50,30,16 --span 50
  bomcad -s "$scene" render "$out/2-$phase.png" --stage --size 480x360 \
    --cam 0,-1,0 --target 16,30,6.5 --span 8 --hide pump,cover
done
printf '%s\n' "$out"
```

The bundled PNGs use lossless compression. On a Mac with Xcode, run
`xcrun pngcrush -q "$out/1-after.png" "$out/compact.png"` for the same encoding.

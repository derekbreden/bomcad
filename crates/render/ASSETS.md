# Assets embedded in bomcad-render

Every file below is compiled into the crate with `include_bytes!` or `include_str!`.

| File | What it is | Licence |
| --- | --- | --- |
| `assets/fonts/BomcadMono-Regular.ttf` | Bomcad Mono Regular: the text of a look's legend, ticks and scale bar | SIL Open Font License 1.1, text in [`assets/fonts/OFL.txt`](assets/fonts/OFL.txt) |
| `assets/fonts/BomcadMono-Bold.ttf` | Bomcad Mono Bold: titles, labels and callouts | SIL Open Font License 1.1, text in [`assets/fonts/OFL.txt`](assets/fonts/OFL.txt) |
| `assets/materials.json` | The default material table: the colour of a solid that states none, and the finish of a few stock colours | Part of this crate (MIT) |

Bomcad Mono is a modified version of IBM Plex Mono (Copyright 2017 IBM Corp., with Reserved
Font Name "Plex"): the Latin subset, in TrueType, under a name of its own as the licence
requires of a modified version. The glyphs and metrics are IBM's. The subset has no `→`, `≈`
or `Δ`; the overlay draws those as `->`, `~` and `d`.

The studio light a surface reflects is not an image: `src/shaders/env.wgsl` builds it from a
list of lit panels when the renderer starts, so no environment map ships with the crate.

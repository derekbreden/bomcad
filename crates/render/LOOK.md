# Look: pictures of a scene

`bomcad render SCENE OUT.png [flags]` draws a scene on the GPU (Metal on a Mac, Vulkan
elsewhere; Mesa's lavapipe on a machine with none) and writes a PNG. `bomcad-render`, this
crate's own program, takes the same arguments. Every example below runs on the scene in this
repository, `examples/scenes/tube-collar.mesh`, whose two bodies are `tube-collar-water` and
`tube-collar-water-word`.

Body names are comma-separated `*` and `?` globs over whole body names; the solids `pump/1` and
`pump/2` are one body, `pump`. A pattern that matches no body is an error that names the
nearest bodies, and no picture is written.

Each picture prints `wrote OUT ...` and what it answered; `--json` (or the report `cli::run`
returns) gives the camera with its view-projection, the bodies in each role, the milliseconds
each stage took, and the scene's digest.

## Scene and output

| Flag | Meaning | Example |
| --- | --- | --- |
| `OUT.png` | The PNG written. | `bomcad render examples/scenes/tube-collar.mesh /tmp/collar.png` |
| `--jobs FILE\|-` | A JSON array of jobs, from a file or standard input. A job's keys are these flags' names (`"no-ground": true`); a value is the flag's text (`"clip": "y:5,20"`) or its JSON form (`"clip": {"axis": "y", "lo": 5, "hi": 20}`). A key a job leaves out takes the flag's value. | `echo '[{"out": "/tmp/a.png"}, {"out": "/tmp/b.png", "view": "top"}]' \| bomcad render examples/scenes/tube-collar.mesh --jobs - --size 800x600` |
| `--list` | Every body, its solid count and its box; draws nothing. | `bomcad render examples/scenes/tube-collar.mesh --list` |
| `--twin OUT LEFT RIGHT` | Joins two PNGs side by side, unresized, top-aligned. Needs no scene. | `bomcad-render --twin /tmp/both.png /tmp/a.png /tmp/b.png` |
| `--size WxH` | Pixels, 16 to 8192 a side, at most 4096² in all. Default 1600x1200, 1400x1100 with `--look`. | `... /tmp/s.png --size 800x600` |
| `--bg COLOUR` | Background, `#rrggbb` or `#rgb`. Default `#1a1a2e`. | `... /tmp/s.png --bg '#ffffff'` |
| `--transparent` | A real alpha channel instead of the background. | `... /tmp/s.png --transparent` |
| `--trim` | Crop to what differs from the background, then fit the long side inside 1600 px. | `... /tmp/s.png --trim` |
| `--no-ground` | No contact shadow under the model. | `... /tmp/s.png --no-ground` |
| `--no-fog` | No fade with distance. | `... /tmp/s.png --no-fog` |
| `--stage` | Use the app's studio lighting, fine feature edges and amber selection (`#FFB224`). The backdrop runs from `#FCFDFD` at the top centre through `#EFF3F5` to `#DDE5EA` at the corners. Set `--bg` to replace it and `--no-ground` to remove the floor shadow. | `... /tmp/s.png --stage --select tube-collar-water-word` |
| `no-edges` (jobs only) | `true`: no feature edges, even where `--stage` draws them. A View's `edges: false` becomes this. | `echo '[{"out": "/tmp/n.png", "stage": true, "no-edges": true}]' \| bomcad render examples/scenes/tube-collar.mesh --jobs -` |

## Camera

The camera looks at the centre of the framed box from `1,-1,1`, +Z up, unless a flag says
otherwise. +Z is up, -Y is the front, +X is right.

| Flag | Meaning | Example |
| --- | --- | --- |
| `--view NAME` | `right`, `left`, `front`, `back`, `top`, `bottom` or `iso`. `top` puts the front (-Y) at the top of the frame. | `... /tmp/s.png --view top` |
| `--views A,B,...` | A frame per view, each written beside OUT as `<out>.<view>.png`. | `... /tmp/s.png --views top,front,right` (writes `s.top.png`, `s.front.png`, `s.right.png`) |
| `--orbit a:from,to,step[,elev]` | A sweep about x, y or z, a frame per step as `<out>.<a><deg>.png`; a full turn does not repeat its first frame. Repeatable. | `... /tmp/s.png --orbit z:0,360,90 --size 400x300` |
| `--cam x,y,z` | The direction from the target to the camera; any length. | `... /tmp/s.png --cam -1,-2,0.5` |
| `--up x,y,z` | The camera's up. | `... /tmp/s.png --view front --up 1,0,0` |
| `--target x,y,z` | The point looked at, in mm. | `... /tmp/s.png --target 0,0,0` |
| `--zoom R` | Camera distance in radii of the framed box (3 posed, 2.5 in a look). | `... /tmp/s.png --zoom 5` |
| `--span MM` | Orthographic half-height in mm; implies `--ortho`. | `... /tmp/s.png --span 8 --view right` |
| `--distance MM` | Camera distance from the target, overriding `--zoom`. | `... /tmp/s.png --distance 200` |
| `--ortho` | An orthographic camera, framed off the box with a margin. | `... /tmp/s.png --ortho --view front` |
| `--frame posed\|look` | Frame off the whole model (`posed`, the default) or off the solid set (`look`, the default with `--look`). | `... /tmp/s.png --frame look --only tube-collar-water-word` |
| `--margin M` | The orthographic frame's margin over the framed radius (1.1 posed, 1.15 look). | `... /tmp/s.png --ortho --margin 2` |
| `--depth x,y,z:r` | The sphere the near and far planes are fitted to, so several pictures share them. | `... /tmp/s.png --depth 0,15,0:100` |

## Bodies

A body takes the first role that names it, in this order: `hide`, `highlight`, `ghost`,
`shell`, `xray`, then `only`; a body none of them names is solid, or takes `--context` once
`--only` names a subject.

| Flag | Meaning | Example |
| --- | --- | --- |
| `--solid` | Opaque surfaces, which every body has by default. | `... /tmp/s.png --solid` |
| `--only GLOBS` | These bodies drawn solid; the rest take `--context`. Labels default on. | `... /tmp/s.png --only tube-collar-water-word` |
| `--context ROLE` | What the bodies `--only` leaves out become: `ghost` (the default), `xray`, `shell`, `solid`, `hide`, or `drop` (out of the picture, the framing and the shadow). | `... /tmp/s.png --only tube-collar-water-word --context xray` |
| `--xray GLOBS` | Faint faces and feature edges. `*` is every body. | `... /tmp/s.png --xray tube-collar-water` |
| `--ghost GLOBS` | Feature edges alone, faint. | `... /tmp/s.png --ghost tube-collar-water` |
| `--shell GLOBS` | A faint shell, no edges. | `... /tmp/s.png --shell tube-collar-water` |
| `--hide GLOBS` | Not drawn; still part of the framing and the shadow. | `... /tmp/s.png --hide tube-collar-water-word` |
| `--highlight GLOBS` | Drawn opaque in the selection amber. | `... /tmp/s.png --highlight tube-collar-water-word` |
| `--select GLOBS` | The selection amber over the frame, through everything: bright edges and a faint shell. | `... /tmp/s.png --select 'tube-collar-water-*'` |
| `--tint` | A distinct hue for each solid body, handed out in name order. On with `--look`. | `... /tmp/s.png --tint` |
| `--no-tint` | Each body in its own colour, in a look too. | `... /tmp/s.png --look --no-tint` |
| `--edges` | Feature edges on the solid bodies too: the CAD face boundaries the scene states, else 30° creases. | `... /tmp/s.png --edges` |
| `materials` (jobs only) | Presentation materials: `[{"names": [GLOBS], "color", "roughness", "metalness", "opacity", "side", "unlit", "tone_mapped", "depth_write", "order", "clearcoat", "clearcoat_roughness", "vertex_colors", "texture", "cap", "wipe", "edges"}]`; the last matching row wins. `cap` is the colour a section's cut of those solids is filled with; `wipe` (`before` or `after`) draws those solids only left or right of the job's `wipe` divider; `edges: false` leaves their feature edges out. | `echo '[{"out": "/tmp/m.png", "materials": [{"names": ["tube-collar-water"], "color": "#d0d0d0", "roughness": 0.3}]}]' \| bomcad render examples/scenes/tube-collar.mesh --jobs -` |
| `wipe` (jobs only) | Where a wipe's divider stands across the picture, from 0 (left) to 1. Materials with `wipe: before` are drawn left of it, those with `wipe: after` right of it, the rest on both sides: two versions of a model from one camera. | `echo '[{"out": "/tmp/w.png", "wipe": 0.5, "materials": [{"names": ["tube-collar-water"], "wipe": "before"}, {"names": ["tube-collar-water-word"], "wipe": "after"}]}]' \| bomcad render examples/scenes/tube-collar.mesh --jobs -` |
| `moved` (jobs only) | `{"names": [GLOBS], "by": [x, y, z]}`: those solids drawn moved by the translation, mm; their boxes move with them for framing and the shadow. A pick still finds them where the file puts them. | `echo '[{"out": "/tmp/m.png", "moved": {"names": ["tube-collar-water-word"], "by": [0, 0, 20]}}]' \| bomcad render examples/scenes/tube-collar.mesh --jobs -` |

A solid that states no colour uses satin aluminium (`#A6B0B9`) on the stage and the default
material colour elsewhere. The material table (`assets/materials.json`) also gives the finish
of a few stock colours. A solid whose
colours vary over its vertices (a multi-colour 3MF, glTF `COLOR_0`) is drawn in them, multiplied
into its own colour.

## Cuts

| Flag | Meaning | Example |
| --- | --- | --- |
| `--clip a:lo,hi` | Keep geometry with world coordinate `a` in `[lo, hi]`; the cut faces are left open. Repeatable. | `... /tmp/s.png --clip y:5,20` |
| `--section x,y,z:nx,ny,nz` | Cut by the plane through the point, removing the side the normal points to; each solid's cut is filled flat in its colour taken most of the way to a steel blue-grey (amber for a highlighted body). | `... /tmp/s.png --section 0,15,0:1,0,0 --view right` |

## The look and what it answers

| Flag | Meaning | Example |
| --- | --- | --- |
| `--look` | Framed on the solid set, a hue per body, feature edges, the legend, labels (with `--only`), a millimetre grid with numbered ticks (orthographic) and a scale bar measured through the projection; 1400x1100. | `... /tmp/s.png --look` |
| `--annotate` | The legend and scale bar without the rest of the look. | `... /tmp/s.png --annotate` |
| `--label`, `--no-label` | Callout labels on the solid bodies, leader-lined to each body's centre. | `... /tmp/s.png --annotate --label` |
| `--grid`, `--no-grid` | The millimetre grid on the two axes least along the view. | `... /tmp/s.png --annotate --grid` |
| `--title TEXT` | The legend's first line. Default: the scene's file name. | `... /tmp/s.png --look --title 'tube collar, as exported'` |
| `--caption TEXT` | A line added to the legend. Repeatable. | `... /tmp/s.png --look --caption 'wall 1.5 mm' --caption 'printed upright'` |
| `--pick x,y` | Click a pixel: the body, solid, point, distance and CAD face (with what made it, when the scene records it) under it; the body lights amber. Repeatable. | `... /tmp/s.png --view top --pick 800,600` prints `pick 800,600 px -> tube-collar-water at 0,15,7.05, 38.47 mm from the eye` |
| `--ray x,y,z:dx,dy,dz[,limit]` | The run from a point to the first surface of any body, up to `limit` mm (400). Repeatable. | `... /tmp/s.png --ray 0,15,30:0,0,-1` prints `ray 0,15,30 -> 0,0,-1  22.95 mm to tube-collar-water` |
| `--gap A,B` | The gap between two bodies' boxes, on the axis where they stand apart by the least, or that they overlap on every axis. Repeatable. | `... /tmp/s.png --gap tube-collar-water,tube-collar-water-word` |
| `--near BODY` | The body in amber and every body whose box comes within `--within` mm, solid and ranked nearest first (box distance, not surface); a neighbour larger than the frame is drawn in x-ray. | `... /tmp/s.png --near tube-collar-water-word --within 5` |
| `--within MM` | How far `--near` reaches. Default 25. | (as above) |
| `--vs A,B` | Each body framed on itself at one shared span, the two frames joined side by side so a millimetre is the same length in both. | `... /tmp/s.png --vs tube-collar-water,tube-collar-water-word` |

## The live stage

The app's stage (`viewport.rs`, driven through `crates/ffi`) and `bomcad render --stage` share the
same renderer. When a View (`crates/link/LINKS.md`) opens without a camera, the app fits the
projected bounds of the bodies with a little extra room below the part for the tools. The
resulting View records that camera. In Dark Mode the app uses a graphite backdrop (`#333A42`,
`#252B31`, `#181D22`) for the window and its pictures. The appearance stays out of the link.

Small assemblies cast shadows from the overhead light onto each other and the floor. Wipe
comparisons and scenes above 250,000 triangles or 256 solids skip that depth pass and keep
the broad floor shadow. Picking never runs the lighting pass. Worker threads upload a model
once and all stages showing that file share it (`model.rs`). A pick reads the solid it lands on
back from the file (`probe.rs`).

`bomcad render` draws from the same models (`Renderer::on` the engine's stage): the file is read
a solid at a time onto the GPU, shared with any stage that shows it, and let go after the picture
unless a stage still shows it or it fits the stage's idle budget. A job with `--pick` or `--ray`
reads the scene whole instead, since both cast through its triangles on the CPU, and so does
`bomcad-render`, which draws in its own process. Thumbnails (`thumb.rs`) are drawn on an
off-screen stage over the same models.

### Adding a layer

A stage is layers that share its camera, its depth buffer and its frame. The model is drawn
by the stage itself; a print's toolpaths and a fit's clearance patches are layers added to it:

1. Implement `gpu::Layer` for the layer: `draw(phase, pass, kit)` records its draws into the
   stage's render pass for each `gpu::Phase` (`Opaque` after the model's opaque surfaces and
   edges, `Transparent` after the contact shadow and the model's transparent surfaces,
   `Overlay` last). `animating()` says whether it is moving (a print playing).
2. Make its pipelines once, from `kit.gpu`: target `gpu::COLOR` with `gpu::SAMPLES` samples and
   depth `gpu::DEPTH`, group 0 laid out as `kit.gpu.frame_layout()` (the view, the camera,
   the clip planes, the materials, `shaders/common.wgsl`), any other group the layer's own.
   Bind `kit.frame` as group 0 in `draw`; the stage binds its own groups again after.
3. To change what the stage draws of its model (roles, materials, a section, `moved`), implement
   `adjust(job)`: it runs on every frame's job and leaves the View the stage writes back alone.
4. Hand it to the stage: `Viewport::set_layers(vec![Arc::new(layer)])`. The stage draws it in
   every frame, on screen and in `png`, and keeps drawing while it is `animating()`.

A layer writes depth in `Opaque`, so the model and the layer hide each other where they
should; in `Transparent` and `Overlay` it blends over what is drawn.

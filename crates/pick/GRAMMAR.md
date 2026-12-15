# Pick grammar, version 1

```
file: pump-mount.mesh
solid: bracket
face: plane · n x=0.000 y=0.000 z=1.000 · thru x=30.000 y=30.000 z=9.000
```

These three lines are what a 3D view copies when a person clicks the flat face of the sample
pump mount's bracket that its screws sit on:

- `file:` is the model the click was made on.
- `solid:` is the part clicked.
- `face:` is the face itself: flat (`plane`), facing straight up (`n`, its normal, is +Z), and
  passing through the point clicked, 30 mm, 30 mm and 9 mm from the model's origin.

A pick is a line of text that locates geometry: a straight edge, an arc, a circle, a plane, a
cylinder, a curved face, a point, a face at a point, or a box. A 3D view writes picks when a
person clicks geometry and copies; an agent reads them, composes its own, and turns them into
links that light the same spot in the view.

A pick locates geometry. It does not say what the geometry means: whether a face is a seal, a
datum or a mistake is a question for whoever reads the pick.

## Frame and units

Every coordinate and length is in millimetres, in the world frame: +Z up, right-handed. A point
is written `P` = `x=N y=N z=N`.

## Numbers

A writer prints every coordinate and length with exactly three decimals, rounding half away
from zero on the number's exact binary value (`0.0625` → `0.063`, `-0.0625` → `-0.063`,
`1.0005` → `1.000` because its binary value lies below the half). `-0.000` is written `0.000`.

Angles in a `view:` line are degrees, rounded the same way, then written without trailing zeros
or a bare point: `-70`, `12.5`, `0`.

A writer refuses a number that is not finite or whose size exceeds 1e9 mm.

A reader accepts any plain decimal: an optional sign, digits, and an optional point followed by
digits (`1`, `-2.5`, `+3`, `0.063`). It refuses exponents (`1e3`), `inf`, `nan` and a bare point.

## Lines

A text is lines separated by `\n`. A writer joins lines with `\n` and writes no newline after
the last. A reader trims each line, accepts `\r\n`, and skips empty lines.

Every line is `LABEL: BODY`. A label is a letter followed by letters, digits, `-` or `_`. Parts
of a body are separated by ` · ` (space, U+00B7 middle dot, space). The edge arrow is ` → `
(U+2192) and the diameter sign is `⌀` (U+2300).

### Geometric picks

The label of a geometric pick is free; `edge` for edges and `face` for faces when none is given.
The labels `file`, `solid`, `view`, `sources`, `click` and `box` belong to their own lines and
cannot label a geometric pick. The kind is read from the body, not the label.

| kind | body | request fields |
| --- | --- | --- |
| straight | `P → P · len N · straight · dir P` | `a`, `b` |
| arc | `P → P · len N · arc r=N · center P · axis P` | `a`, `b`, `center`, `axis`, `r`, `length` |
| circle | `circle ⌀N · center P · circumference N · axis P` | `center`, `d`, `axis`, `circumference` |
| plane | `plane · n P · thru P` | `n`, `thru` |
| cylinder | `cylinder · r=N · axis P · dir P` | `r`, `axis` (a point on the axis), `dir` |
| curved | `curved · near P` | `near` |

A straight edge's `len` and `dir` are derived: the writer computes them from its endpoints
before rounding (`dir` is the unit vector from `a` to `b`). A reader refuses a straight edge whose
`len` differs from its endpoints' distance by more than 0.005 mm, or whose `dir` differs from
theirs by more than 0.002 + 0.005 / len. Because a reader holds only the rounded endpoints,
writing a read straight edge back may move `len` or `dir` by one in the last digit; every other
line writes back byte for byte.

An arc turns from `a` to `b` about `axis` through `len / r` radians, the way round that reaches
`b`. Directions (`n`, `axis` of an arc or circle, `dir`) are written as given.

### Point picks

| line | meaning | request |
| --- | --- | --- |
| `click: P` | a point | `{"kind":"click","point":[x,y,z]}` |
| `face: P` | the face that point lies on | `{"kind":"face","point":[x,y,z]}` |
| `box: P to P` | the surface inside the axis-aligned box with these opposite corners, in either order | `{"kind":"box","lo":[…],"hi":[…]}` |

`face:` with a bare point is a face pick; `face:` with a body such as `plane · …` is that
geometric pick labelled `face`.

### Words

Any pick line, geometric or point, may close on words in double quotes, after a space:
`click: x=1.000 y=2.000 z=3.000 "upper keeper · 1.4 mm"`. The words are the pick's `text`; a
viewer pins them to the pick on screen. Their numbers and `·` are never read as coordinates.
Words cannot hold a quote mark or a line break; a writer trims them and writes none when they
are empty. A reader also accepts curly quotes `“…”`, which chat programs substitute.

### Other lines

| line | meaning | request |
| --- | --- | --- |
| `file: PATH` | the file the picks were taken off, as the viewer names it | `"file"` beside `"picks"` |
| `solid: NAME` | a solid the picks lie on | `{"kind":"solid","name":…}` |
| `view: az=N el=N` | the side to look from: azimuth from +X toward +Y, elevation up from level, in degrees | `{"kind":"view","az":…,"el":…}` |
| `sources: R; R; …` | what made the face of the pick on the line before | `{"kind":"sources","records":[…]}` |

- `file:` comes first or not at all, and at most once.
- `solid:` may repeat. A reader reads only the solids named; a name also selects every solid of
  that body (`pump` selects `pump/2`). A name that matches no solid is an error. Without `solid:`
  lines every solid is read.
- `view:` appears at most once.
- `sources:` must follow a pick line. Each record is `SRC[ · OP][ · via [OP at ]SRC]`, from the
  face record `{"src", "op", "via": {"src", "op"}}`. A missing `src` is written
  `unknown source`; a record that is `null` is written `unknown provenance`; an empty list is
  written as one `unknown provenance`. Record parts cannot hold `·`, `;`, ` at `, start with
  `via `, or be either reserved phrase. A reader reports the line beside its own reading of the
  face; it never locates anything by it.

## Several picks

One text holds any number of picks, one per line, in any order but for the rules above. The
`solid:` lines apply to every pick in the text, and the `view:` line to the whole text.

## Lines a reader does not know

A reader refuses the whole text at the first line it cannot read, and names that line by its
1-based number and its text: `line 2: no pick kind reads this line: surface: bracket.step.mesh`.
Nothing is skipped. A viewer's find box may treat a line that is not pick text as a name to
search for; that is the find box's own behaviour and lies outside this grammar.

## Examples

```text
edge: x=-10.000 y=-5.000 z=-2.000 → x=7.000 y=-5.000 z=-2.000 · len 17.000 · straight · dir x=1.000 y=0.000 z=0.000
rim: x=0.000 y=0.000 z=0.000 → x=3.000 y=4.000 z=0.000 · len 5.000 · straight · dir x=0.600 y=0.800 z=0.000 "the lip · 1.4 mm"
edge: x=7.000 y=5.000 z=-2.000 → x=10.000 y=2.000 z=-2.000 · len 4.712 · arc r=3.000 · center x=7.000 y=2.000 z=-2.000 · axis x=0.000 y=0.000 z=1.000
edge: circle ⌀4.000 · center x=0.000 y=0.000 z=2.000 · circumference 12.566 · axis x=0.000 y=0.000 z=1.000
face: plane · n x=0.000 y=-0.766 z=0.643 · thru x=0.000 y=-143.555 z=185.799
faceB: cylinder · r=2.000 · axis x=0.000 y=0.000 z=0.000 · dir x=0.000 y=0.000 z=1.000
face: curved · near x=12.500 y=-3.250 z=40.000
click: x=1.000 y=-2.500 z=3.750 "the click · 3.75 up"
face: x=0.000 y=0.000 z=2.000
box: x=-10.000 y=-5.000 z=-2.000 to x=-6.000 y=5.000 z=2.000 "the far end"
solid: bracket/2
view: az=12.5 el=-30
sources: unknown provenance; bracket.rs:8 · union · via import at unknown source; bracket.rs:12; unknown source
```

A whole text:

```text
file: models/bracket.step
solid: bracket
click: x=1.000 y=2.000 z=3.000
face: x=4.000 y=5.000 z=6.000 "upper keeper"
skin: curved · near x=7.000 y=8.000 z=9.000
view: az=-70 el=25
```

## Links

Picks travel in a `3d` link as `pick` options, one per line that places geometry
([links](../link/LINKS.md)), and the app lights and frames them.
`bomcad pick link` checks the text against this grammar, then writes the link to a `3d` view
of the file its `file:` line names (else the project's default scene) with each such line as a
`pick`: the same link `bomcad link 3d FILE pick=LINE…` and the `pick` tool write.

## Reading

`bomcad pick read` locates each pick on a scene ("drawn") and, with `--printed FILE.stl`, on a
printed STL too:

- every point of a pick (`a` and `b` of an edge, `thru` of a plane, `near`, a click or face
  point) is placed on the nearest triangle within `--radius` (1 mm unless given). The reply
  names its solid, CAD face, distance, the face's source records and any named features
  covering that triangle, and lists other faces also within the radius. A point farther than
  the radius from every surface is reported as on no surface, with the nearest surface's
  distance for orientation; it is never moved onto it.
- a plane: the least-squares plane of the face (or, without stated faces, of the flat region)
  under `thru`: its normal, its flatness, its angle to the pick's normal, and how far `thru`
  lies off it.
- a straight edge: the run of boundary mesh edges within 0.05 mm of the line, fitted: ends,
  length, direction, deviation, and the faces on either side.
- an arc or circle: the boundary mesh edges within 0.05 mm of the picked circle (and, for an
  arc, of its sweep), with a best-fit circle: centre, axis, radius or diameter, roundness,
  flatness, length, whether the loop closes, and the faces it borders.
- a cylinder: the triangles whose corners lie within 0.05 mm of the picked cylinder, with a
  best-fit radius and axis about the picked direction, deviation and extent along it.
- a curved face, click or face pick: the face under the point, its triangles, area and bounds.
  Without stated faces, the face is the flat region under the point (neighbouring triangles
  within 1° of its normal and 0.05 mm of its plane); when that holds fewer than three triangles
  and the smooth region around it, bounded by 30° creases, holds more, the point is on a facet
  of a curved surface and the face is that smooth region. A viewer's Face mode selects the same region.
- a box: every face with triangles inside the box.

A boundary mesh edge is one between two stated faces, or, without stated faces, between
triangles folded more than 30°, or one held by other than two triangles.

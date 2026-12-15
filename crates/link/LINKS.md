# Links, version 1

```
https://bomcad.com/open#3d/bracket?cam=1,-1,0.6&highlight=motor
```

This link opens the part `bracket` in 3D:

- `3d/bracket` names the view and the part.
- `cam=1,-1,0.6` puts the camera to the right, in front and a little above.
- `highlight=motor` draws the motor in the selection colour.

A link names one view of one project. A person clicks it and the app opens a tab on that view;
clicking it again later shows the same view of the files as they are then. An agent hands links
to a person. A person copies a link out of the app (**Copy Link**) to hand a view back.

A link never opens anything by itself, and nothing in it reaches a server: everything after
`#` stays on the Mac.

| Link | Opens |
| --- | --- |
| `https://bomcad.com/open#print/BVM-0005?in=/Volumes/work/bench-valve&layer=240` | The print of part `BVM-0005` at layer 240, in the project folder `/Volumes/work/bench-valve`. |
| `https://bomcad.com/open#fit/spool-in-bore` | The fit `spool-in-bore`: where the two parts meet, their clearances and sections, seated and apart. |
| `bomcad:3d/cad/assembly.glb?only=carriage,rail*&section=0,15,0:1,0,0` | The model file `cad/assembly.glb`, straight in the app. The carriage and every solid whose name starts with `rail` are drawn solid and the rest faint. The plane through (0, 15, 0) cuts it and removes the +X side. |

## Two carriers, one body

| Carrier | Form | When |
| --- | --- | --- |
| web | `https://bomcad.com/open#BODY` | The form to hand to a person. Opens the app directly where the system routes it, and otherwise a page whose one button opens the app. |
| direct | `bomcad:BODY` | Straight to the app. What the web page's button uses. |

A reader also accepts `http://bomcad.com/open#BODY`, `https://www.bomcad.com/open#BODY` and
`bomcad://open#BODY`. A writer writes the web carrier unless asked for the direct one.

## Body

```
BODY    = TARGET [ "?" OPTION *( "&" OPTION ) ]
TARGET  = VIEW [ "/" NAME ]
OPTION  = KEY "=" VALUE
```

`NAME` and every `VALUE` are percent-encoded UTF-8. A writer leaves `A-Z a-z 0-9 - . _ ~ / , : *`
as they are in a `NAME` or `VALUE`, and `+` as it is in a `NAME` (so `fit/A+B` reads as
written), and encodes every other byte as `%XX` in upper-case hex. A reader decodes any `%XX`
in either case, refuses a `%` not followed by two hex digits, and refuses a body that is not
valid UTF-8 after decoding. `KEY` is `a-z`, `0-9`, `-` and `_`, never encoded. A body holds no
second `#`.

## Views

| `VIEW` | `NAME` | Shows |
| --- | --- | --- |
| `3d` | a part or a model file | The model, live. |
| `print` | a part, a sliced file, or a model file | The sliced toolpaths, layer by layer, with the Print button. A model that is not sliced shows that it is not. |
| `fit` | a part, model file, fit's id, or `A+B` (two solids) | The two parts where they meet: clearances, sections, seated and apart. |
| `check` | a check's id, or none | One check with its evidence, or every check. |
| `change` | a change's id, or none | Before and after, or the list of changes. |
| `guide` | a document's path, or none | A guide or drawing, or the shelf of them. |
| `cost` | none | What a unit costs and what the next units need. |
| `build` | a part, or none | What stock covers for building that part. |
| `parts` | a part or file, or none | The catalog record for one item, or the whole catalog. |

`3d`, `print` and `fit` need a `NAME`. Omit it for `cost`. A fit between two solids
is `A+B`, each side non-empty.

### How a `NAME` is found

One lookup finds every name bomcad takes: a link's `NAME`, a request's or a tool's `name`, a
fit's sides, a command's `--scene`. The rules are tried in this order, and the first that
finds exactly one thing wins:

1. A part's `id`, exactly; else ignoring ASCII case, when exactly one id matches.
2. A file path from the project root, exactly (`cad/bracket.stl`).
3. A scene's name in `bomcad.toml`'s `[scenes]`.
4. A part's name or alias, ignoring case and runs of spaces (`soda machine` finds a part named
   `Soda Machine`), when exactly one part has it. A file no catalog part names has no name here.
5. A file path from the root without its model extension (`cad/bracket` for
   `cad/bracket.stl`), when exactly one model has it.
6. A file's bare name, with or without its extension (`bracket.stl`, `bracket`), when exactly
   one model file in the project has it.

A model and the `.mesh` converted from it (`x.step` and `x.step.mesh`) are one model, the
source file, in rules 5 and 6; so are two files of one part. A file a part names finds that
part. A rule that matches more than one thing stops the lookup there: the name is ambiguous,
and the refusal lists what it matched (ids for parts, paths for files). A name that finds
nothing is refused with up to five of the nearest names, best first: the same text ignoring
case or the same path without its extension, then names that hold it, then the nearest by
spelling. A reader never substitutes a near match, and a writer keeps the name as it was given.

The lookup reads indexes built when the project is read, so it reads no folder; only a path
none of them holds is looked for on the disk.

A name that finds nothing opens a tab that says so and shows the name.

## Options

Every option is optional and each key appears at most once, except `pick`; an empty value is
refused. An option of one view on another (`layer` on a `3d` link) is refused. Unknown keys are
kept and ignored, so an older app opens a newer link: a reader keeps their values as text, and
a writer writes them back after the known keys, in alphabetical order. `view` and `name` are
never options.

### Which project

| Key | Value | Meaning |
| --- | --- | --- |
| `in` | an absolute folder path, starting `/` | The project folder the link was made in. |
| `project` | a project id | The project's `id`; used when `in` is absent or is not on this Mac. |

The app opens `in` when it is inside a folder the person has already opened. Otherwise it asks
the person to choose the folder, once. A link with neither key applies to the project in the
frontmost window.

### The model (`3d`, `print`, `fit`)

These are the flags of `bomcad render` without their dashes, with the same values (see
[`LOOK.md`](../render/LOOK.md)), except that the named camera, `--view` to `render`, is `camera`
here: `view` already names the view.

| Key | Value | Meaning |
| --- | --- | --- |
| `camera` | `front` `back` `left` `right` `top` `bottom` `iso` | A named camera. |
| `cam` | `x,y,z` | Direction from the target to the camera. |
| `up` | `x,y,z` | The camera's up. |
| `target` | `x,y,z` | The point looked at, mm. |
| `distance` | mm | Camera distance from the target. |
| `span` | mm | Orthographic half-height; makes the camera orthographic. |
| `only` | globs | These solids drawn solid, the rest faint. |
| `hide` | globs | Not drawn. |
| `xray` | globs | Faint faces and edges. |
| `ghost` | globs | Edges alone, faint. |
| `highlight` | globs | Drawn in the selection colour. |
| `select` | globs | The selection colour through everything. |
| `section` | `x,y,z:nx,ny,nz` | Cut by the plane through the point, removing the side the normal points to. |
| `clip` | `a:lo,hi` | Keep geometry with coordinate `a` (x, y or z) between `lo` and `hi`. |
| `edges` | `1` or `0` | Feature edges on or off. Default `1`. |
| `rulers` | `1` or `0` | Rulers along the model's box, in mm. Default `0`. |
| `pick` | pick text | Geometry to light and frame, in the [pick grammar](../pick/GRAMMAR.md); one line per `pick`. Repeatable. Without a camera, the view frames what is picked grown to at least a third of the size of the solid it lies on, or the solids a pick names alone. |

Globs are comma-separated `*` and `?` patterns over whole solid names, as everywhere else.

### Earlier versions (`3d`)

The engine keeps the last few versions of each model file it has read
([`API.md`](../service/API.md), `versions.list`). These options show one of them, or compare one
with the file as it is now from the same camera.

| Key | Value | Meaning |
| --- | --- | --- |
| `compare` | `wipe` `difference` `flip` | The file as it is now against `was`. **Wipe**: the earlier version left of a divider, the current right. **Difference**: the current version, blue where it stands outside the earlier one and orange where inside, with the earlier surface that stood outside it faint orange; a surface that was only re-meshed is not tinted. **Flip**: one version at a time, swapped in place while the person holds Flip. |
| `was` | `previous`, or 8 to 64 lowercase hex digits of a version's digest | The earlier version. Without `compare`, the view shows it by itself. With `compare` it defaults to `previous`, the version the file had before it last changed, and a writer leaves `was=previous` out. |
| `wipe` | a share from 0 to 1 | Where the wipe's divider stands across the frame, from the left. Default `0.5`. At `0` the picture is the current version alone; at `1`, the earlier one. |

The app writes the version a `compare` shows as its digest's first 12 digits, so a copied link
keeps showing that version while the engine still holds it; once it no longer does, the link
opens the file as it is now and says the earlier version is no longer kept.

### Print

| Key | Value | Meaning |
| --- | --- | --- |
| `component` | a part ID | Print a component in the named assembly without leaving that assembly. |
| `solid` | a solid name | Prefer the component matching the 3D selection when no component is specified. |
| `plate` | a number from 1 | Which plate of a sliced file. Defaults to the component’s catalog plate. |
| `layer` | a number from 1 | The layer shown. |
| `time` | seconds | The moment shown; wins over `layer`. |
| `color` | `type` `height` `speed` `filament` | What the toolpath colours mean. Default `type`. |

### Fit

A part opens its first declared fit if it has one. Otherwise choose two solids
in the open model. For example, `fit/PM-0001?moving=pump&fixed=cover`
compares those solids directly in the pump mount. The pair takes precedence
over the part's declared fits. The shorter `fit/A+B` form uses the project's
default scene when one is set.

| Key | Value | Meaning |
| --- | --- | --- |
| `moving` | a solid name | Select this solid in the named model and choose a second one. |
| `fixed` | a different solid name | Measure `moving` against this solid in the same model. |
| `pose` | `seated` or `apart` | Parts as assembled, or drawn apart along the fit's pull. Default `seated`. |
| `map` | `1` or `0` | Clearance colours on the meeting surfaces. Default `1`. |

### Other views

| Key | View | Value | Meaning |
| --- | --- | --- | --- |
| `page` | `guide` | a number from 1 | The page shown. Default 1. |
| `quantity` | `build` | a number from 1 | How many to build. Default 1. |

## Numbers

A writer prints lengths, coordinates and times with up to three decimals and no trailing zeros
(`12.5`, `0`, `-3.125`), and directions (`cam`, `up`, a section's normal) with up to four. A
reader accepts any plain decimal (`-0.5`, `.5`, `3.`) and refuses exponents, a leading `+`,
`inf` and `nan`. `distance` and `span` are above 0, `time` is 0 or more, a direction is not
`0,0,0`, and a clip's `lo` is below its `hi`.

## Canonical form

A writer emits keys in the order of the tables above and leaves out any option that has its
default value, so two links to the same view are the same text. A reader leaves defaults out of
the view it reads, so `plate=1` reads as no `plate`.

## As a view object

The engine and the app carry a link as a JSON object ([`API.md`](../service/API.md)): `view`,
`name`, and each option under its key. Globs and `pick` are arrays of text; `cam`, `up` and
`target` arrays of three numbers; `section` is `{"at": [x, y, z], "normal": [x, y, z]}`; `clip`
is `{"axis": "z", "lo": 0, "hi": 40}`; `edges`, `rulers` and `map` are `true` or `false`; counts, lengths,
times and `wipe` are numbers; everything else is text.

```json
{ "view": "3d", "name": "bracket", "cam": [1, -1, 0.6], "highlight": ["motor"], "edges": false }
```

## Same view, same tab

Two links show the same thing when their view, name and project match. Fit also compares the
moving and fixed solids. Print compares the component and solid. A matching link brings the
existing tab forward and applies the link's options. Any other link opens a new tab.

## What the web page does

`https://bomcad.com/open` is a static page. It reads the text after `#` in the browser, never
sends it anywhere, tries `bomcad:BODY` once, and shows what the link names with a button that
tries again.

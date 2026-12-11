# Links, version 1

A link names one view of one project. A person clicks it and the app opens a tab on that view;
clicking it again later shows the same view of the files as they are then. An agent hands links
to a person. A person copies a link out of the app (**Copy Link**) to hand a view back.

A link never opens anything by itself, and nothing in it reaches a server: everything after
`#` stays on the Mac.

```
https://bomcad.com/open#3d/bracket?highlight=motor&cam=1,-1,0.6
https://bomcad.com/open#print/HSM-0079?layer=240&in=/Users/sam/soda
https://bomcad.com/open#fit/spool-in-bore
bomcad:3d/cad/assembly.glb?only=carriage,rail*&section=0,15,0:1,0,0
```

The cases in [`fixtures/links.json`](fixtures/links.json) are the contract: every writer
produces each case's `link` from its `view` byte for byte, and every reader reads each `link`
back to the same `view`. [`fixtures/refused.json`](fixtures/refused.json) lists links a reader
must refuse, with the reason it must give.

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
as they are in a `NAME` or `VALUE` and encodes every other byte as `%XX` in upper-case hex. A
reader decodes any `%XX` and refuses a body that is not valid UTF-8 after decoding.

## Views

| `VIEW` | `NAME` | Shows |
| --- | --- | --- |
| `3d` | a part or a model file | The model, live. |
| `print` | a part, a sliced file, or a model file | The sliced toolpaths, layer by layer, with the Print button. A model that is not sliced shows that it is not. |
| `fit` | a fit's id, or `A+B` (two solids) | The two parts where they meet: clearances, sections, seated and apart. |
| `check` | a check's id, or none | One check with its evidence, or every check. |
| `change` | a change's id, or none | Before and after, or the list of changes. |
| `guide` | a document's path, or none | A guide or drawing, or the shelf of them. |
| `cost` | none | What a unit costs and what the next units need. |
| `build` | a part, or none | What stock covers for building that part. |
| `parts` | none | The catalog. |

### How a `NAME` is found

In this order, and the first that exists wins:

1. A part's `id` in the catalog, exactly.
2. A file path from the project root (`cad/bracket.step`).
3. A part's alias, when exactly one part has it.

A name that finds nothing opens a tab that says so and shows the name; a reader never
substitutes a near match.

## Options

Every option is optional and each key appears at most once, except `pick`. Unknown keys are
kept and ignored, so an older app opens a newer link.

### Which project

| Key | Value | Meaning |
| --- | --- | --- |
| `in` | an absolute folder path | The project folder the link was made in. |
| `project` | a project id | The project's `id`; used when `in` is absent or is not on this Mac. |

The app opens `in` when it is inside a folder the person has already opened. Otherwise it asks
the person to choose the folder, once. A link with neither key applies to the project in the
frontmost window.

### The model (`3d`, `print`, `fit`)

These are the flags of `bomcad render` without their dashes, with the same values (see
[`LOOK.md`](../render/LOOK.md)).

| Key | Value | Meaning |
| --- | --- | --- |
| `view` | `front` `back` `left` `right` `top` `bottom` `iso` | A named camera. |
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
| `edges` | `1` or `0` | Feature edges on or off. |
| `pick` | pick text | Geometry to light and frame, in the [pick grammar](../pick/GRAMMAR.md); one line per `pick`. Repeatable. |

Globs are comma-separated `*` and `?` patterns over whole solid names, as everywhere else.

### Print

| Key | Value | Meaning |
| --- | --- | --- |
| `plate` | a number from 1 | Which plate of a sliced file. |
| `layer` | a number from 1 | The layer shown. |
| `time` | seconds | The moment shown; wins over `layer`. |
| `color` | `type` `height` `speed` `filament` | What the toolpath colours mean. |

### Fit

| Key | Value | Meaning |
| --- | --- | --- |
| `pose` | `seated` or `apart` | Parts as assembled, or drawn apart along the fit's pull. |
| `map` | `1` or `0` | Clearance colours on the meeting surfaces. |

### Other views

| Key | View | Value | Meaning |
| --- | --- | --- | --- |
| `page` | `guide` | a number from 1 | The page shown. |
| `quantity` | `build` | a number from 1 | How many to build. |

## Numbers

A writer prints lengths and coordinates in mm with up to three decimals and no trailing zeros
(`12.5`, `0`, `-3.125`), and directions with up to four. A reader accepts any plain decimal and
refuses exponents, `inf` and `nan`.

## Canonical form

A writer emits keys in the order of the tables above and leaves out any option that has its
default value, so two links to the same view are the same text.

## Same view, same tab

Two links show the same thing when their view, name and project match. Opening such a link
brings forward the tab that already shows it and applies the link's options there; any other
link opens a new tab.

## What the web page does

`https://bomcad.com/open` is a static page. It reads the text after `#` in the browser, never
sends it anywhere, tries `bomcad:BODY` once, and shows what the link names with a button that
tries again.

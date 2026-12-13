# A project folder

A project is a folder, usually a git checkout. bomcad reads the files already in it. Nothing
has to be added for the app to open it; a `bomcad.toml` at the folder's root says more.

Every path in every file below is relative to the project root, with `/` separators, unless a
key says otherwise. Lengths are millimetres.

A file that is present but cannot be read (bad TOML, bad JSON, a key of the wrong type, an
unknown key in `bomcad.toml`) is a problem that names the file, the line and the key. Nothing
is skipped silently and no default stands in for a file that failed: a `bomcad.toml` that is
not TOML is not read at all, so nothing it governs is read either (no discovery, no catalog);
a section of it with a problem (`[parts]`, `[files]`, …) is not read, and neither is what that
section governs. Everything else is read, and every problem is reported.

## With no `bomcad.toml`

bomcad walks the folder, leaving out hidden entries and the folders tools write (`target`,
`node_modules`, `build`, `dist`, `.venv`, `venv`, `__pycache__` and `DerivedData`). What git
ignores is walked too: exported models and sliced files are usually kept out of git, and they
are what bomcad shows. `[files] include` and `exclude` narrow the walk. Discovery reads names,
sizes and times only; the one model it opens is a glTF whose units the project does not state,
and only its JSON (see `[files] units`). A folder of 100,000 files is read in well under a second.

| Found | Becomes |
| --- | --- |
| A model file (`.step` `.stp` `.3mf` `.glb` `.gltf` `.stl` `.obj` `.mesh`) | A part of kind `file`. Its id is the path without the extension (`cad/bracket`); its name is the file's stem. How many solids it holds is read when its details are asked for. |
| Several model files with one stem in one folder (`bracket.step`, `bracket.stl`) | One part. The model shown is the first of `.mesh`, `.step`/`.stp`, `.3mf`, `.glb`/`.gltf`, `.obj`, `.stl`; the others are listed with it. |
| `X.step.mesh` beside `X.step` (or `X.glb.mesh` beside `X.glb`, and so on) | The triangles of `X.step`, as its producer wrote them. Read instead of converting `X.step`, here and wherever a catalog names `X.step`. Without `X.step` beside it, it is a model of its own whose part's id leaves out both extensions. |
| A sliced file (`.gcode.3mf`, `.gcode`) | The print of the part with the same stem, in the same folder or any folder below the part's (the nearest part's folder wins); with no such part, a print by itself, whose id is its path. The newest wins when several match. A sliced file a catalog or `prints.json` names is not matched again. |
| A PDF | A guide. |
| `changes/<id>/entry.md` | A change (see Changes). |
| `bomcad.rules.toml` | The project's rules (see Checks). |

Parts are grouped by the folder they sit in, each group named by its folder's path and the
top folder's by the project's name. When `bomcad.toml` names a `scene`, the part that model
belongs to is the root, listed first.

## `bomcad.toml`

Every key is optional.

```toml
name = "Bench Valve Module"     # shown in the window; default: the folder's name
id = "bench-valve"              # names the project in links; default: the folder's name, lower-cased
viewer = "https://example.org/viewer"   # the web viewer `bomcad pick link` opens picks in

scene = "assembly"              # the scene CLI commands measure when none is named
[scenes]                        # short names for model files, taken wherever a name is
assembly = "cad/assembly.glb"
manifold = { path = "cad/manifold.stl", units = "mm", up = "z" }

[files]
include = ["cad/**", "prints/**", "docs/**"]   # default: everything, less what is left out above
exclude = ["**/archive/**"]
units = "mm"                    # for a file that states none (STL, OBJ); glTF's standard is metres
up = "z"                        # for a file that states none; glTF's standard is y

[parts]
file = "parts.json"             # the catalog; default: parts.json at the root, when present
base = "."                      # folder the catalog's paths are relative to; default: the root

[prints]
file = "prints.json"            # which sliced file is each part's print; default: discovery

[guides]
include = ["docs/**/*.pdf"]     # default: every PDF found

[changes]
dir = "changes"                 # default

[rules]
file = "bomcad.rules.toml"      # default

[costs]                         # see Costs, labor and stock
currency = "USD"                # ISO 4217 code of every price in the project
labor_rate = 40                 # what an hour of work costs, in that currency

[stock]
file = "stock.json"             # balances on hand; default: stock.json at the root, when present

[[fit]]                         # see Fits
id = "spool-in-bore"
a = "valve-spool"
b = "manifold-block"
```

An `id` is letters, digits, `-`, `_` and `.`; a folder's name becomes its default id with
anything else turned to `-`. `[files] include` and `exclude` are globs over paths from the root
(`*` stays within one folder, `**` crosses folders). A `[scenes]` entry's `units` and `up` apply
wherever that file is read (parts, links, thumbnails, the stage, measuring); `[files] units` and
`up` apply to every other file. A file named by `[parts] file`, `[prints] file`, `[rules] file`
or `[stock] file` that does not exist is a problem.

glTF's standard unit is the metre, and many CAD tools write millimetres into a glTF without
saying so. bomcad does not guess: a glTF whose units the project does not state and whose
contents, read as metres, are more than 10 m long is a problem naming the file. Say what it
holds with `units = "mm"` under `[files]`, or on the file's `[scenes]` entry:

```toml
[scenes]
bracket = { path = "cad/bracket.glb", units = "mm" }
```

When a catalog is read (`[parts] file`, else `parts.json` at the root), the catalog is the list
of parts; a model or sliced file no part names is still listed, under **Other files**, with its
path as its id.

## The catalog (`parts.json`)

```json
{
  "schema": 1,
  "roots": ["BVM-0001"],
  "parts": [
    {
      "id": "BVM-0001",
      "name": "Bench valve module",
      "kind": "assembly",
      "models": [{ "file": "cad/assembly.glb" }],
      "bom": [
        { "part": "BVM-0002", "quantity": 1 },
        { "part": "BVM-0004", "quantity": 4, "solids": ["oring-*"] }
      ]
    },
    {
      "id": "BVM-0002",
      "name": "Manifold block",
      "description": "Manifold block, 6061-T6, anodized",
      "kind": "made",
      "aliases": ["manifold"],
      "models": [{ "file": "cad/manifold.step" }],
      "documents": [{ "title": "Drawing", "file": "drawings/manifold.pdf" }]
    },
    { "id": "BVM-0004", "name": "O-ring, FKM, dash 012", "kind": "bought", "maker_number": "AS568-012" }
  ]
}
```

| Key | Type | Meaning |
| --- | --- | --- |
| `schema` | `1` | Required. |
| `roots` | ids | The parts a person builds or ships; listed first. Default: every part no other part's `bom` names. |
| `parts[].id` | text | Required, unique, permanent. Letters, digits, `-`, `_`, `.`; no `/`. |
| `parts[].name` | text | Required. What a parts list prints. |
| `parts[].description` | text | A longer line. |
| `parts[].kind` | `assembly` `made` `bought` `tool` | Required. `assembly`: put together from its `bom`. `made`: made from stock here or to order. `bought`: bought as is. `tool`: used to make or test, not part of the product. Any other kind is kept as `other`, and reported. |
| `parts[].aliases` | texts | Other names a search, a link, a request or a command may use. |
| `parts[].models[]` | | The files that draw it. The first is the one shown. |
| `models[].file` | path | A model file. |
| `models[].solids` | globs | Which solids of that file are this part. Default: all. |
| `models[].groups[]` | `{ "name", "solids" }` | Named sets of solids, offered as one switch in the 3D view. |
| `parts[].prints[]` | `{ "file", "plate" }` | Its sliced files; `plate` counts from 1 and defaults to 1. Wins over `[prints]` and discovery. A `file` with no folder in it is the sliced file of that name discovery found (the newest when several are); none found is a problem. |
| `parts[].documents[]` | `{ "title", "file" }` | Guides and drawings about it. |
| `parts[].bom[]` | | What one of it is made of. |
| `bom[].part` | id | Required; must exist. |
| `bom[].quantity` | number | Required, above 0. |
| `bom[].unit` | text | Default: its part's `unit`. A line stating another unit than the one its part states is a problem; no unit is converted to another. |
| `bom[].solids` | globs | Which solids of this part's model are that child. |
| `bom[].note` | text | |
| `parts[].maker_number` | text | The maker's or seller's number for it. |
| `parts[].unit` | text | What it is counted in (`ea`, `g`, `m`, …). Default: the one unit the `bom` lines naming it state, else `ea`. |
| `parts[].buy[]` | | Where it is bought, preferred seller first; one object is read as a list of one. See Costs, labor and stock. |
| `parts[].labor_minutes` | number | Hands-on minutes to make or put together one, not counting what its `bom` lists. |

The usual layout, one assembly file plus one exported file per part, is written as the sample
`examples/pump-mount` writes its bracket: the assembly's `models` names the assembly file, and
each of its `bom` lines names the child's `solids` in that file; each child part's `models` names
its own file (`{ "file": "cad/bracket.stl" }`). A part with no file of its own names the
assembly file and its `solids` instead.

The files under one part's `models` are the same part drawn again (another format, another
export), not pieces of it: the first is the one shown, measured and compared with its print, and
the others are listed with it in its details. A part made of several solids names them with one
model's `solids`. Several identical parts are one part used `quantity` times: four screws are one
`bought` part, and the assembly's bom line says `"quantity": 4, "solids": ["screw-*"]`.

Project-specific fields stay available to tools through part details. The inspector presents
named relationships and opens project documents. A part with no `id`, an `id` used twice, or no
name (nor description) is left out and reported; a part whose `kind` is missing or is none of
the four is kept, of kind `other`, and reported. A `bom` entry naming no part, a part that contains itself, and a
root that is not a part are each reported with their line. A path that leaves the project is
reported and left out.

A reader also accepts these spellings, and a writer never writes them:

| Accepted | Read as |
| --- | --- |
| top-level `materials` | `parts` |
| `shortName`, `short_name` | `name`; then `description` stays the longer line. With neither, `description` is the name. |
| kind `manufactured` | `made` |
| kind `purchased` | `bought` |
| kinds `tooling`, `equipment` | `tool` |
| `bom` as `{ "items": [...] }` | the list |
| `bom[].material` | `bom[].part` |
| `bodies` | `solids` |
| `documents[].path` | `documents[].file` |
| `models[].componentGroups[]` with `bodyPrefixes` | `groups[]`, each prefix `p` as the glob `p*` |
| `manufacturer_number` | `maker_number` |
| top-level `cost_root`: a part id | the product Materials plans when none is chosen, ahead of `roots` |

## Costs, labor and stock

Select a part with a bill of materials and open **Materials**, or ask `bom` with `plan: true`.
For N of a product, the plan gives the parts it takes, what they cost, the work, what stock
covers, what to buy and how many the stock on hand builds. The product planned when none is
chosen is the catalog's top-level `cost_root`, else the first of `roots` with a `bom`, else
the first product with one by name.

### Prices and labor (`bomcad.toml` and `parts.json`)

```toml
# bomcad.toml
[costs]
currency = "USD"    # ISO 4217 code of every price. Not stated: amounts are plain numbers.
labor_rate = 40     # what an hour of work costs. Not stated: labor is time only.
```

```json
{
  "schema": 1,
  "roots": ["LS-0001"],
  "parts": [
    { "id": "LS-0001", "name": "Lamp stand", "kind": "assembly", "labor_minutes": 15,
      "bom": [{ "part": "LS-0002", "quantity": 1 }, { "part": "LS-0003", "quantity": 4 }] },
    { "id": "LS-0002", "name": "Shade", "kind": "made", "labor_minutes": 4,
      "bom": [{ "part": "LS-0004", "quantity": 35 }] },
    { "id": "LS-0003", "name": "Screw, M3 × 8", "kind": "bought",
      "buy": [
        { "from": "Fastener Depot", "number": "M3-8-100", "url": "https://example.com/m3-8",
          "price": 3.5, "pack": 100, "lead_days": 3, "checked": "2026-12-01" },
        { "from": "Corner Hardware", "price": 0.1, "note": "sold singly" }
      ] },
    { "id": "LS-0004", "name": "PLA filament", "kind": "bought", "unit": "g",
      "buy": { "from": "Filament Shop", "price": 20, "pack": 1000 } }
  ]
}
```

| Key | Meaning |
| --- | --- |
| `parts[].unit` | What the part is counted in. Default `ea` (see the catalog). Quantities, packs and stock of the part are in this unit. |
| `parts[].buy` | A list, preferred seller first; one object is read as a list of one. |
| `buy[].from`, `buy[].number`, `buy[].url` | The seller, the seller's number for it, its page. |
| `buy[].price` | What one pack costs, in the project's currency. 0 or more. |
| `buy[].pack` | How many of the part's `unit` one pack holds. Default 1; above 0. |
| `buy[].lead_days` | Days from order to shelf. |
| `buy[].checked` | The date the price was last seen. |
| `buy[].note` | A note. |
| `parts[].labor_minutes` | Hands-on minutes to make or put together one, not counting what its `bom` lists. |

A part's unit cost is the `price` divided by the `pack` of its first `buy` entry that has a
price. A part with none has an unknown cost, never 0: the plan's cost is the sum over the parts that
have one, `unpriced` counts those that do not, and with no price at all the cost is unknown. Raw material is an ordinary part
with a unit, such as filament counted in `g`, named by a `bom` line of the part made from it.
Labor is each part's `labor_minutes` times how many of it the build takes, the product's own
included; with a `labor_rate`, it is also money. A `buy` entry or `labor_minutes` that is
not a number in range is reported with its line and left out.

### Stock (`stock.json`)

```json
{
  "schema": 1,
  "stock": [
    { "part": "LS-0003", "on_hand": 12, "on_order": 100, "reserved": 0,
      "counted": "2026-12-08", "estimated": false, "location": "Drawer 3" },
    { "part": "LS-0004", "location": "Dry box", "note": "not weighed" }
  ]
}
```

| Key | Meaning |
| --- | --- |
| `schema` | Required: `1`. |
| `stock[].part` | Required; a part id of the catalog, once. |
| `stock[].on_hand` | How many are here, in the part's unit. Absent: unknown, which is not 0. |
| `stock[].on_order` | Ordered and not yet here. Default 0. |
| `stock[].reserved` | Here and promised elsewhere. Default 0. |
| `stock[].counted` | The date it was last counted. |
| `stock[].estimated` | `true` when the count is a guess. Default `false`. |
| `stock[].location` | Where it is kept. |
| `stock[].note` | A note. |

The stock file is `[stock] file`, else `stock.json` at the root. A stock file that is not this
shape is a problem that names the shape expected (except a ledger's `stock.json` of
`resources` beside the catalog, below); so is a part listed twice or that is not in
the catalog, an unknown key, and a number below 0, each with its line. An entry with a problem
is left out; the first of a part listed twice stands.

### The plan

- **Parts**: each part's quantity rolled through every level of the product, shared parts on
  one line, with its unit cost and its cost for the build. Stock does not change these.
- **Stock**, with a stock file: each part the product reaches is netted against it, parents
  before children. The product needs N and is not netted against its own stock. A part's
  available is `on_hand − reserved` (an unknown balance counts as 0 here, and stays unknown in
  the reply); its shortage is what it needs less what is available, and no less than 0. A
  part with a `bom` that is not `bought` passes its shortage times each line's quantity down
  to that line's part: what is short is made from its parts. Each row gives what is available,
  what is on order, what reaches it (`needed`) and its shortage; a part in the stock file that
  this product does not reach is listed with its balance only.
- **To buy**: each part with no `bom`, or `bought`, that is short orders its shortage less
  what is on order. With a priced `buy` entry that is whole packs of the first priced entry
  (`ceil(order / pack)`), their cost, seller, number, page and lead time; with no price it is
  still listed, its cost unknown.
- **Buildable**: the most builds, up to 1,000,000, that the stock on hand covers without
  buying anything, the bought parts that run short at one more, and how many of the parts it
  would then need have an unknown balance (counted as 0).

### A ledger kept as Markdown tables

Another layout is also read: a ledger beside the catalog. Its tables are read only when no
part of the catalog states `buy` or `labor_minutes`, and its stock only when there is no stock
file of the shape above.

`bom.md` and `labor.md` beside the catalog hold tables under numbered headings (`## 1. …`). A
price row carries `<!--@category-->` and a dollar amount in its last cell; an amount written
with `$` is read in US dollars unless `[costs] currency` says otherwise. Labor rows end in
minutes. `<!--parts A B:2-->` allocates a row to A and B, weighted by their quantity in the
`cost_root` product unless a weight follows the id. Amounts allocated to nothing stay on the
`cost_root` product, which the ledger needs. A `[$60](LABOR_RATE)` entry supplies the hourly
rate when `[costs] labor_rate` does not. Direct prices exclude the costs of child parts.

A `stock.json` of `resources` beside the catalog gives the ledger's stock. Available stock
excludes reservations and orders still in transit. Balances may come from reported counts,
from purchase lots in `purchases.export.json` and `purchases.md`, and from recorded receipts,
counts and completions. An allowance under `planning` gives the `root` and `perUnit` needed
for a build. This stock gives no order lines and no buildable count. bomcad reads these files
and never changes them.

### Parts lists imported into a `bom`

A `bom` object can also contain `imports` with a `source` JSON path relative to the parts
base and mappings under `parts` and `hardware`. Each key matches a `name` in the corresponding
source array. A mapping supplies a `material` ID and optional `bodies`. The source supplies
`quantity` and `role`. A mapping with `relationship` links a related item such as a reusable
tool and leaves it out of the build totals.

## Names

Wherever bomcad takes a name (a link, a request, a tool, a fit's side, `--scene`), one lookup
finds it, in this order: a part's `id` (exactly, else ignoring case), a file path from the
root, a `[scenes]` name, a part's `name` or `aliases` (ignoring case and runs of spaces), a
model's path without its extension (`cad/bracket`), a model's bare file name (`bracket.stl` or
`bracket`). A name two things answer to at the first rule that matches is refused, listing
both; a name nothing answers to is refused with the nearest names. The rules in full:
[How a `NAME` is found](../link/LINKS.md#how-a-name-is-found).

## Prints (`prints.json`)

An object keyed by part id:

```json
{
  "BVM-0005": { "file": "prints/2026-12-01/bracket.gcode.3mf", "plate": 1, "title": "Bracket, PETG" }
}
```

`slice` is accepted for `file`. Paths are from the project root, as everywhere outside the
catalog. A file named without a folder (`"bracket.gcode.3mf"`) is the sliced file of that name
discovery found anywhere in the project, the newest when several are; when none is found, the
entry is a problem. Other keys of an entry are kept. An entry whose key is not a part is reported. A part
with no entry here and none in the catalog falls back to discovery.

## Fits

A fit is two solids that are meant to meet, and how. bomcad measures it from the geometry
every time; no measured number is ever stored in the project.

```toml
[[fit]]
id = "spool-in-bore"             # required, unique
name = "Spool in the manifold bore"
a = "valve-spool"                # required: solid globs, or a part id
b = "manifold-block"             # required
scene = "cad/assembly.glb"       # the model where they sit together; default: the first root's model
kind = "sliding"                 # fixed | sliding | press | clear; default clear
gap = [0.15, 0.35]               # the clearance meant, mm: least and most. Negative is interference.
pull = [0, 0, 1]                 # the direction `a` leaves `b`; default: found from the geometry
travel = 12.5                    # how far `a` must be able to move along `pull`, mm
note = "Honed bore"
```

With no `gap`, `kind` gives it: `fixed` 0.05 to 0.30, `sliding` 0.15 to 0.50, `press` -0.20
to -0.01, `clear` 0.5 and up. A fit passes when the least clearance measured between `a` and
`b` lies in the range and, when `travel` is given, `a` can move that far along `pull` without
cutting into anything.

A fit's `id` holds no `/`, `+` or space. `a` and `b` are text (one part, or solid globs
separated by commas) or a list of globs. A side that is one name the lookup (see Names) finds a
part by stands for that part's solids in the fit's scene: its model's `solids` when the scene
is its model (all of them when it names none), else the `solids` of the bom entries that name
it in the parts that scene draws. A part found by its name or a file name that has no solids in
the scene leaves the side as a solid glob, since a solid may share its name.

Any two solids can also be compared without a `[[fit]]`: that is the `fit/A+B` link, meant to be
`clear`, in `scene`, else the first root's model.

## Checks

A check is anything that can pass or fail:

| Check | Id | From |
| --- | --- | --- |
| Each `[[rule]]` | `rule:` and its name, lower-case words joined by `-` | `bomcad.rules.toml`: [the rules file](../cli/COMMANDS.md#the-rules-file) |
| Each `[[fit]]` | `fit:` and its id | above |
| Catalog integrity | `catalog` | every `bom[].part` exists, no part contains itself, every file a part names exists (a model whose `X.mesh` is beside it counts) |
| Print matches the current model | `print:` and the part's id | the sliced file against the part's model, below |
| Solids the catalog does not account for | `solids:` and the part's id | an assembly's model against its `bom` and its model's `groups`, when the `bom` names `solids` |

The rules measure the rules file's `scene` (a `[scenes]` name, or a path from the rules file's
folder), else the project's.

A print is of its model as it is now when the evidence says so, taken in this order, since file
times alone say nothing after a clone or an unzip:

1. The model a sliced `.3mf` carries (Bambu Studio and its kin write each object's mesh beside the
   G-code): one of its objects, or of a body's solids together, has the volume and surface area of
   the part's model (its `solids`, when the catalog names them) within 0.5 %, measures a slicer's
   turning and arranging leave alone. A model of several objects matches when each of them is on
   the plate. A match passes; no match fails, naming what the slice carries against what the model
   is now; some of a model's objects matching and others not says nothing, since the others may
   have been left off the plate.
2. With no model to compare (a plain `.gcode`, or a `.3mf` whose meshes were stripped), the
   toolpaths' height: lower than the model's thinnest side fails. A taller plate proves nothing,
   since other objects may stand on it, so the times decide.
3. The two files' times, only when they lie more than 10 minutes apart: a slice older than the
   model fails, a newer one passes.

When none of these decides, the check is `unmeasured` and says why; it never fails on a guess.
A print check says what it found in a plain sentence ("Sliced 11 days before the model last
changed"); its evidence keeps the measures compared, and a failing one carries the next step as
`next`: the model file to slice again, and the sliced file to save over.
`bomcad print` and the `print` tool give the same verdict as `stale` and `slice`.

The catalog check reads only names, and is measured whenever it is listed. The others load a
model or a sliced file: they are measured in the background after the project opens
and after its files change, one at a time at low priority. Each result is kept by a digest of
everything it depends on (the check as written, and every file it reads), so a check whose
inputs have not changed is not measured again, even after the app restarts. Until a check has
been measured it is `measuring`. A check that could not be measured is reported as that, with
the reason in words, and is never counted as a pass.

## Changes

```
changes/2026-12-09-1530-handholds/
  entry.md               front matter, then prose
  views.json             optional: the order of the pairs, their captions and cameras
  seam-before.webp       a pair: <label>-before and <label>-after
  seam-after.webp
  2-before.png           a label may be a number
  2-after.png
```

Pictures are `.webp`, `.png`, `.jpg` or `.jpeg`. Two pictures whose names share the label before
`-before` and `-after` are a pair. `views.json` is a list of views, or an object whose `views`
is one; a view names its pair by `name` (the label), `pair` (a numbered label's number) or its
`before` and `after` files, and may give a `caption`. The pairs come in the order `views.json`
lists them, then by the label's leading number, then by label; its other keys are kept. `entry.md` begins with front matter, one
`key: value` a line, `[a, b]` for a list; keys besides these are kept:

```
---
title: Handholds moved behind the seam
date: 2026-12-09T15:30:00-06:00
commit: 2527c01
parts: [BVM-0002]
---
```

A change needs a `title`. Besides recorded changes, the engine remembers the size and time of
each model file when it last opened the project, and reports the files that differ since then.

## Guides

A PDF found by `[guides] include`, or named by a part's `documents`. `X.pdf.json` beside
`X.pdf` may give `{ "title", "summary", "parts": [ids] }`; other keys are kept, and an id that is
not a part is reported. A guide's parts are those its facts name and those whose `documents`
name it. A document that is not a PDF is listed in its part's details only.

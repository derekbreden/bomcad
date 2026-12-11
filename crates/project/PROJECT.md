# A project folder

A project is a folder, usually a git checkout. bomcad reads the files already in it. Nothing
has to be added for the app to open it; a `bomcad.toml` at the folder's root says more.

Every path in every file below is relative to the project root, with `/` separators, unless a
key says otherwise. Lengths are millimetres.

A file that is present but cannot be read (bad TOML, bad JSON, a key of the wrong type, an
unknown key in `bomcad.toml`) is an error that names the file, the line and the key. Nothing
is skipped silently and no default stands in for a file that failed.

## With no `bomcad.toml`

bomcad walks the folder, leaving out what git ignores, hidden entries, and `target`,
`node_modules`, `build`, `dist`, `.venv` and `DerivedData` folders.

| Found | Becomes |
| --- | --- |
| A model file (`.step` `.stp` `.3mf` `.glb` `.gltf` `.stl` `.obj` `.mesh`) | A part. Its id is the path without the extension (`cad/bracket`); its name is the file's stem. |
| Several model files with one stem in one folder (`bracket.step`, `bracket.stl`) | One part. The model shown is the first of `.mesh`, `.step`/`.stp`, `.3mf`, `.glb`/`.gltf`, `.obj`, `.stl`. |
| `X.step.mesh` beside `X.step` (or `X.glb.mesh` beside `X.glb`, and so on) | The triangles of `X.step`, as its producer wrote them. Read instead of converting `X.step`. |
| A model file holding more than one body | An assembly. |
| A sliced file (`.gcode.3mf`, `.gcode`) | The print of the part with the same stem, in the same folder or any folder below the part's; with no such part, a print by itself. The newest wins when several match. |
| A PDF | A guide. |
| `changes/<id>/entry.md` | A change (see Changes). |
| `bomcad.rules.toml` | The project's rules (see Checks). |

Parts are grouped by the folder they sit in.

## `bomcad.toml`

Every key is optional.

```toml
name = "Bench Valve Module"     # shown in the window; default: the folder's name
id = "bench-valve"              # names the project in links; default: the folder's name, lower-cased

scene = "assembly"              # the scene CLI commands measure when none is named
[scenes]                        # short names for model files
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

[[fit]]                         # see Fits
id = "spool-in-bore"
a = "valve-spool"
b = "manifold-block"
```

When `[parts] file` names a catalog, the catalog is the list of parts; a model file no part
names is still listed, under **Other files**.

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
| `parts[].kind` | `assembly` `made` `bought` `tool` | Required. `assembly`: put together from its `bom`. `made`: made from stock here or to order. `bought`: bought as is. `tool`: used to make or test, not part of the product. |
| `parts[].aliases` | texts | Other names a search or a link may use. |
| `parts[].models[]` | | The files that draw it. The first is the one shown. |
| `models[].file` | path | A model file. |
| `models[].solids` | globs | Which solids of that file are this part. Default: all. |
| `models[].groups[]` | `{ "name", "solids" }` | Named sets of solids, offered as one switch in the 3D view. |
| `parts[].prints[]` | `{ "file", "plate" }` | Its sliced files; `plate` counts from 1 and defaults to 1. Wins over `[prints]` and discovery. |
| `parts[].documents[]` | `{ "title", "file" }` | Guides and drawings about it. |
| `parts[].bom[]` | | What one of it is made of. |
| `bom[].part` | id | Required; must exist. |
| `bom[].quantity` | number | Required, above 0. |
| `bom[].unit` | text | Default `ea`. |
| `bom[].solids` | globs | Which solids of this part's model are that child. |
| `bom[].note` | text | |
| `parts[].maker_number` | text | The maker's or seller's number for it. |

Keys bomcad does not name are kept and shown under **More** in the part's details, so a
project can carry its own facts.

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

## Prints (`prints.json`)

An object keyed by part id:

```json
{
  "BVM-0005": { "file": "prints/2026-12-01/bracket.gcode.3mf", "plate": 1, "title": "Bracket, PETG" }
}
```

`slice` is accepted for `file`. A part with no entry here and none in the catalog falls back
to discovery.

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

Any two solids can also be compared without a `[[fit]]`: that is the `fit/A+B` link.

## Checks

A check is anything that can pass or fail:

| Check | From |
| --- | --- |
| Each `[[rule]]` | `bomcad.rules.toml` (see [`COMMANDS.md`](../cli/COMMANDS.md), `check`) |
| Each `[[fit]]` | above |
| The catalog holds together | every `bom[].part` exists, no part contains itself, every file a part names exists |
| Each print is of the model as it is now | a sliced file is newer than the model it was sliced from |
| Solids the catalog does not account for | an assembly's model against its `bom`, when the `bom` names `solids` |

A check that could not be measured is reported as that, and is never counted as a pass.

## Changes

```
changes/2026-12-09-1530-handholds/
  entry.md          front matter, then prose
  views.json        optional: the cameras, so the pictures can be drawn again
  1-before.webp     pairs, by leading number
  1-after.webp
```

`entry.md` begins with front matter:

```
---
title: Handholds moved behind the seam
date: 2026-12-09T15:30:00-06:00
commit: 2527c01
parts: [BVM-0002]
---
```

Besides recorded changes, the app keeps the last versions it saw of each model file and can
show any model against its previous version from the same camera.

## Guides

A PDF found by `[guides] include`, or named by a part's `documents`. `X.pdf.json` beside
`X.pdf` may give `{ "title", "summary", "parts": [ids] }`.

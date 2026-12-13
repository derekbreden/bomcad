# The engine's requests

One request is one JSON object with `op`; one reply is one JSON object with `ok`. The CLI, the
MCP tools and the Mac app all ask through this, so each sees the same answers.

```json
{ "op": "parts.list", "project": "p1" }
{ "ok": true, "elapsed_ms": 3.1, "result": { ... } }
{ "ok": false, "error": { "code": "not_found", "message": "no part named 'motr'", "hint": "nearest: motor, motor_mount" } }
```

- Lengths are mm, volumes mm³, angles degrees, times seconds, paths absolute unless a field
  says "from the root".
- An error's `code` is one of `bad_request`, `not_found`, `ambiguous`, `unreadable`,
  `unsupported`, `could_not_measure`, `internal`, and for `agents.start` alone `port_in_use`. `message` says what happened; `hint` says
  what to do next when there is something to do. A failed reply has `elapsed_ms` too.
- A request with a key the op does not name is `bad_request`; a value of the wrong type is
  `bad_request`. Nothing is coerced.
- `project` is the handle `project.open` gave. Every request that names a project, and
  `project.open` of a folder already open, first takes the stamp (size and time) of every file
  and folder the project was read from, and reads it again when any differs, as
  `project.refresh` does; so every answer is about the folder as it is now, without a watcher.
  A folder's stamp changes when a file in it is added, removed or renamed, a file's when it is
  written in place. A file written while the project was being read makes the next request read
  it again. An op the engine does not answer is `unsupported`, its `hint` listing every op.
- A `name`, and each side of a fit, is found as a link's `NAME` is
  ([`LINKS.md`](../link/LINKS.md#how-a-name-is-found)): a part's id (exactly, else ignoring
  case), a file path from the root, a `[scenes]` name, a part's name or alias (ignoring case and
  runs of spaces), a model's path without its extension, a model's bare file name. A name the
  first rule that matches it matches more than once is `ambiguous`, its `message` listing what
  matched (ids for parts, paths for files); a name that finds nothing is `not_found`, with up to
  five nearest names, best first, as its `hint`. A fit's side that finds no part, or finds one
  by its name or file name that has no solids in the fit's scene, is solid globs.
- Every reply's shape has an example in [`fixtures/`](fixtures) named `<op>.json` (and
  `error.json`), written by the engine's own tests from real replies against
  [`examples/pump-mount`](../../examples/pump-mount), with the project's folder written
  `/path/to/project`, the cache `/path/to/cache`, durations `1.0`, dates one fixed time, a
  thumbnail's file `thumbnail.png` and `resident` `true`, so a test run leaves them as they were.
  The Mac app's tests decode every fixture, so the two cannot drift.
- `ping` answers `{ "protocol": 1, "version" }`.

## Projects

| op | Request | Result |
| --- | --- | --- |
| `project.open` | `root`, `config` (optional: a manifest to read in place of the folder's `bomcad.toml`) | `{ "project": "p1", "id", "name", "root", "places": ["parts", "checks", ...], "problems": [{ "file", "line", "key", "message" }], "counts": { "parts", "kinds": { "made": 3, ... }, "with_model", "with_print", "fits", "rules", "changes", "guides", "files" }, "catalog", "manifest", "took_ms", "standing": { "checks", "pass", "fail", "unmeasured", "measuring", "not_measured", "failing": [ids] } }`. `standing` is where the checks stand from what the engine already knows, measuring nothing: `not_measured` counts those it has no result for yet. Opening an open root returns the same handle. |
| `project.close` | `project` | `{}` |
| `project.refresh` | `project`, `paths` (optional: the files that changed, absolute or from the root) | `{ "changed": [{ "kind": "model" \| "catalog" \| "print" \| "guide" \| "change" \| "rules", "names": [...] }] }`: part ids for `model` and `catalog`, files from the root for `print`, `guide` and `rules`, change ids for `change`. The folder is read again; when a model, the catalog, a print, the rules or `bomcad.toml` changed, the checks are measured again in the background (below), and those whose inputs did not change keep their results. |
| `project.sample` | | `{ "root" }`: [`examples/pump-mount`](../../examples/pump-mount), unpacked into the cache. |

`places` lists only the places the project has anything for, in the order the app shows them:
`parts`, `checks`, `changes`, `guides`. `problem.line` and `problem.key` are `null` when a
problem has none.

## Parts

| op | Request | Result |
| --- | --- | --- |
| `parts.list` | `project`, `query` (optional) | `{ "sections": [{ "title", "items": [Item] }] }` |
| `part.details` | `project`, `name` | `{ "item": Item, "sections": [{ "title", "rows": [Row] }] }` |
| `view.details` | `project`, `view` | `{ "title", "subtitle", "item"?: Item, "sections": [{ "title", "rows": [Row] }] }`: the details pane for any view (below). |
| `thumb` | `project`, `name`, `px` (the long side, 16 to 2048), `was` (optional: `previous` or a digest's first digits) | `{ "path" }`: a PNG in the cache, drawn if it was not there. With `was`, the thumbnail of that kept version of the model ([Versions](#versions)), raising no event. |

`parts.list` gives the roots first under **Products**, then, with a catalog, **Assemblies**,
**Made**, **Bought**, **Tools**, **Other kinds** and **Other files**; without one, a section
per folder, titled with the folder's path (the top folder with the project's name). A section
with no items is left out. `query` keeps the parts whose id, name, description, alias, maker
number or model file holds it, ignoring case.

`part.details` sections, each only when it has rows: **Identity** (Id, Name, Description, Kind,
Aliases, Maker number, Folder), **Model** (File, Triangles from, Size, Solids, Triangles,
Also drawn by; Could not read when the file could not be), **Groups** (a row per group of the
model's solids: its name, then its solid globs), **Contains and used in** (Contains: the bom's
children, or Solids: each solid of a model of several, shown alone; Used in), **Print**,
**Fits**, **Documents** (Guides as links, other files as values), **More**. A links row may
also carry a `value` ("and 40 more"). Reading the model never holds up another request.

`view.details` answers for every view `view.resolve` takes, sections each only when they have
rows:

| View | `item` | Sections |
| --- | --- | --- |
| `3d` | the part's | **Compare** for a view with `compare` (Summary, Shape, Against with its Digest, Changed, Added, Removed, Volume added, Volume removed or Volume, Moved up to, Size, Size before: `compare.summary` in words), or **Version** for one with `was` alone (Read, Digest); **Selection** (one row, `{ "label": "Pick", "copy" }`, holding the view's whole `pick` text, lines joined by newlines), then `part.details`' |
| `print` | the part's | **Print** (File, Plate, Layers, Time, Filament, Material, Nozzle, Printer, Slicer, Sliced: the slice's summary, the file's own time when the archive states none; Slice: current status with supporting evidence and a stale flag for outdated plates), then the part's sections but its own Print |
| `fit` | the part's, for `fit/<part>` | **Fit** (Kind, Meant, Pull, Travel meant, Scene; for a part with no declared fit only Against), **Sides** (Moves and Against: links to the parts, else the solid globs), **Measured** (State, Least clearance, Interference, Travel free, Why not, Measured at, and a link to the check; for two solids with no declared fit, "Measured on the stage") |
| `check/<id>` | | **Check** (Statement, Kind, State, Measured, Meant, Measured at, Why not, Found: the evidence as lines, Evidence: a link that draws it) |
| `check` | | **Checks**: how many pass, fail, are measuring and are not measured |
| `change/<id>` | | **Change** (Title, Date, Commit, Pictures, Parts) |
| `guide/<file>` | | **Guide** (Title, File, Summary, Pages, Parts) |

A state is in words (Passes, Fails, Being measured, Not measured); Measured at is a date and
time in UTC (`2026-12-11 14:03 UTC`).

`thumb` draws the part's solids of its first model, `px` × ¾`px`, on a transparent background
with feature edges, from the direction 1, -1.25, 0.8, orthographic and framed so every point of
those solids falls inside the picture with 4% to spare at its tighter edges (as Finder's
thumbnails are framed), one at a time on a low-priority thread. It is drawn from the engine's one
model of the file, which every view of it shares: a file a view shows is not read again, and a
large file no view shows is let go once its thumbnail is drawn.
Thumbnails are kept by the model file's digest, the solids, the size and the look. When one is
drawn the engine raises `{ "event": "thumb.ready", "project", "name", "path" }`; an Item's
`thumb` is set once one has been drawn for the file as it is now.

```json
Item = {
  "name": "BVM-0002",            // what a link's NAME is
  "title": "Manifold block",
  "subtitle": "BVM-0002",         // absent when it would repeat the title
  "kind": "made",                // assembly | made | bought | tool | file | other
  "views": ["3d", "print", "fit"],
  "marks": { "print": true, "failing": false },
  "thumb": "/abs/cache/ab12.png"  // absent until drawn; "thumb.ready" follows
}
Row = { "label": "Size", "value": "120 × 64 × 40 mm" }
    | { "label": "Used in", "links": [{ "title": "Bench valve module", "view": View }] }
    | { "label": "Pick", "copy": "…pick text…" }
    | { "label": "Sliced", "value": "2026-12-11T08:53:48", "time": "2026-12-11T08:53:48", "lead"?: "The version read" }
    | { "label": "Digest", "value": "e4838ab3f975", "code": true }
    | { "label": "Slice", "value": "Matches the current model", "help": "Matching geometry · 12720 mm³, …" }
```

A row with `time` is a moment: `value` is how an agent reads it, `time` the same moment in ISO
8601 (with its zone when it is known), which the app writes in the person's own date and time
format, after `lead` when there is one. A row with `code` holds code, such as a digest. A row
with `help` carries evidence for a tooltip. A Slice row includes `"stale": true` only when
the plate is out of date, so a client can offer to re-slice independently of the wording.

## Views and links

A `View` is a link as an object: `{ "view": "3d", "name": "BVM-0002", "highlight": ["motor"],
"cam": [1, -1, 0.6], ... }`, with the keys of [`LINKS.md`](../link/LINKS.md); lists are arrays,
numbers are numbers.

| op | Request | Result |
| --- | --- | --- |
| `link.parse` | `link` | `{ "view": View }` |
| `link.format` | `view`, `carrier` (`web` or `direct`; default `web`) | `{ "link" }` |
| `view.resolve` | `project`, `view` | What a stage needs to draw it: `{ "title", "subtitle", "stage": { "scene": { "file", "units", "up" }, "solids": [...], "print": { "file", "plate" }, "fit": { "a": [...], "b": [...], "pull", "meant": [lo, hi] } }, "view", "fits"? }` |

`view.resolve` refuses a view `link.format` would refuse. A `3d` view with `was` and no `compare`
resolves to the kept scene of that version (`scene.file` in the cache, `units` and `up` `null`),
its `view.was` the version's digest's first 12 digits, its subtitle ending "as it was" and when
it was read; a version not kept is `not_found`. With `compare`, `scene` stays the file as it is
now and `view.was` names the version compared against when one is kept; when none is, the view
resolves as it is and the stage says the earlier version is no longer kept. Resolving a view
notes the model file it reads as that file's current version. `stage` is `null` for a view with
nothing to draw (checks, changes, guides, parts and materials).
`title` is what a tab shows: a part's name, a fit's name, a check's statement (the title
`checks.list` gives it; a check that does not exist is `not_found`), a change's or a guide's
title.

`fit/NAME` accepts a declared fit ID, `A+B`, a part or a model file. A part opens its
first declared fit in `bomcad.toml` order. Its `fits` array lists every matching fit
as `{ "id", "name", "state" }`. With no declared fit, `stage.fit` is `null` and
`stage.scene` is the same model as the part’s 3D view. The app lists its solids and
lets the user pick two. The `moving` option selects the first solid. Adding `fixed`
measures the pair in that model, even when the part has a declared fit. The part ID
stays in `view.name`. For an ad hoc pair the range `[0, null]` distinguishes overlap
from clearance without assuming a target tolerance.
`scene.file` is the file read (an `X.step.mesh` for `X.step`); `units` and `up` are `null` when
the project states none. `solids` are the globs of the thing viewed, empty for all of the file.
`print` is `null` for a part that has no sliced file. `fit.meant[1]` is `null` when the fit
has no most (`clear`), and `pull` `null` when the project states none. `view` is the view with
`project` (the project's id), `in` (its root) and every default filled in: `edges` for the
model views, `plate` and `color` for `print`, `pose` and `map` for `fit`. A subtitle is the
part's id and the project's name, `·` between.

## Measuring, pictures and picks

The scene questions (`where`, `around`, `features`, `gap`, `overlap`, `move`, `section`, `ray`,
`info`, `render`, `list`, `check`) are in [`COMMANDS.md`](../cli/COMMANDS.md). Each takes
either `scene` (an absolute path, with optional `units` and `up`) or `project` with a `name`
(the part's first model, read as the project says). A selector that matches several solids is
`ambiguous`, one that matches none `not_found`, a file that cannot be read `unreadable`.

## Checks, prints, fits and the rest

| op | Request | Result |
| --- | --- | --- |
| `checks.list` | `project` | `{ "checks": [{ "id", "kind", "title", "state": "pass" \| "fail" \| "measuring" \| "unmeasured", "measured", "meant", "reason", "evidence", "next", "at", "view": View, "evidence_view": View }], "counts": { "pass": 6, ... } }`, at once. `measured` and `reason` are plain sentences without paths. A `print:` check's `evidence` is `{ "said", "next", "model", "slice" }`: the evidence in a sentence, the next step, and the model and sliced files from the root; a failing one has the next step as `next` too. |
| `check.run` | `project`, `id` (optional) | The same, measured now and waited for: every check, or the one named. |
| `print.summary` | `project`, `name`, `plate` (optional) | The [print crate's](../print) summary of that plate (`plates`, `layers`, `seconds`, `filament`, `grams`, `features`, `nozzle`, `printer`, `slicer`, `sliced_at`, ...) with `file`, `plate`, `stale` (`true` when the slice is not of the part's model as it is now, `false` when it is, `null` when that could not be told) and `slice` (`state`: `current`, `stale` or `unknown`; `verdict`: the verdict in a few words, "Matches the current model", "Older than the model: slice again" or "Could not be compared: " and why; `why`: what was found in a plain sentence, without paths or measures; `said`: the evidence in a sentence; `next`: for a stale slice, the model file to slice again and where to save the slice). How it is decided is the `print:` check's rule, below. |
| `print.targets` | | `unsupported`: the app finds what on the Mac can print or slice. |
| `fit.measure` | `project`, `fit` (a fit's id, or a part with a declared fit) or `a` and `b` (part ids or solid globs). Add `model` (part ID or file) to choose two named solids in that assembly and get `meant: null`. | `{ "state": "fits" \| "tight" \| "loose" \| "cuts" \| "unmeasured", "least": { "mm", "at": [x, y, z], "on_b" }, "meant": [lo, hi], "interference_mm3", "travel": { "free_mm", "meant_mm", "meets" }, "pull": [x, y, z], "summary", "a", "b", "reasons", "view": View, "report" }`: `a` and `b` are the two sides' solids as the summary names them: `report` is the [fit crate's](../fit) whole report. `travel.meets` names the solid `a` meets first along the pull, `null` when nothing is in the way; the summary says the pull in words. |
| `fit.choices` | `project`, `name` (a fit's id, `A+B`, or a part or solid glob), `neighbours` (optional, default `true`) | What a fit view can move to: `{ "scene", "side": [globs], "solids": [names], "neighbours": [{ "name", "mm" }], "fits": [{ "id", "name", "state" }] }`. `fits` comes first in what the app offers: the declared fits that name the same part, each with the state its check last had (`pass`, `fail`, `measuring` or `unmeasured`). `side` is what the name's part (`A`, the fit's `a`, or the part named) stands for in the scene; `solids` the scene's other solids in name order; `neighbours` those within 25 mm of it, nearest first. Of a flat scene file only the side and the solids whose boxes come within 25 mm of it are read. |
| `bom` | `project`, `name` (optional: an assembly; default the products, else every assembly no other contains), `quantity` (optional: units to build, default 1), `tree` (optional, default `false`) | `{ "of": [{ "id", "name", "kind", "maker_number", "quantity" }], "make": [Line], "buy": [Line], "tools": [Line], "other": [Line], "view" }`, each `Line` being `{ "id", "name", "kind", "maker_number", "quantity", "unit", "used_in": [{ "id", "name", "quantity" }] }`: every part the assemblies take, rolled up through their sub-assemblies (a part whose catalog entry has a bom, or of kind `assembly`), one line per part and unit with the total and each assembly it is used in. A tool no bom names is listed with `quantity` `null`. With `tree`, `{ "of", "tree": [{ ...part, "quantity", "unit", "items": [...] }], "view" }` keeps the nesting, each quantity for the whole build. `view` is the Materials view of that assembly (of the default product when there are several) and quantity. |
| `changes.list` | `project` | `{ "changes": [{ "id", "title", "date", "commit", "parts", "pairs": [{ "label", "number", "caption", "before", "after" }], "pictures", "view" }], "on_disk": [{ "file", "name", "modified", "previous" }] }`: recorded changes newest first, and the model files whose size or time changed since the engine last opened the project; `previous` is `true` when an earlier version of that file is kept, so it can be compared. A pair is `<label>-before` and `<label>-after` ([`PROJECT.md`](../project/PROJECT.md)), in the order `views.json` lists them, with its `caption` (else `null`); `number` is the label's leading number, else `null`; `before` or `after` is `null` when that picture is missing. `pictures` is every picture in the change's folder whose name ends in `-before` or `-after`, sorted by name. |
| `change.get` | `project`, `id` | One change as above, with `body` (the prose), `views` (`views.json`), `more` and `dir`. |
| `guides.list` | `project` | `{ "guides": [{ "name", "title", "summary", "pages", "section", "parts": [...], "path", "modified", "more", "view" }] }`: `pages` is `null` when the PDF's page objects are packed out of sight; the app draws covers. `section` is the shelf a guide is shown on: its folder from the root, two folders deep at most, or the project's name for a guide at the root. |
| `build.plan` | `project`, optional `name` of an assembly and `quantity` (1 to 1,000,000) | `{ "id", "name", "quantity", "assemblies": [{ "id", "name", "model" }], "rows": [Row], "stock": [Stock], "cost", "currency", "minutes", "hourlyRate", "toBuy", "buildable", "missing", "unpriced", "unpricedLines", "partial", "costRoot", "view" }`, as [`PROJECT.md`](../project/PROJECT.md), Costs, labor and stock, describes. Without `name`, the product is `costRoot`, else the first of the roots with a bom. Each `Row` is `{ "id", "name", "kind", "assembly", "quantity", "unit", "unitCost", "cost", "minutes", "view", "printable", "usedIn" }`: one part the product takes, its quantity for the whole build, its direct cost for one (`unitCost`) and for the build, its labor minutes for the build, and the parts of this build it is used in. The top-level `cost` and `minutes` sum the parts that have them, the product's own labor included; `currency` is the ISO 4217 code of every amount, `null` for plain numbers; `hourlyRate` is `null` when no labor rate is known. `unpriced` counts parts without a bom and without a price, `unpricedLines` a ledger's price rows without an amount, `missing` bom lines naming no part; `partial` is `true` when a bom of the catalog could not be read whole. Each `Stock` is `{ "id", "name", "unit", "available", "incoming", "estimated", "needed", "shortage", "location", "counted", "order" }`: `available` is on hand less reserved, `incoming` on order, `needed` the requirement that reaches it after its parents were netted against stock, `shortage` what of that stock does not cover; `order` is present when it should be bought: `{ "packs", "pack", "quantity", "cost", "from", "number", "url", "leadDays" }`, `quantity` being what the packs hold. `toBuy` is `{ "cost", "unpriced", "lines", "sellers" }` over the order lines, and `buildable` `{ "quantity", "limitedBy": [{ "id", "name" }], "unknown" }`: the most builds the stock on hand covers, the bought parts short at one more, and how many parts needed then have no balance; both are `null` without a stock file of parts. `null` is always unknown, never 0. With a ledger's stock of `resources`, rows are its supplies, `needed` and `shortage` are given only for an allowance for this product, and nothing has an `order`. |
| `cost.summary` | Same as `build.plan` | The plan, when at least one part has a price. Returns `unsupported` when none has. |

`checks.list` answers at once. It measures what reads only names (`catalog`); every other
check (rules, fits, prints, solids) is measured in the background after
`project.open`, and after a `project.refresh` that changed a model, the catalog, a print, the
rules or the manifest: one check at a time, on one low-priority thread, never holding up another request. A
refresh lets go of a measurement of the older files. Each result is kept by a digest of the check
and of every file it reads (in the cache's `checks` folder too), so a check whose inputs are
unchanged keeps its result instead of being measured again. A check waiting its turn or being
measured is `measuring`, with `reason` "Being measured in the background; this updates on its
own."; `at` is when a check was measured, in seconds from 1970. As the measurer goes it raises
`{ "event": "checks.changed", "project", "ids": [...], "measuring": n }`: first with every check
it will measure, then once per check measured, `measuring` counting those left (0 when done).
`check.run` measures in the caller's thread and waits, keeping a result whose inputs are
unchanged. `measured` and `meant` are text for a person;
`evidence` is what the measure found (the problems, the rule's result, the solids left over).
`view` is the check itself (a fit's is its `fit` view); `evidence_view` is the view that draws
the evidence on a stage: a rule's scene in `3d` with the solids its result names lit (before a
run, the solids the rule names), a print check's `print`, a fit's `fit`, and a solids check's
model in `3d` with the solids left over lit. The catalog check has none.
A check that could not be measured is `unmeasured` with its `reason`, and is never a pass.

## Versions

When the engine reads a model file to show it (`view.resolve`, and the stages and pictures built
on it), to draw its thumbnail (`thumb`) or to measure it (a scene question with `project` and
`name`), it notes the file's bytes as that file's current version, on a low-priority thread.
When the file later changes, the version it had becomes its previous one. Each version is kept
as a flat scene file in the cache's `history` folder (a version 2 or 3 `.mesh` as it is; a
converted STEP file linked from the STEP cache, not copied; any other file read and written by
the scene writer), keyed by the file's path and digest, with an index per project listing each
file's last six versions, newest first. The versions of every project are kept under
`HISTORY_BYTES` (1 GiB): past it the oldest go first, never a file's current version or the one
before it.

| op | Request | Result |
| --- | --- | --- |
| `versions.list` | `project`, `name` (a part, or a model file from the root) | `{ "file", "versions": [{ "digest", "seen", "size", "current" }], "previous" }`: the versions kept of the model the name draws, newest first. `seen` is when the engine first read those bytes, seconds from 1970; `size` the file's bytes; `current` whether they are the file's bytes now. `previous` is the digest `was=previous` names, or `null`. |
| `compare.summary` | `project`, `name`, `was` (optional: `previous`, the default, or a digest's first digits) | `{ "file", "against", "words", "was": { "digest", "seen" }, "summary": { "same", "remeshed", "moved", "changed", "added", "removed", "shape_changed", "solids": [{ "name", "change", "closed", "added_mm3", "removed_mm3", "moved_mm", "moved_by", "size_before", "size_after" }], "added_mm3", "removed_mm3", "moved_mm", "size_before", "size_after", "words" }, "computed", "ms", "view" }`: the file as it is now against that version, measured now unless already kept. A version not kept is `not_found`. |
| `versions.storage` | `limit` (optional: bytes; 0 keeps no versions) | `{ "bytes", "limit" }`: what the kept versions and the comparisons made from them take on disk, and the most they may, set first when `limit` is given. A limit of 0 lets every version go and keeps none from then on, so nothing can be compared. |
| `versions.clear` | | `{ "bytes", "limit" }`: every kept version and comparison let go; the limit stays. |

Solids are matched by name, and compared a solid at a time, so no more than one solid of each
version is held at once. A solid whose triangles are the same in both versions is counted in
`same` and nothing is computed for it; `computed` counts the solids measured. Every other is
measured by how far each version's surface stands from the other's, sampled at every vertex,
edge midpoint and centroid, against what tessellation explains there: each mesh's chord error at
that place (estimated from how the surface's normal turns along each triangle's edges, zero on a
flat face) plus 0.001 mm. A solid whose surfaces nowhere stand further apart than that was
re-meshed: `change` is `remeshed` and it counts toward `remeshed`, not as a change of shape.
A solid that moved whole without changing shape is `moved`, with `moved_by` and how far in
`moved_mm`, and no volumes. `change` is otherwise `changed` (its shape changed), `added` or
`removed`; `shape_changed` says whether any solid changed shape, moved, was added or was
removed. For a changed solid closed in both versions, `added_mm3` and `removed_mm3` are measured with
the boolean engine and stated only as finely as `precision_mm3`, the volume the two meshes'
chord errors can enclose: rounded to the power of ten at or below it, and `null` when smaller (as
they are, unmeasured, when the change itself can enclose less, and for a solid of more than
400,000 triangles, `large`). An open solid's volumes are `null`, as are the totals then.
`moved_mm` is the farthest a surface moved beyond what tessellation explains; `mesh_mm` the
farthest any point of one mesh lies from the other; `moved_by` the translation when a solid moved
whole without changing shape. Sizes are the boxes' sides in mm. `words` says it in one or two
sentences: for a file only re-meshed, that the shape is unchanged and how far the meshes differ.
`against` names the version compared with: its digest's first 12 digits and when the engine first
read it; `words` is `summary.words` after it. `view` is the `3d` view of the difference.
Comparisons are kept in the cache by both versions' digests, the last twelve made.

## The agent connection (the Mac app only)

The app turns on its loopback MCP server for agents through `bc_call`, with these requests
([`agents.rs`](../ffi/src/agents.rs) answers them before the service sees them):

| op | Request | Result |
| --- | --- | --- |
| `agents.start` | `port` (0 lets the system choose), `token`, `next_free` (optional: when `port` is taken, try the next 20) | `{ "on": true, "port", "requests", "since" }`: `port` is the one bound. A port another app holds is the error `port_in_use`. |
| `agents.stop` | | `{ "on": false }` |
| `agents.status` | | `{ "on", "port", "requests", "since" }`: `requests` counts tool calls since the server started; `since` is seconds from 1970. |
| `agents.setup` | `port`, `token`, `command` (all optional: the running server's, and `bomcad`) | `{ "lines": [{ "app", "name", "paste": "command" \| "file", "file", "text", "note", "needs_command" }] }`, one per agent app; `needs_command` is `true` for a line that runs the `bomcad` command. |

Each tool call raises `{ "event": "agent.request", "tool", "at", "ms", "ok" }`, never its
arguments. The server answers about a folder only inside a project the app has open.

## Adding an op

Add its row here, its example to `fixtures/`, and a test that writes the example from a real
reply.

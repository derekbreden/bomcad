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
  `unsupported`, `could_not_measure`, `internal`. `message` says what happened; `hint` says
  what to do next when there is something to do. A failed reply has `elapsed_ms` too.
- A request with a key the op does not name is `bad_request`; a value of the wrong type is
  `bad_request`. Nothing is coerced.
- `project` is the handle `project.open` gave. A `name` is found as a link's `NAME` is
  ([`LINKS.md`](../link/LINKS.md)): a part's id, a file path from the root, then an alias; an
  alias more than one part has is `ambiguous`; a name that finds nothing is `not_found`, with the
  nearest names as its `hint`.
- Every reply's shape has an example in [`fixtures/`](fixtures) named `<op>.json` (and
  `error.json`), written by the engine's own tests from real replies against
  [`examples/pump-mount`](../../examples/pump-mount), with the project's folder written
  `/path/to/project`, the cache `/path/to/cache`, and times `1.0`. The Mac app's tests decode
  every fixture, so the two cannot drift.
- `ping` answers `{ "protocol": 1, "version" }`.

## Projects

| op | Request | Result |
| --- | --- | --- |
| `project.open` | `root`, `config` (optional: a manifest to read in place of the folder's `bomcad.toml`) | `{ "project": "p1", "id", "name", "root", "places": ["parts", "checks", ...], "problems": [{ "file", "line", "key", "message" }], "counts": { "parts", "kinds": { "made": 3, ... }, "with_model", "with_print", "fits", "rules", "changes", "guides", "files" }, "catalog", "manifest", "took_ms" }`. Opening an open root returns the same handle. |
| `project.close` | `project` | `{}` |
| `project.refresh` | `project`, `paths` (optional: the files that changed, absolute or from the root) | `{ "changed": [{ "kind": "model" \| "catalog" \| "print" \| "guide" \| "change" \| "rules", "names": [...] }] }`: part ids for `model` and `catalog`, files from the root for `print`, `guide` and `rules`, change ids for `change`. The folder is read again; measured checks are forgotten. |
| `project.sample` | | `{ "root" }`: [`examples/pump-mount`](../../examples/pump-mount), unpacked into the cache. |

`places` lists only the places the project has anything for, in the order the app shows them:
`parts`, `checks`, `changes`, `guides`. `problem.line` and `problem.key` are `null` when a
problem has none.

## Parts

| op | Request | Result |
| --- | --- | --- |
| `parts.list` | `project`, `query` (optional) | `{ "sections": [{ "title", "items": [Item] }] }` |
| `part.details` | `project`, `name` | `{ "item": Item, "sections": [{ "title", "rows": [Row] }] }` |
| `thumb` | `project`, `name`, `px` (the long side, 16 to 2048) | `{ "path" }`: a PNG in the cache, drawn if it was not there. |

`parts.list` gives the roots first under **Products**, then, with a catalog, **Assemblies**,
**Made**, **Bought**, **Tools**, **Kind not read** and **Other files**; without one, a section
per folder, titled with the folder's path (the top folder with the project's name). A section
with no items is left out. `query` keeps the parts whose id, name, description, alias, maker
number or model file holds it, ignoring case.

`part.details` sections, each only when it has rows: **Identity** (Id, Name, Description, Kind,
Aliases, Maker number, Folder), **Model** (File, Triangles from, Size, Solids, Triangles,
Also drawn by, a row per group; Could not read when the file could not be), **Contains
and used in** (Contains: the bom's children, or Solids: each solid of a model of several, shown
alone; Used in), **Print**, **Fits**, **Documents** (Guides as links, other files as values),
**More**. A links row may also carry a `value` ("and 40 more").

`thumb` draws the part's solids of its first model, `px` × ¾`px`, on a transparent background
with feature edges, from the direction 1, -1.25, 0.8, one at a time on a low-priority thread.
Thumbnails are kept by the model file's digest, the solids, the size and the look. When one is
drawn the engine raises `{ "event": "thumb.ready", "project", "name", "path" }`; an Item's
`thumb` is set once one has been drawn for the file as it is now.

```json
Item = {
  "name": "BVM-0002",            // what a link's NAME is
  "title": "Manifold block",
  "subtitle": "BVM-0002",         // absent when it would repeat the title
  "kind": "made",                // assembly | made | bought | tool | file | unknown
  "views": ["3d", "print", "fit"],
  "marks": { "print": true, "failing": false },
  "thumb": "/abs/cache/ab12.png"  // absent until drawn; "thumb.ready" follows
}
Row = { "label": "Size", "value": "120 × 64 × 40 mm" }
    | { "label": "Used in", "links": [{ "title": "Bench valve module", "view": View }] }
    | { "label": "Pick", "copy": "…pick text…" }
```

## Views and links

A `View` is a link as an object: `{ "view": "3d", "name": "BVM-0002", "highlight": ["motor"],
"cam": [1, -1, 0.6], ... }`, with the keys of [`LINKS.md`](../link/LINKS.md); lists are arrays,
numbers are numbers.

| op | Request | Result |
| --- | --- | --- |
| `link.parse` | `link` | `{ "view": View }` |
| `link.format` | `view`, `carrier` (`web` or `direct`; default `web`) | `{ "link" }` |
| `view.resolve` | `project`, `view` | What a stage needs to draw it: `{ "title", "subtitle", "stage": { "scene": { "file", "units", "up" }, "solids": [...], "print": { "file", "plate" }, "fit": { "a": [...], "b": [...], "pull", "meant": [lo, hi] } }, "view" }` |

`view.resolve` refuses a view `link.format` would refuse. `stage` is `null` for a view with
nothing to draw (`check`, `change`, `guide`, `parts`); `cost` and `build` are `unsupported`.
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
| `checks.list` | `project` | `{ "checks": [{ "id", "kind", "title", "state": "pass" \| "fail" \| "unmeasured", "measured", "meant", "reason", "evidence", "view": View, "evidence_view": View }], "counts": { "pass": 6, ... } }` |
| `check.run` | `project`, `id` (optional) | The same, measured now: every check, or the one named. |
| `print.summary` | `project`, `name`, `plate` (optional) | The [print crate's](../print) summary of that plate (`plates`, `layers`, `seconds`, `filament`, `grams`, `features`, `nozzle`, `printer`, `slicer`, `sliced_at`, ...) with `file`, `plate` and `stale` (`true` when the model changed after the slice; `null` when either file's time is unknown). |
| `print.targets` | | `unsupported`: the app finds what on the Mac can print or slice. |
| `fit.measure` | `project`, `fit` or `a` and `b` (part ids or solid globs) | `{ "state": "fits" \| "tight" \| "loose" \| "cuts" \| "unmeasured", "least": { "mm", "at": [x, y, z], "on_b" }, "meant": [lo, hi], "interference_mm3", "travel": { "free_mm", "meant_mm" }, "pull": [x, y, z], "summary", "reasons", "view": View, "report" }`: `report` is the [fit crate's](../fit) whole report. |
| `fit.choices` | `project`, `name` (a fit's id, `A+B`, or a part or solid glob), `neighbours` (optional, default `true`) | What a fit view can move to: `{ "scene", "side": [globs], "solids": [names], "neighbours": [{ "name", "mm" }], "fits": [{ "id", "name" }] }`. `side` is what the name's part (`A`, or the fit's `a`) stands for in the scene; `solids` the scene's other solids in name order; `neighbours` those within 25 mm of it, nearest first, from `around`; `fits` the declared fits that name the same part. |
| `changes.list` | `project` | `{ "changes": [{ "id", "title", "date", "commit", "parts", "pairs": [{ "number", "before", "after" }], "pictures", "view" }], "on_disk": [{ "file", "name", "modified" }] }`: recorded changes newest first, and the model files whose size or time changed since the engine last opened the project. `pictures` is every picture in the change's folder whose name ends in `-before` or `-after`, sorted by name. |
| `change.get` | `project`, `id` | One change as above, with `body` (the prose), `views` (`views.json`), `more` and `dir`. |
| `guides.list` | `project` | `{ "guides": [{ "name", "title", "summary", "pages", "section", "parts": [...], "path", "modified", "more", "view" }] }`: `pages` is `null` when the PDF's page objects are packed out of sight; the app draws covers. `section` is the shelf a guide is shown on: its folder from the root, two folders deep at most, or the project's name for a guide at the root. |
| `cost.summary`, `build.plan` | `project`, ... | `unsupported` by this build. |

`checks.list` measures what reads only names and times (`catalog`, `print:`) and gives every
other check as it was last measured, or `unmeasured` with `reason` "not measured yet: run
check.run". `check.run` measures and remembers. `measured` and `meant` are text for a person;
`evidence` is what the measure found (the problems, the rule's result, the solids left over).
`view` is the check itself (a fit's is its `fit` view); `evidence_view` is the view that draws
the evidence on a stage: a rule's scene in `3d` with the solids its result names lit (before a
run, the solids the rule names), a print check's `print`, a fit's `fit`, and a solids check's
model in `3d` with the solids left over lit. The catalog check has none.
A check that could not be measured is `unmeasured` with its `reason`, and is never a pass.

## Adding an op

Add its row here, its example to `fixtures/`, and a test that writes the example from a real
reply.

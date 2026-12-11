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
  what to do next when there is something to do.
- A request with a key the op does not name is `bad_request`; a value of the wrong type is
  `bad_request`. Nothing is coerced.
- Every reply's shape has an example in [`fixtures/`](fixtures) named `<op>.json`, written by
  the engine's own tests. The Mac app's tests decode every fixture, so the two cannot drift.

## Projects

| op | Request | Result |
| --- | --- | --- |
| `project.open` | `root` | `{ "project": "p1", "id", "name", "root", "places": ["parts", "checks", ...], "problems": [{ "file", "line", "message" }] }`. Opening an open root returns the same handle. |
| `project.close` | `project` | `{}` |
| `project.refresh` | `project`, `paths` (optional: the files that changed) | `{ "changed": [{ "kind": "model" \| "catalog" \| "print" \| "guide" \| "change" \| "rules", "names": [...] }] }` |
| `project.sample` | | `{ "root" }`: the sample project, unpacked into the cache. |

`places` lists only the places the project has anything for, in the order the app shows them.

## Parts

| op | Request | Result |
| --- | --- | --- |
| `parts.list` | `project`, `query` (optional) | `{ "sections": [{ "title", "items": [Item] }] }` |
| `part.details` | `project`, `name` | `{ "item": Item, "sections": [{ "title", "rows": [Row] }] }` |
| `thumb` | `project`, `name`, `px` (the long side) | `{ "path" }`: a PNG in the cache, drawn if it was not there. |

```json
Item = {
  "name": "BVM-0002",            // what a link's NAME is
  "title": "Manifold block",
  "subtitle": "BVM-0002",         // absent when it would repeat the title
  "kind": "made",                // assembly | made | bought | tool | file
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
| `view.resolve` | `project`, `view` | What a stage needs to draw it: `{ "title", "subtitle", "stage": { "scene": { "file", "units", "up" }, "solids": [...], "print": { "file", "plate" }, "fit": { "a": [...], "b": [...], ... } } }` |

## Measuring, pictures and picks

The scene questions (`where`, `around`, `features`, `gap`, `overlap`, `move`, `section`, `ray`,
`info`, `render`, `pick`, `check`) are in [`COMMANDS.md`](../cli/COMMANDS.md). Each takes
either `scene` (a path, with optional `units` and `up`) or `project` with a `name`.

## Checks, prints, fits and the rest

| op | Request | Result |
| --- | --- | --- |
| `checks.list` | `project` | `{ "checks": [{ "id", "title", "state": "pass" \| "fail" \| "unmeasured", "measured", "meant", "view": View }] }` |
| `check.run` | `project`, `id` (optional) | The same, measured now. |
| `print.summary` | `project`, `name`, `plate` | `{ "file", "plate", "plates", "layers", "seconds", "filament": [{ "material", "grams", "metres", "color" }], "printer", "nozzle", "sliced_at", "stale": false, "features": [{ "type", "seconds", "grams" }] }` |
| `print.targets` | | `{ "apps": [{ "name", "bundle_id", "accepts": ["gcode.3mf", "3mf", "stl"] }] }`: what on this Mac can print or slice. |
| `fit.measure` | `project`, `fit` or `a` and `b` | `{ "state": "fits" \| "tight" \| "loose" \| "cuts" \| "unmeasured", "least": { "mm", "at": [x, y, z] }, "meant": [lo, hi], "interference_mm3", "travel": { "free_mm", "meant_mm" }, "pull": [x, y, z], "view": View }` |
| `changes.list`, `change.get` | `project`, `id` | Recorded changes, and models that changed on disk since last seen. |
| `guides.list` | `project` | `{ "guides": [{ "name", "title", "pages", "cover", "parts": [...] }] }` |
| `cost.summary`, `build.plan` | `project`, ... | See their fixtures. |

## Adding an op

Add its row here, its example to `fixtures/`, and a test that writes the example from a real
reply.

# The agent tools

What an agent is offered over MCP, by `bomcad mcp` (stdio, any folder on the Mac) and by the
Mac app's connection (loopback HTTP, only the folders the person has opened in the app). Every
tool only reads; none changes a file or what the app shows.

Each tool takes `project`, the project folder as an absolute path, opened when needed and read
again when its files change. `link` and `picture` take a `3d` view's `compare`, `was` and `wipe`
([links](../link/LINKS.md)), so an agent can show a person, or see for itself, what its own change did. `measure`, `link`, `picture` and `pick` take `scene`, one model
file, instead. Paths in replies are from the project root; lengths are millimetres, volumes
mm³, in the world frame with +Z up. Every reply that shows something carries the `link` to it
([links](../link/LINKS.md)), which the person opens when they choose.

| Tool | What it answers |
| --- | --- |
| `project` | What the folder holds: name, id, places, counts, the default scene, every problem with its file and line. |
| `parts` | The parts in the sidebar's sections, kept to those that hold `query`, each with its link. |
| `part` | One part's details (identity, model, contains and used in, print, fits, documents), with a link per view. |
| `link` | The link to any view: `3d`, `print`, `fit`, `check`, `change`, `guide` or `parts`, with the camera and how each solid is drawn. |
| `picture` | A PNG of a `3d`, `print` or `fit` view, drawn as the app draws it (a print's toolpaths, a fit's clearance colours, two versions compared), with its link in the caption. |
| `measure` | `info`, `where`, `around`, `features`, `gap`, `overlap`, `move`, `section` and `ray` on a model ([`COMMANDS.md`](../cli/COMMANDS.md)). |
| `compare` | What changed in a model since an earlier version the engine keeps (by default the one before its last change): solids changed, added and removed, volume added and removed, how far surfaces moved, the size before and after, in numbers and words, with the link to the compare view; `picture: true` draws that view instead (Difference unless `mode` says Wipe or Flip). |
| `fit` | How two parts meet: least clearance against the range meant, interference, travel, a verdict. |
| `print` | A sliced file's summary: layers, time, filament, and whether the slice is older than the model. |
| `checks` | Every check (rules, fits, the catalog, prints, solids a bom accounts for) as bomcad measured it in the background, at once, with evidence; `measure: true` measures now and waits. |
| `pick` | What a pasted pick names: the solid, the face, how far, the geometry measured there, and what made it. |
| `reference` | The full text of a format: `project` ([`PROJECT.md`](../project/PROJECT.md)), `rules`, `links`, `picks`. |

A failed call is a tool error whose first line says what happened and whose second says what to
do, with the nearest names when a name found nothing. An argument a tool does not take, or of
the wrong type, is refused by name before the tool runs.

The text an agent reads when it connects is [`INSTRUCTIONS`](src/lib.rs).

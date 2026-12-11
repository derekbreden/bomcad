# bomcad

The person's seat in a hardware project that agents work on.

An agent changes a part and hands you a link. You click it, and a Mac app shows that part, live:
turn it, cut it, check how it meets its neighbour, play its sliced print layer by layer, and
print it. Point at a face and paste what you pointed at back to the agent.

- **For the person:** a Mac app (in [`app/`](app), being built; [how it looks and behaves](app/DESIGN.md)).
- **For the agent:** the `bomcad` command, an MCP server, and the Rust libraries under
  [`crates/`](crates): measure gaps and overlaps, try a move, cut a section, draw a picture,
  read a pick, check a project's rules.
- **Between them:** [links](crates/link/LINKS.md) that open a view, and
  [picks](crates/pick/GRAMMAR.md) that name geometry.

A project is a folder. [What bomcad reads in it](crates/project/PROJECT.md).

## The command today

```bash
cargo install --path crates/cli
```

```bash
bomcad -s examples/bracket/bracket.mesh gap motor cover
```

```bash
bomcad -s examples/bracket/bracket.mesh render bracket.png --look
```

Every command is in [`crates/cli/COMMANDS.md`](crates/cli/COMMANDS.md); the file formats it
reads are in [`crates/io/FORMATS.md`](crates/io/FORMATS.md).

## Layout

| Path | What |
| --- | --- |
| `crates/scene` `io` `query` `manifold` `pick` `render` | Geometry: read files, measure, name what was pointed at, draw. |
| `crates/print` `fit` `project` `link` | Sliced prints, how two parts meet, project folders, links. |
| `crates/service` `mcp` `cli` `ffi` | One set of requests, answered to agents (MCP, command line) and to the app. |
| `app/` | The Mac app. |
| `web/viewer` | A web component that shows a scene in a page. |
| `step/` | Reads STEP files through OpenCascade. |

MIT licence.

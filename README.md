# bomcad

The person's seat in a hardware project that agents work on. [bomcad.com](https://bomcad.com)

Coding agents write CAD as code, export the models and slice the prints. The person keeps one
Mac app open. An agent hands them a link; the link opens a tab on exactly that view of the
project's files: a part in live 3D, a sliced print layer by layer with a Print button, two parts
where they meet with their clearances measured, a check with the geometry that shows it. The
person points at a face or an edge and pastes what they pointed at back to the agent.

![The bomcad window on the Fit view of the sample's pump and bracket: the bracket in pink, the pump in blue, 0.20 mm between them, and a panel that says Fits, 0.20 mm, meant 0.05 to 0.30.](docs/images/fit-1600.webp)

- **For the person:** a Mac app, in [`app/`](app) ([how it looks and behaves](app/DESIGN.md)).
  Headed to the Mac App Store; build it from source today.
- **For the agent:** the `bomcad` command, an MCP server (the app's own, or `bomcad mcp`), and
  the Rust libraries under [`crates/`](crates): measure gaps and overlaps, try a move, cut a
  section, draw the picture the app shows, read a pick, check the project's rules.
- **Between them:** [links](crates/link/LINKS.md) that open a view, and
  [picks](crates/pick/GRAMMAR.md) that name geometry.

A project is a folder. With no setup, bomcad lists its models, sliced prints, PDFs and recorded
changes; a `bomcad.toml` and a parts catalog say more ([`PROJECT.md`](crates/project/PROJECT.md)).
[`examples/pump-mount`](examples/pump-mount) is the built-in sample.

## Build the Mac app

Apple silicon, macOS 26, Xcode, [XcodeGen](https://github.com/yonaskolb/XcodeGen), Rust and Node.

```sh
(cd step && npm ci)              # the STEP reader the app ships
scripts/build-app.sh --release   # prints the path of Bomcad.app
open app/build/DerivedData/Build/Products/Release/Bomcad.app
```

## Install the command

```sh
cargo install --path crates/cli
bomcad project examples/pump-mount
bomcad --root examples/pump-mount checks
bomcad -s examples/pump-mount/cad/pump-mount.mesh gap pump cover
```

Reading STEP from the command needs Node and [`step/`](step) ([how it is found](crates/io/FORMATS.md#step-step-stp)).

## Connect an agent

In the app, open **Settings › Agents** and turn on **Let agents connect**. It shows the line to
paste into Claude Code, Codex, Antigravity, OpenCode, VS Code, Cursor or Claude Desktop. The
connection listens only on 127.0.0.1, only while switched on, and only answers requests that
carry its token.

Without the app, run the command as the agent app's MCP server over stdio:

```sh
claude mcp add bomcad -- bomcad mcp
```

## On your project's own site

[`web/viewer`](web/viewer) is `<bomcad-viewer>`, an element that shows a scene in a web page.
Its pick mode writes the same pick text the app copies, so a visitor can point at a part and
hand it to an agent. Copy the folder (not `tests/`, `demo.html` or the README) beside a scene file:

```html
<script type="module" src="/viewer/bomcad-viewer.js"></script>
<bomcad-viewer src="/scenes/pump-mount.mesh"></bomcad-viewer>
```

It runs on [bomcad.com](https://bomcad.com/#site); [its reference](web/viewer/README.md).

## Layout

| Path | What |
| --- | --- |
| `crates/scene` `io` `query` `manifold` `pick` `render` | Geometry: read files, measure, name what was pointed at, draw. |
| `crates/print` `fit` `project` `link` | Sliced prints, how two parts meet, project folders, links. |
| `crates/service` `tools` `mcp` `cli` `ffi` | One set of requests, answered to agents (MCP, command line) and to the app. |
| `app/` | The Mac app. |
| `web/viewer` | A web component that shows a scene in a page. |
| `step/` | Reads STEP files through OpenCascade. |
| `examples/` | The pump-mount sample and test scenes. |
| `docs/` | bomcad.com. `python3 scripts/build-site.py` makes its reference pages and copies the viewer into `docs/viewer/`. |

## Reference

[Links](crates/link/LINKS.md) · [Picks](crates/pick/GRAMMAR.md) ·
[Projects](crates/project/PROJECT.md) · [Agent tools](crates/tools/TOOLS.md) ·
[Commands](crates/cli/COMMANDS.md) · [File formats](crates/io/FORMATS.md) ·
[Fit](crates/fit/FIT.md) · [Print](crates/print/PRINT.md)

The same pages, rendered: [bomcad.com/reference](https://bomcad.com/reference/).

## Licence

MIT ([`LICENSE`](LICENSE)). Other people's work shipped with bomcad, including occt-import-js
and OpenCascade under the LGPL 2.1, is listed in [`THIRD-PARTY.md`](THIRD-PARTY.md).

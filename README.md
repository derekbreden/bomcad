# Bomcad

[Bomcad](https://bomcad.com) is a Mac app for reviewing mechanical designs with a coding agent.
Open a project folder, turn the assembly, check clearances and play a sliced print one layer at a time.

![Bomcad showing the pump mount, its parts and their quantities](docs/images/hero-3d-1600.webp)

## Try the pump mount

Choose **File → Open the Sample**. The [sample project](examples/pump-mount) includes the assembly,
the parts catalog, the sliced bracket, eight checks and a one-page assembly guide.

- Choose **Face** and click the pump. **Copy Pick** gives your agent [the exact geometry](crates/pick/GRAMMAR.md).
- Select **Bracket** in the sidebar. Switch between **3D**, **Print** and **Fit** in the toolbar.
- Open **Checks** to see the measurements behind a result. **Changes** compares the two versions
  of the bracket from the same angle.

[See the fit](docs/images/fit-1600.webp) · [Inspect a print](docs/images/print-1600.webp) · [Mac interface](app/DESIGN.md)

A [project](crates/project/PROJECT.md) can start as a folder of models, prints and PDFs.
Add a parts catalog and a `bomcad.toml` to describe assemblies and the fits that matter.
[Links](crates/link/LINKS.md) let you and your agent open the same view.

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

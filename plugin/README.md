# Agent plugin

The first-party Bomcad plugin puts `<bomcad-viewer>` directly inside **Antigravity** and **Codex**: click a CAD file to inspect it in a 3D tab, let your agent push updated views into a side panel as it edits geometry, click a face or edge to attach its exact pick to your next prompt, and jump to **Bomcad for Mac** in one click when you need native views.

In **Claude Code** the same plugin connects Bomcad's tools and its `bomcad-3d` skill, with PNG pictures and links in place of the live viewer.

## What it adds

| Surface | What it does |
| --- | --- |
| **Custom file viewer** | Claims `.mesh`, `.glb`, and `.stl` files so clicking a model opens an interactive 3D tab with Bomcad's icon. In Codex, editing the file reloads the view in place. |
| **Side / thread panel (`Bomcad 3D`)** | Your agent calls `view_3d` to open or update a model beside the chat (`.mesh`, `.glb`, `.stl`, plus `.step`, `.3mf`, and `.obj` converted on the fly by `bomcad`). Opening the panel manually lets you drop a local model onto the stage. |
| **Pick → Prompt** | Switch to **Pick**, click a face or edge, and click **Attach to prompt** to add a context pill or type a question in the inline **Ask…** bar. |
| **Open in Bomcad ↗** | Hands the current view off to Bomcad for Mac via its `bomcad.com/open` link. |

## Inside your agent vs. Bomcad for Mac

- **Inside your coding agent**: fast visual inspection without switching windows, agent-driven updates as geometry changes, and click-to-attach picks. Geometry payloads in the inline viewer are capped at **10 MiB** to match host limits.
- **Bomcad for Mac**: multi-million-triangle assemblies, interactive Fit clearance sections and seated/apart views, Print toolpath playback and Bambu Studio re-slicing, Materials and stock planning, and PDF guides.

## Install

First install the `bomcad` command (the plugin launcher looks in `~/.local/bin/bomcad`, `~/.cargo/bin/bomcad`, and `PATH`):

```sh
cargo install --path crates/cli
```

### Codex

Install straight from GitHub:

```sh
codex plugin marketplace add derekbreden/bomcad
codex plugin add bomcad@bomcad-local
```

Start a new Codex session to activate the plugin.

### Antigravity

From a local checkout of the repository:

```sh
agy plugin install ./plugin
```

### Claude Code

Install straight from GitHub:

```sh
claude plugin marketplace add derekbreden/bomcad
claude plugin install bomcad@bomcad-local
```

Start a new Claude Code session to activate the plugin. `claude mcp list` shows its server as `plugin:bomcad:bomcad`.

Claude Code draws no 3D tab or side panel. Your agent gets every read-only tool (`project`, `parts`, `bom`, `measure`, `compare`, `fit`, `print`, `checks`, `pick`, `picture`, and `link`) with plain-text and PNG replies, and the `bomcad-3d` skill tells it to answer a request to see a model with a `picture` and the link that opens the same view in Bomcad for Mac.

### With Bomcad for Mac

The plugin also works when connected to **Bomcad for Mac** over its local HTTP server (**Settings › Agents**), while installing the plugin adds the custom tab icon, the `bomcad-3d` skill, starter prompts, and standalone `bomcad mcp` access when the Mac app is closed.

## Other agent apps

In **Claude Desktop**'s chat, `bomcad mcp` renders standard MCP App inline and expandable views. Add the server to `~/Library/Application Support/Claude/claude_desktop_config.json` with the full path to the command, then quit and reopen Claude:

```json
{
  "mcpServers": {
    "bomcad": {
      "command": "/Users/you/.local/bin/bomcad",
      "args": ["mcp"]
    }
  }
}
```

In **OpenCode**, the exact same server provides all read-only MCP tools with plain-text and PNG replies.

## Rebuilding the viewer bundle

The single-file viewer HTML lives in `web/mcp-app/` and is embedded into the `bomcad` binary at compile time (override live with `BOMCAD_VIEWER_HTML=/path/to/viewer.html` while iterating):

```sh
(cd web/mcp-app && npm ci && npm run build)
```

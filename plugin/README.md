# Connect an assistant to Bomcad

Ask your assistant to check a clearance, find the order behind a shortage or compare this month's
spending with last month's. If you ask for a change, such as a purchase order, follow the link in
the reply to **Pending Review** in Bomcad. Check the supplier, quantity, price and date there before
you approve the order.

## Choose what to share

- **Folders open in Bomcad for Mac.** Open **Settings › Agents** and copy the connection command
  for your assistant. Keep the app open while you work. The command includes a private address.
- **A local folder.** Install the plugin below and give your assistant the full path to a project or
  company folder. It starts `bomcad mcp` on your computer. The app can be closed.
- **A company on a server.** Open **Agents** in that company to create a token for its web API.
  The token lets a script read records and submit drafts. A person in Bomcad decides whether to
  approve them. Keep the token private.

See the [assistant tools](../crates/tools/TOOLS.md) for the files you can open, the questions each
tool answers and the changes you can draft.

## Install the local plugin

First check that `bomcad --version` works in a terminal. To install the command from a checkout of
this repository, run `cargo install --path crates/cli` from its top folder.

### Claude Code

```sh
claude plugin marketplace add derekbreden/bomcad
claude plugin install bomcad@bomcad-local
```

Start a new session. Run `claude mcp list` to check the connection.

### Codex

```sh
codex plugin marketplace add derekbreden/bomcad
codex plugin add bomcad@bomcad-local
```

Start a new session. Try opening a model in the **Bomcad 3D** panel.

### Antigravity

Run this from the top folder of the repository, then start a new session.

```sh
agy plugin install ./plugin
```

## Connect through MCP directly

Any assistant that supports local MCP servers can run `bomcad` with the argument `mcp`.
For Claude Code use `claude mcp add --scope user bomcad -- bomcad mcp`. For Codex use
`codex mcp add bomcad -- bomcad mcp`.

### OpenCode

Add this entry to `~/.config/opencode/opencode.json` or your project's `opencode.json`.

```json
{
  "mcp": {
    "bomcad": {
      "type": "local",
      "command": ["bomcad", "mcp"]
    }
  }
}
```

### Claude Desktop on Mac

Run `command -v bomcad` in Terminal. Use the path it prints for `command` in
`~/Library/Application Support/Claude/claude_desktop_config.json`, then quit and reopen Claude Desktop.

```json
{
  "mcpServers": {
    "bomcad": {
      "command": "/Users/you/.cargo/bin/bomcad",
      "args": ["mcp"]
    }
  }
}
```

## Check the connection

Ask for the parts in a project you know. If the assistant can't find Bomcad, check the full
path to the command. If it finds the wrong records, check which folder you gave it or which
company is open in the app.

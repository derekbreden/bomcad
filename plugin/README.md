# Bomcad Agent Plugin

The first-party Bomcad plugin connects external native agent harnesses (**Claude Code**, **Antigravity**, **Codex**, **OpenCode**, and **Claude Desktop**) directly to Bomcad across all three areas: **Engineering (3D CAD)**, **Operations (MRP & Inventory)**, and **Books (Dual-Basis Accounting)**.

Your agent reads live Bomcad data with strictly read-only MCP tools, analyzes receipts, PDFs, bank CSVs, or screenshots of Bomcad's Right-Side Properties Inspector natively inside your harness, stages deterministically verified drafts via `propose_*` tools into Bomcad's human **Pending Review** inbox, and hands you a clickable deep link (`web_route` / `bomcad_uri`) for 1-click approval — with zero in-app LLM chat and zero silent ledger mutations.

## What it adds

| Surface | What it does |
| --- | --- |
| **Engineering & 3D (`bomcad-3d`)** | Claims `.mesh`, `.glb`, and `.stl` files in Antigravity and Codex, pushes live 3D views to the `Bomcad 3D` side/thread panel via `view_3d`, resolves face/edge picks via `pick`, compares model revisions via `compare` / `fit`, and stages verified ECOs via `propose_eco`. |
| **Books & Accounting (`bomcad-books`)** | Reads live dual-basis financial statements (`books_statements`), dimension P&L (`books_dimension_pnl`), cash/AR/AP (`books_summary`, `books_invoices`, `books_bills`), bank lines & payee suggestions (`books_bank_lines`), 1099 thresholds (`books_1099`), and job profitability (`books_job_profitability`), then stages verified drafts (`propose_bank_categorizations`, `propose_vendor_bill`, `propose_quote`, `propose_batch_invoices`, `propose_journal`) into Pending Review. |
| **Operations & MRP (`bomcad-ops`)** | Searches all 21 master entities (`master_search`), inspects live FIFO stock & remnants (`books_stock`), runs branchable MRP what-if (`erp_what_if`), multi-plant ATP/CTP (`erp_atp`), 3D CPQ (`erp_configure`), and isolated deterministic analyzers (`erp_copilot_*`), then stages verified operational drafts (`propose_po`, `propose_build`, `propose_eco`) into Pending Review. |
| **Open in Bomcad ↗** | Returns clickable `https://bomcad.com/open#...` 3D view links and `bomcad://` / web proposal deep links so you inspect and approve every change in Bomcad with one click. |

## Human + Native Agent Harness Model

- **Read-only inspection**: All `project`, `parts`, `bom`, `measure`, `compare`, `fit`, `print`, `checks`, `pick`, `picture`, `link`, `view_3d`, `books_*`, `master_search`, `proposals_list`, and `erp_*` tools are strictly read-only (`readOnlyHint: true`).
- **Deterministic write staging**: All 8 `propose_*` tools run Rust pre-flight checks (balanced debits = credits, active Chart of Accounts, open fiscal period, acyclic BOMs, live 3D `bomcad-fit` clearance) and append **only** a `proposal.created` event to the tenant's Pending Review inbox (`proj_proposals`). They never directly post journals, bills, invoices, POs, or stock movements.
- **Native harness strength**: Use your agent harness directly to OCR supplier PDFs/receipts, parse bank statements, and read screenshots of Bomcad's Right-Side Properties Inspector — then stage verified drafts through MCP.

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

Start a new Codex session to activate the plugin and its three skills (`bomcad-3d`, `bomcad-books`, `bomcad-ops`).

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

Claude Code draws no inline 3D tab or side panel: your agent gets every read-only and `propose_*` tool with structured JSON and PNG `picture` replies, plus all three skills (`bomcad-3d`, `bomcad-books`, `bomcad-ops`) and clickable links into Bomcad.

### With Bomcad for Mac

The plugin also works when connected to **Bomcad for Mac** over its local HTTP server (**Settings › Agents**), while installing the plugin adds the custom tab icon, all three first-party skills, and standalone `bomcad mcp` access when the Mac app is closed.

## Other agent apps

In **Claude Desktop**, `bomcad mcp` serves all tools and standard MCP App views. Add the server to `~/Library/Application Support/Claude/claude_desktop_config.json` with the full path to the command, then quit and reopen Claude:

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

In **OpenCode**, the exact same server provides all read-only and `propose_*` MCP tools with structured JSON and PNG replies.

## Rebuilding the viewer bundle

The single-file viewer HTML lives in `web/mcp-app/` and is embedded into the `bomcad` binary at compile time (override live with `BOMCAD_VIEWER_HTML=/path/to/viewer.html` while iterating):

```sh
(cd web/mcp-app && npm ci && npm run build)
```

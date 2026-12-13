# Bomcad Agent Plugin

The first-party Bomcad plugin connects your external AI agent harness (**Claude Code**, **Codex**, **Antigravity**, **OpenCode**, and **Claude Desktop**) directly to Bomcad across all three areas: **Engineering** (3D CAD, CNC/G-code, Fit, Print, BOM, ECO), **Operations** (MRP II, Shop Floor Costing, Quality & CoCs, Sales/CPQ, SAP HANA Read-Only Sandbox), and **Books** (Dual-Basis Cash & Accrual Accounting).

Your agent reads live Bomcad state through **51 strictly read-only MCP tools**, inspects screenshots of Bomcad's always-on right-side **Properties Inspector** alongside receipts, supplier PDFs, or bank CSVs natively inside your harness, stages deterministically verified drafts through **11 `propose_*` tools** into Bomcad's human **Approvals** (`Pending Review`) inbox, and hands you a clickable deep link (`web_route` / `bomcad_uri`) for 1-click sign-off — with zero in-app AI chat and zero silent ledger mutations.

## What it adds (62 MCP tools & 3 skills)

| Surface / Skill | Tools covered | What it does |
| --- | --- | --- |
| **Engineering, 3D CAD & CNC (`bomcad-3d`)** | `project`, `parts`, `part`, `bom`, `link`, `picture`, `measure`, `compare`, `fit`, `print`, `checks`, `pick`, `reference`, `view_3d`, `open_model_file`, `viewer_bytes`, `cnc_analyze_part`, `cnc_analyze_gcode`, `remnants_list`, `quote_matrix_evaluate`, `eco_blast_radius`, `propose_eco`, `propose_bom_substitute` | Claims `.mesh`, `.glb`, and `.stl` files in Antigravity and Codex; updates the live `Bomcad 3D` side/thread panel via `view_3d`; resolves face/edge picks; checks clearances, prints, CNC billet/DFM/turning, Fanuc/Haas/Mazak/Siemens G-code staleness, bar-stock remnants, and ECO blast radius; stages 3D-verified ECO and BOM substitute proposals into Approvals. |
| **Operations, MRP II, Quality & HANA (`bomcad-ops`)** | `master_search`, `books_stock`, `remnants_list`, `proposals_list`, `mrp_md04`, `mrp_md07`, `mrp_pegging`, `work_order_costing`, `quality_coc_status`, `quote_matrix_evaluate`, `eco_blast_radius`, `erp_overview`, `erp_configure`, `erp_what_if`, `erp_atp`, `erp_pick_spare`, `erp_reconcile_hsm`, `erp_copilot_shortage`, `erp_copilot_invoice_match`, `erp_copilot_sap_repair`, `erp_approval_queue`, `hana_coverage`, `hana_lineage`, `hana_search_extensions`, `hana_compare_source`, `propose_po`, `propose_build`, `propose_mrp_reschedule`, `propose_stock_transfer`, `propose_bom_substitute`, `propose_eco` | Searches all 21 master entities; runs live multi-plant MRP II (`MD04`, `MD07`, upward pegging) and branchable what-if/ATP simulations; audits quoted-vs-actual job costing, fail-closed CoC readiness, and read-only SAP HANA sandboxes (`coverage`, `lineage`, `ZZ_*` extensions, live source parity); stages verified PO, Build, OMDU Reschedule, `SOBSL=40` Stock Transfer, BOM Substitute, and ECO drafts into Approvals. |
| **Books & Accounting (`bomcad-books`)** | `books_summary`, `books_statements`, `books_dimension_pnl`, `books_stock`, `books_invoices`, `books_bills`, `books_bank_lines`, `books_1099`, `books_job_profitability`, `master_search`, `proposals_list`, `propose_bank_categorizations`, `propose_vendor_bill`, `propose_quote`, `propose_batch_invoices`, `propose_journal` | Reads live dual-basis (`cash` / `accrual`) statements, dimension P&L, cash/AR/AP, bank/card lines & payee suggestions, 1099 thresholds, and job profitability; stages deterministically balanced bank categorizations, vendor bills, standard or Qty-Break quotes, recurring batch invoices, and manual/Period-13 adjusting journals into Approvals. |

### All 11 Human-Gated `propose_*` Write-Staging Tools

Every `propose_*` tool (`readOnlyHint: false`, `destructiveHint: false`, `idempotentHint: true`) runs deterministic Rust pre-flight verification (balanced debits = credits, active Chart of Accounts, open fiscal period, acyclic BOMs, live FIFO/unrestricted stock checks excluding Project Q-Stock, or live 3D `bomcad-fit` clearance) and appends **only** a `proposal.created` record into `proj_proposals`:

- **Books (5)**: `propose_bank_categorizations`, `propose_vendor_bill`, `propose_quote`, `propose_batch_invoices`, `propose_journal`
- **Operations & MRP II (5)**: `propose_po`, `propose_build`, `propose_mrp_reschedule`, `propose_stock_transfer`, `propose_bom_substitute`
- **Engineering (1)**: `propose_eco`

They never directly post journals, invoices, vendor bills, purchase orders, work orders, or stock movements. Every reply returns clickable `deep_link.web_route` and `deep_link.bomcad_uri` links into Bomcad's **Approvals** (`Pending Review`) inbox.

## Two Ways to Connect: Local Workspace vs. Draft-Only Agent Token (`bca_...`)

1. **Local open-file MCP (`bomcad mcp` via plugin or stdio)** — Reads your local CAD project folders and open-file tenant SQLite vaults (`<workspace>/.bomcad/v2/tenants/<slug>/workspace.sqlite` or standalone `vault_path`) directly with no separate server required. When `bomcad serve` is running against the same workspace, its SQLite watcher picks up newly staged proposals and pushes live SSE updates to the open UI automatically.
2. **In-app Agents button + Draft-Only Agent Token (`bca_...`)** — Click **Agents** in the Bomcad web/desktop workbench (or **Settings › Agents** on Mac) to mint a tenant-scoped `bca_...` token (enforcing `Role::Agent`: read + draft proposals only, cannot approve or execute) and copy ready-to-use commands or environment variables:

```sh
export BOMCAD_URL="http://127.0.0.1:3480"
export BOMCAD_TENANT="acme"
export BOMCAD_TOKEN="bca_..."
```

Pass `BOMCAD_URL`, `BOMCAD_TENANT`, and `BOMCAD_TOKEN` whenever your harness or scripts talk to `bomcad serve` over `/api/v2/tenants/$BOMCAD_TENANT/*`, or pass local `tenant_dir` (e.g. `/abs/path/to/workspace/.bomcad/v2/tenants/acme`) / `project` paths directly to `bomcad mcp` tools.

## Setup by Agent Harness

First install the `bomcad` binary (the plugin launcher checks `BOMCAD_BIN`, `~/.local/bin/bomcad`, `~/.cargo/bin/bomcad`, repo `target/`, Homebrew, and `PATH`):

```sh
cargo install --path crates/cli
```

### 1. Claude Code

Install the first-party plugin directly from GitHub (adds all 62 tools plus `bomcad-3d`, `bomcad-books`, and `bomcad-ops`):

```sh
claude plugin marketplace add derekbreden/bomcad
claude plugin install bomcad@bomcad-local
```

Start a new Claude Code session to activate (`claude mcp list` shows `plugin:bomcad:bomcad`). Claude Code does not render inline 3D tabs, so your agent uses `picture` PNG renders, structured JSON, and clickable deep links into Bomcad.

Or register standalone stdio MCP (optionally passing your `BOMCAD_*` env vars for HTTP API calls alongside local SQLite access):

```sh
claude mcp add --scope user \
  -e BOMCAD_URL="http://127.0.0.1:3480" \
  -e BOMCAD_TENANT="acme" \
  -e BOMCAD_TOKEN="bca_..." \
  bomcad -- bomcad mcp
```

To connect to **Bomcad for Mac** over its local loopback HTTP MCP endpoint instead, copy the `claude mcp add --scope user --transport http bomcad ...` command from **Settings › Agents**.

### 2. Codex

Install the first-party plugin directly from GitHub (adds 3D file tabs for `.mesh`/`.glb`/`.stl`, the live `Bomcad 3D` thread panel, all 62 tools, and all three skills):

```sh
codex plugin marketplace add derekbreden/bomcad
codex plugin add bomcad@bomcad-local
```

Start a new Codex session to activate. For standalone stdio MCP without the plugin, or to pass `BOMCAD_URL` / `BOMCAD_TENANT` / `BOMCAD_TOKEN`:

```sh
codex mcp add bomcad \
  --env BOMCAD_URL=http://127.0.0.1:3480 \
  --env BOMCAD_TENANT=acme \
  --env BOMCAD_TOKEN=bca_... \
  -- bomcad mcp
```

To attach to **Bomcad for Mac** over loopback HTTP, paste the `codex mcp add bomcad --url http://127.0.0.1:<port>/<token>/mcp` snippet from **Settings › Agents**.

### 3. Antigravity

Install the first-party plugin from a local checkout of the repository (adds 3D file tabs for `.mesh`/`.glb`/`.stl`, the live `Bomcad 3D` side panel, all 62 tools, and all three skills):

```sh
agy plugin install ./plugin
```

To connect to **Bomcad for Mac** over loopback HTTP, paste the `agy mcp add --header "Authorization: Bearer <token>" bomcad http://127.0.0.1:<port>/mcp` snippet from **Settings › Agents**. Export `BOMCAD_URL`, `BOMCAD_TENANT`, and `BOMCAD_TOKEN` in your shell or project `.env` if your agent also calls `/api/v2/*` directly with a `bca_...` token.

### 4. OpenCode

Add `bomcad` as a local stdio MCP server (all 62 read-only and `propose_*` tools with structured JSON, PNG `picture` replies, and clickable deep links) — or connect to **Bomcad for Mac** via `opencode mcp add bomcad --global --url http://127.0.0.1:<port>/<token>/mcp` from **Settings › Agents**.

In your OpenCode MCP configuration (`~/.config/opencode/opencode.json` or project `opencode.json`):

```json
{
  "mcp": {
    "bomcad": {
      "type": "local",
      "command": ["bomcad", "mcp"],
      "environment": {
        "BOMCAD_URL": "http://127.0.0.1:3480",
        "BOMCAD_TENANT": "acme",
        "BOMCAD_TOKEN": "bca_..."
      }
    }
  }
}
```

### Claude Desktop

Add `bomcad mcp` to `~/Library/Application Support/Claude/claude_desktop_config.json` with the full path to the `bomcad` binary, then quit and reopen Claude Desktop:

```json
{
  "mcpServers": {
    "bomcad": {
      "command": "/Users/you/.cargo/bin/bomcad",
      "args": ["mcp"],
      "env": {
        "BOMCAD_URL": "http://127.0.0.1:3480",
        "BOMCAD_TENANT": "acme",
        "BOMCAD_TOKEN": "bca_..."
      }
    }
  }
}
```

## Rebuilding the embedded 3D viewer bundle

The single-file MCP App viewer HTML lives in `web/mcp-app/` and is embedded into `bomcad` at compile time (override live with `BOMCAD_VIEWER_HTML=/path/to/viewer.html` while iterating):

```sh
(cd web/mcp-app && npm ci && npm run build)
```

See the complete [62-tool MCP reference](../crates/tools/TOOLS.md) for every tool name, CLI vs. MCP distinction, and exact `tenant_dir` / `workspace.sqlite` discovery rules.

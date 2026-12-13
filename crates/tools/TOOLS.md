# The agent tools (62 MCP tools)

Bomcad exposes **62 tools** over MCP — via `bomcad mcp` (JSON-RPC over stdio against local CAD project folders and open-file tenant databases) and via **Bomcad for Mac**'s local loopback HTTP endpoint (**Settings › Agents**, restricted to folders opened in the app):

- **51 strictly read-only tools** (`readOnlyHint: true`, `destructiveHint: false`, `idempotentHint: true`) that change nothing on disk.
- **11 human-gated write-staging `propose_*` tools** (`readOnlyHint: false`, `destructiveHint: false`, `idempotentHint: true`) that run deterministic Rust pre-flight verification and append **only** a `proposal.created` record into the tenant's **Approvals** (`Pending Review`, `proj_proposals`) inbox — never posting directly to ledgers, invoices, bills, POs, work orders, or stock movements.

## CLI commands vs. `bomcad mcp` JSON-RPC tools

Do not assume every MCP tool is a bare `bomcad <tool>` CLI subcommand:

- **Direct `bomcad` CLI scene & project commands**:
  - The **13 Engineering/CAD tools** in [`listing()`](src/lib.rs) (`project`, `parts`, `part`, `bom`, `link`, `picture`, `measure`, `compare`, `fit`, `print`, `checks`, `pick`, `reference`) are exposed **both** as MCP tools and as `bomcad <tool>` CLI subcommands backed by the exact same Rust checks and schemas, so CLI and MCP answers never diverge.
  - Direct scene commands (`info`, `where`, `around`, `features`, `gap`, `overlap`, `move`, `section`, `ray`, `convert`, `check`, `render`) operate on a CAD scene directly ([`COMMANDS.md`](../cli/COMMANDS.md)).
  - Dedicated workspace/server/migration/sandbox CLI subcommands: `bomcad serve`, `bomcad mcp`, `bomcad erp <families|configure|reconcile-hsm|validate-compliance|graduate>`, `bomcad migrate <quickbooks|sap>`, and `bomcad sandbox <hana-import|hana-coverage|hana-compare|hana-reset|hana-lineage|hana-search>`.
- **`bomcad mcp` JSON-RPC tools (all 62 tools)**:
  - The remaining **49 tools** — the 3 MCP App 3D viewer tools, 10 `erp_*` tools, 11 Books/Master/Proposals read tools, 7 CNC/Costing/Quality/ECO tools, 3 MRP II tools, 4 SAP HANA Sandbox tools, and all 11 `propose_*` write-staging tools — are invoked over MCP JSON-RPC (`bomcad mcp` or Mac loopback HTTP), not as bare `bomcad <tool_name>` CLI subcommands.

## Path & workspace discovery (never guess paths)

Different tool groups take different location arguments — every path argument must be **absolute**:

1. **CAD project & model tools** (`project`, `parts`, `part`, `bom`, `link`, `picture`, `measure`, `compare`, `fit`, `print`, `checks`, `pick`, `view_3d`, `open_model_file`, `viewer_bytes`, `cnc_analyze_part`):
   - Pass `project` (absolute folder holding `bomcad.toml` or model files; the engine re-reads any changed file before answering) or `scene` (one model file: `.mesh`, `.step`, `.stp`, `.glb`, `.gltf`, `.stl`, `.3mf`, `.obj`). `cnc_analyze_gcode` takes `path` (an NC file) or inline `gcode`.
   - Paths in replies are relative to the project root; lengths are millimetres and volumes are mm³ in the world frame (+Z up). `link` and `picture` support `compare`, `was`, and `wipe` ([links](../link/LINKS.md)) and every visual reply includes a clickable `link`.
2. **Open-file tenant database tools (`tenant_dir`)** — all `books_*`, `master_search`, `proposals_list`, all 11 `propose_*`, `remnants_list`, `work_order_costing`, `quality_coc_status`, `eco_blast_radius`, `mrp_*`, `hana_*`, and live v2 `erp_*`:
   - Pass `tenant_dir` as the absolute path to the tenant directory containing `workspace.sqlite` (and optional `company` code when a tenant holds multiple companies):
     - **Standard `bomcad serve --workspace <workspace>` layout**: `<workspace>/.bomcad/v2/tenants/<slug>` (database file is `<workspace>/.bomcad/v2/tenants/<slug>/workspace.sqlite`).
     - **Custom data root (`BOMCAD_DATA_DIR`)**: `$BOMCAD_DATA_DIR/v2/tenants/<slug>` (database file is `$BOMCAD_DATA_DIR/v2/tenants/<slug>/workspace.sqlite`).
     - **Read-only bare CAD Git checkouts** (where Bomcad writes zero files inside the CAD repo): `$HOME/.local/share/bomcad/v2-workspaces/<hash>/v2/tenants/<slug>`.
3. **Standalone Books vaults (`vault_path`)**:
   - Books read tools (`books_*`) also accept `vault_path` pointing to a standalone Books company directory containing `vault.json` + `server.sqlite` (or a legacy `<tenant_dir>/books_vaults/<company>/` directory when `workspace.sqlite` has no domain events).
4. **Legacy v1 workspaces (`workspace`)**:
   - `erp_*` tools prefer a v2 `tenant_dir` (`workspace.sqlite`) and fall back cleanly to legacy v1 ERP workspaces (`server.sqlite`, `ledger/events/`, or `state/erp_state.json`) when passed `workspace`.
5. **Stateless calculation & reference tools**:
   - `quote_matrix_evaluate`, `erp_configure`, and `reference` require no database directory.

## Engineering & 3D CAD tools (13 CLI + MCP tools)

| Tool | What it answers |
| --- | --- |
| `project` | What the folder holds: name, id, places, counts, the default scene, every problem with its file and line, and where the checks stand as the engine knows them. |
| `parts` | The parts in the sidebar's sections, filtered to those matching `query`, each with its link. |
| `part` | One part's details (identity, model, contains and used in, print, fits, documents), with a link per view. |
| `bom` | Quantities to make and buy for an assembly, with the link to Materials for that build. Use `quantity` for the build size and `tree` for a nested list. With `plan: true`, answers build cost, labor, stock coverage, shortages, order lines by seller, and buildable quantity (`build.plan` in [`API.md`](../service/API.md)). |
| `link` | The link to any view: `3d`, `print`, `fit`, `check`, `change`, `guide`, or `parts`, with camera and solid styling options. |
| `picture` | A PNG of a `3d`, `print`, or `fit` view drawn as the app draws it (toolpaths, clearance colours, two versions compared), with its link in the caption. |
| `measure` | `info`, `where`, `around`, `features`, `gap`, `overlap`, `move`, `section`, and `ray` on a model ([`COMMANDS.md`](../cli/COMMANDS.md)). `gap` and `overlap` accept globs (`*`, `?`): `overlap` of `*` and `*` lists every colliding pair, worst first. |
| `compare` | What changed in a model since an earlier version the engine keeps (default: previous): solids changed, added, removed, or only re-meshed, `shape_changed`, volume added/removed, surface displacement beyond tessellation, and before/after bounds, with a compare link; `picture: true` draws Difference, Wipe, or Flip. |
| `fit` | Check a declared fit against its target, or pass `model` with solids `a` and `b` to measure a pair in that assembly. Links to the same pair in Fit. |
| `print` | Layers, time, filament, and evidence about whether the slice matches the model. Choose an assembly's `component` by ID or use `solid` to prefer a matching component. |
| `checks` | Every check (rules, fits, catalog, prints, solids accounted for by a BOM) as measured in the background, with evidence; `measure: true` measures now and waits. |
| `pick` | What a pasted pick names: solid, face, distance, measured geometry, and CAD source record. |
| `reference` | The full text of a format: `project` ([`PROJECT.md`](../project/PROJECT.md)), `costs`, `rules`, `links`, `picks`, or `requests` ([`API.md`](../service/API.md)). |

## MCP App 3D Viewer tools (3 MCP-only tools)

| Tool | What it answers |
| --- | --- |
| `view_3d` | Opens or updates the interactive 3D MCP App side/thread panel (`ui://bomcad/viewer.html`) for a project model or scene file, with pick mode and a link to Bomcad for Mac. |
| `open_model_file` | Host-invoked custom file viewer (`ui://bomcad/file-viewer.html`) for `.mesh`, `.glb`, and `.stl` files in MCP App hosts (Antigravity, Codex). |
| `viewer_bytes` | App-only helper (`visibility: ["app"]`) streaming base64 geometry bytes to the interactive 3D viewer iframe without storing large payloads in the chat transcript. |

## CNC, Job Costing, Quality & ECO Blast-Radius tools (7 read-only MCP tools)

| Tool | What it answers |
| --- | --- |
| `cnc_analyze_part` | 3D CNC manufacturability, OBB billet sizing, standard bar-stock recommendation, hole/pocket/DFM extraction, alloy machinability (`6061-T6`, `7075-T6`, `316L`, `17-4PH`, `4140`, `Ti-6Al-4V`, `Inconel 718`, etc.), and lathe turning cycle-time analysis (`bomcad-query::cnc_analysis`). |
| `cnc_analyze_gcode` | Fanuc/Haas/Mazak/Siemens NC G-code parser (`bomcad-print::nc_gcode`) extracting tools, RPMs, feeds, Z-depths, rapid/cutting distances, estimated cycle time, and CAD SHA-256 staleness verification. |
| `remnants_list` | Live bar-stock remnants projected from `RemnantLedger` and `StockLedger::unified_stock_positions` in `TenantDb` with remaining usable length, saw kerf, valuation, heat number, rack location, MTR attachment, and DFARS compliance. |
| `quote_matrix_evaluate` | Multi-quantity CNC job-shop RFQ pricing matrix (`JobQuoteCostModelV2`) across mutually exclusive quantity tiers (never summed) with setup/CAM/FAI NRE amortization, attended vs. lights-out spindle rates, carbide tooling, outside-processing min-lot floors, scrap, and target margin. |
| `work_order_costing` | Live Quoted-vs-Actual `JobCostingSheet` for a Work Order from `TenantDb` aggregating net material (less remnant credits), setup vs. run labor, machine overhead, lights-out hours, outside processing, scrap, tooling, effective shop rate, and element variances. |
| `quality_coc_status` | Fail-closed Certificate of Conformance (CoC) readiness validator (`QualityEngine::validate_coc_readiness`) reporting `COC_EVIDENCE_MISSING` / `COC_INSPECTION_FAILED` or full inspection, calibrated-gauge, and NCR readiness. |
| `eco_blast_radius` | 3D CAD + live ERP ECO Blast-Radius Analyzer (`bomcad-ecm::compute_blast_radius`) quantifying subtractive-CNC rework impossibility, per-op WIP splits, scrap write-offs, Customer Change Order quote delta, and concrete disposition actions. |

## Multi-Plant MRP II & ERP Operator tools (13 read-only MCP tools)

| Tool | What it answers |
| --- | --- |
| `mrp_md04` | Live SAP-grade multi-plant MRP II (`run_mrp_v2`) Stock/Requirements (`MD04`) lists, planned orders, and OMDU exceptions hydrated directly from `TenantDb`. |
| `mrp_md07` | Live `MD07` Collective MRP Controller Exception Cockpit (`build_md07_cockpit`) and persisted exception triage records from `TenantDb`, filterable by plant and `mrp_controller`. |
| `mrp_pegging` | Multi-level upward pegging (`trace_supply_to_root_demands`) tracing any PO, WO, STO, or planned order document up to its root Sales Orders, WBS projects, or PIR forecasts. |
| `erp_overview` | Executive KPIs replayed live from a v2 `TenantDb` (`workspace.sqlite`) or legacy Enterprise Workspace: stock valuation & `0.00` GL reconciliation, multi-entity financials, MRP exceptions, ETO earned value, ECOs, SAP anomalies, and compliance pass rate. |
| `erp_configure` | Live 3D geometry-coupled CPQ configurator (`VT-MCR`, `HSM-CFG`): declarative constraint solving, Super-BOM/Super-Routing explosion, parametric 3D assembly generation, and live `bomcad-fit` clearance verification. |
| `erp_what_if` | Isolated branchable MRP II + finite-capacity APS what-if simulation (`InMemoryEventStore::fork_from`) returning exact `MrpDiff` shortages, delayed root orders, spend delta, and work-center bottlenecks. |
| `erp_atp` | Live multi-plant Available-to-Promise / Capable-to-Promise (`evaluate_atp_ctp`) across plants, live unrestricted stock, scheduled receipts, and intercompany STO transfer lanes. |
| `erp_pick_spare` | Read-only 3D-solid-pick spare-parts resolver walking multi-hop ECO supersession chains and required retrofit adapter kits on a shipped `InstalledAsset`. |
| `erp_reconcile_hsm` | Strictly read-only reconciliation of a hardware-studio ledger checkout into an isolated temporary event store verifying acyclic BOM integrity and exact-cent spend reconciliation. |
| `erp_copilot_shortage` | Isolated read-only Shortage / Reschedule + 3D Substitute Fit analyzer running branchable MRP What-If simulations and `bomcad-fit` clearance checks in an in-memory fork. |
| `erp_copilot_invoice_match` | Isolated read-only XML / EDI / IDoc Supplier Invoice 3-Way Match analyzer validating XRechnung UBL 2.1, SAT CFDI 4.0, ANSI X12 `810`, or SAP IDoc `INVOIC02` payloads against workspace POs and Goods Receipts. |
| `erp_copilot_sap_repair` | Isolated read-only SAP S/4HANA + Business One Dirty-Data Repair analyzer auditing workspace SAP extracts and synthesizing human-gated repair drafts. |
| `erp_approval_queue` | Inspects `pending_approval`, `approved`, `executed`, and `rejected` proposals replayed live from a tenant or workspace event store with RBAC metadata and evidence. |

## Books, Master Data & Pending Review Read tools (11 read-only MCP tools)

| Tool | What it answers |
| --- | --- |
| `books_summary` | Books company summary: company profile, cash & credit-card balances, AR/AP aging reconciled to GL, uncategorized bank lines, receipts inbox count, and open fiscal period status. Accepts `tenant_dir` or standalone `vault_path`. |
| `books_statements` | Dual-basis (`cash` or `accrual`) Profit & Loss, full expanded Balance Sheet, Multi-Bank Cash Flow reconciled to GL, and Trial Balance for any date range. |
| `books_dimension_pnl` | Profit & Loss grouped by analytical dimension (`enterprise`, `job_id`, `property_id`, `cost_center`, `class`, `field_tract`, `crew_id`, or `wbs`) under Cash or Accrual basis. |
| `books_stock` | Live FIFO stock positions, lot valuation, WIP balance, GL inventory reconciliation, and bar-stock remnants summary. |
| `books_invoices` | Customer invoices and estimates/quotes (including Qty-Break quotes) with open/overdue balances and GL AR (`1200`) reconciliation. |
| `books_bills` | Multi-line vendor bills and open/overdue Accounts Payable balances verified against GL `2100`. |
| `books_bank_lines` | Imported bank and credit-card statement lines (matched & unmatched) with deterministic payee-rule categorization suggestions. |
| `books_1099` | IRS 1099-NEC / 1099-MISC vendor threshold summary for a tax year, excluding card / 1099-K payments and exempt corporate entities. |
| `books_job_profitability` | Recurring service routes and job profitability P&L (revenue, crew labor, mileage, materials, and margin). |
| `master_search` | Search any or all 21 master entity kinds in a tenant's `TenantDb` (`MasterStore`: `company`, `plant`, `warehouse_bin`, `customer`, `vendor`, `item`, `service_item`, `bom`, `routing`, `work_center`, `sales_order`, `quote_estimate`, `work_order`, `purchase_order`, `purchase_requisition`, `planned_order`, `fixed_asset`, `loan`, `tax_profile`, `recurring_schedule`, `bank_connection`). |
| `proposals_list` | Query pending, verified, approved, rejected, and executed proposals from a tenant's `TenantDb` (`proj_proposals`) Approvals inbox. |

## SAP HANA Read-Only Sandbox tools (4 read-only MCP tools)

| Tool | What it answers |
| --- | --- |
| `hana_coverage` | SAP HANA Sandbox coverage scorecard (`HanaSandboxStore::latest_coverage`), GDPR/policy exclusions, `0L`/`2L`/`MBEW`/`TCURX`/`MANDT` tie-outs, and bounded inline `Z*` custom table previews (<= 100 rows). |
| `hana_lineage` | Lossless SAP source column lineage and `ZZ_*` append extension fields (`HanaSandboxStore::get_lineage` / `list_lineage_for_table`) per entity or SAP table. |
| `hana_search_extensions` | Full-text search across every preserved SAP `ZZ_*` append column and `Z*` custom table row (`HanaSandboxStore::search_extensions`). |
| `hana_compare_source` | Live HANA Sandbox vs. source parity reconciliation (`HanaSandboxStore::compare_vs_source` / `compare_vs_source_live`) comparing live `TenantDb` GL, PO, SO, and stock balances against the SAP snapshot or live SQLite/CSV mirror. |

## Human-Gated Write-Staging tools (11 `propose_*` MCP tools)

Every `propose_*` tool runs deterministic Rust pre-flight checks, aborts with 0 events if any check fails, appends **only** a `proposal.created` record to `proj_proposals` (`ProposalBus::propose`), and returns clickable `deep_link.web_route` and `deep_link.bomcad_uri` links for 1-click human sign-off:

| Tool | What it stages into Approvals (`Pending Review`) |
| --- | --- |
| `propose_bank_categorizations` | Batch bank/credit-card categorizations (single-line or split), validating active accounts, unmatched statement lines, and exact cent split totals. |
| `propose_vendor_bill` | Multi-line vendor bill (e.g. from harness OCR of a supplier invoice or receipt), validating positive totals, active GL accounts, open period, and duplicate guards. |
| `propose_quote` | Standard or mutually exclusive CNC Qty-Break customer quote, validating distinct tiers, non-negative rates, and active revenue accounts. |
| `propose_batch_invoices` | Recurring-route batch invoicing run across customer properties, validating positive rates, open period, and duplicate visit/property billing guards. |
| `propose_journal` | Manual or Period-13 CPA adjusting General Journal entry; fails closed if `total_debits != total_credits`, targeting inventory control (`1300..1390`), inactive accounts, or closed periods. |
| `propose_po` | Purchase Order with exact 6-decimal-place unit costs (`unit_cost_6dp`) and optional allocated landed-cost estimates (freight, duty, handling). |
| `propose_build` | Multi-component acyclic BOM build with direct labor, overhead, outside processing, scrap, optional serial validation, and optional FIFO stock coverage check. |
| `propose_eco` | Engineering Change Order with revision progression, acyclic BOM redlines, and optional live 3D `bomcad-fit` clearance / `bomcad-compare` geometry diffs (failing closed on clash). |
| `propose_mrp_reschedule` | MRP II OMDU `reschedule_po`, `cancel_po`, or `reschedule_wo` proposal verified against live workspace documents. |
| `propose_stock_transfer` | `SOBSL=40` cross-plant Stock Transfer Order (`StockTransferPayload`), verifying live source plant unrestricted stock (excluding Project Q-Stock) and failing closed on shortage. |
| `propose_bom_substitute` | BOM substitute swap (`BomSubstitutePayload`), gated by live 3D `bomcad-fit` clearance verification or verified gap/interference measurements, failing closed on clash. |

## Errors & agent instructions

A failed call returns a tool error whose first line states what happened and whose second line states what to do next (including nearest names when a name found nothing). Any unknown or mistyped argument is refused before the tool runs.

The exact instruction text an agent receives on MCP initialize lives in [`INSTRUCTIONS`](src/lib.rs).

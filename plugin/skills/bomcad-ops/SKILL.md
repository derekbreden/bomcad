---
name: bomcad-ops
description: >-
  Operate Bomcad Operations, multi-plant MRP II (MD04/MD07/pegging), CNC job
  costing and remnants, fail-closed Quality/CoCs, ECO blast radius, SAP HANA
  read-only sandboxes, inventory, purchasing, and builds from Claude Code,
  Codex, Antigravity, or OpenCode: query live state, stage verified operational
  proposals into Approvals, and return clickable deep links.
---

# Bomcad Operations

Use the `bomcad` MCP server to inspect master data, live FIFO stock and bar-stock remnants, multi-plant MRP II (`MD04` Stock/Requirements, `MD07` Controller Exception Cockpit, multi-level upward pegging), Shop Floor job costing, fail-closed Quality/CoC readiness, ECO blast radius, and read-only SAP HANA sandboxes — then stage deterministically verified drafts into Bomcad's human **Approvals** (`Pending Review`) inbox. There is no in-app AI chat and no direct operational posting by agents.

## 1. Read Properties Inspector screenshots & locate `tenant_dir`

- **Properties Inspector screenshots**: When the user shares a screenshot of Bomcad's always-on right-side **Properties Inspector** showing a part, work order, purchase order, MRP exception, remnant, CoC, or SAP HANA record, read exact IDs, plant codes, dates, quantities, and company codes directly from the image.
- **Tenant database path**: Pass `tenant_dir` as the absolute path to `<workspace>/.bomcad/tenants/<slug>` (containing `workspace.sqlite`) — or `$BOMCAD_DATA_DIR/tenants/<slug>`. Standalone ERP tools also accept `workspace` when inspecting `server.sqlite` / `state/erp_state.json` folders.

## 2. Inspect Master Data, Inventory & Live Multi-Plant MRP II (strictly read-only)

- `master_search` — search any or all 21 master entity kinds in `TenantDb` (`company`, `plant`, `warehouse_bin`, `customer`, `vendor`, `item`, `service_item`, `bom`, `routing`, `work_center`, `sales_order`, `quote_estimate`, `work_order`, `purchase_order`, `purchase_requisition`, `planned_order`, `fixed_asset`, `loan`, `tax_profile`, `recurring_schedule`, `bank_connection`).
- `books_stock` — live FIFO stock positions, lot valuation, WIP balance, GL inventory reconciliation, and bar-stock remnants summary.
- `remnants_list` — detailed bar-stock remnants from `RemnantLedger` and `StockLedger` with remaining usable length, saw kerf, valuation, rack location, heat number, MTR attachment, and DFARS melt-country compliance.
- `mrp_md04` — live SAP-grade multi-plant MRP II (`run_mrp_v2`) Stock/Requirements (`MD04`) lists, planned orders, and OMDU exceptions hydrated directly from `TenantDb` (preserving Q/E/O/InTransit stock isolation, FEFO `vfdat`, EORD source lists, EQUK quotas, and firmed PLOs).
- `mrp_md07` — live `MD07` Collective MRP Controller Exception Cockpit (`build_md07_cockpit`) and persisted exception triage records, filterable by plant and `mrp_controller` (`DISPO`).
- `mrp_pegging` — multi-level upward pegging (`trace_supply_to_root_demands`) tracing any `PO-*-L*`, `WO-*`, `PLO-*`, or `STO-*` up to its exact root Sales Orders, ETO WBS projects, or PIR forecasts.
- `proposals_list` — review existing staged proposals in `proj_proposals` before proposing duplicates.

## 3. CNC Job Costing, Quality/CoC, ECO Blast Radius & ERP Simulations (strictly read-only)

- `work_order_costing` — live Quoted-vs-Actual `JobCostingSheet` for a Work Order (net material less remnant credits, setup vs. run labor, machine overhead, lights-out spindle hours, outside processing, scrap, tooling, effective shop rate, and variances).
- `quality_coc_status` — fail-closed Certificate of Conformance (CoC) readiness validator (`QualityEngine::validate_coc_readiness`) reporting `COC_EVIDENCE_MISSING` / `COC_INSPECTION_FAILED` or full inspection, calibrated-gauge, and NCR readiness.
- `eco_blast_radius` — live 3D CAD + ERP ECO Blast-Radius Analyzer quantifying subtractive-CNC rework impossibility, per-op WIP splits, scrap write-offs, Customer Change Order quote deltas, and disposition actions.
- `quote_matrix_evaluate` — mutually exclusive multi-quantity CNC RFQ pricing matrix (`JobQuoteCostModelV2`) across tiers (never summed).
- `cnc_analyze_part` & `cnc_analyze_gcode` — 3D CNC billet/DFM/turning analysis and Fanuc/Haas/Mazak/Siemens NC G-code parsing + CAD SHA-256 staleness verification.
- `erp_overview`, `erp_what_if` (isolated branchable MRP II + finite-capacity APS simulation via `InMemoryEventStore::fork_from`), `erp_atp` (multi-plant ATP/CTP across STO transfer lanes), `erp_configure` (3D geometry-coupled CPQ with `bomcad-fit`), and `erp_reconcile_hsm`.
- Isolated deterministic analyzers (in-memory forks, never mutating live workspaces): `erp_copilot_shortage`, `erp_copilot_invoice_match` (XRechnung / CFDI 4.0 / EDI X12 `810` / SAP IDoc `INVOIC02` 3-way match), `erp_copilot_sap_repair`, and `erp_approval_queue`.

## 4. Inspect Read-Only SAP HANA Sandboxes (strictly read-only)

- `hana_coverage` — SAP HANA Sandbox import coverage scorecard, GDPR/policy exclusions, `0L`/`2L`/`MBEW`/`TCURX`/`MANDT` tie-outs, and bounded inline previews (<= 100 rows) of preserved `Z*` custom tables.
- `hana_lineage` — lossless SAP source column lineage and `ZZ_*` append extension fields per Bomcad entity or SAP table.
- `hana_search_extensions` — full-text search across every preserved SAP `ZZ_*` append column and `Z*` custom table row.
- `hana_compare_source` — live `TenantDb` GL (`ACDOCA`), open PO, open SO, and stock bucket reconciliation against the baseline SAP HANA snapshot or a live read-only SQLite/CSV HANA mirror.

## 5. Stage verified operational proposals with `propose_*`

Never assume an operational change was posted automatically. Stage verified drafts through deterministic Rust pre-flight checks into `TenantDb` (`proj_proposals`) — 6 operational/engineering tools below (alongside the 5 Books tools = 11 `propose_*` tools platform-wide):

- `propose_po` — procurement's Purchase Order with exact **6-decimal-place** unit costs (`unit_cost_6dp`, e.g. `"1.333333"` per inch of bar stock). Freight, duty and brokerage are capitalized onto its goods receipt from Money Out's "POs & landed cost" tab, and that receipt is what a supplier bill in Books matches.
- `propose_build` — completes a work order for a manufactured part (`finished_part`, `units`), creating the work order first when `work_order_id` names none. Approval backflushes the BOM components and, with `serials` (one per unit, no duplicates), shelves each finished unit under its own serial number; the reply's evidence shows what stock covers today.
- `propose_mrp_reschedule` — OMDU `reschedule_po`, `cancel_po`, or `reschedule_wo` proposal verified against live documents and dates.
- `propose_stock_transfer` — `SOBSL=40` cross-plant Stock Transfer Order verifying live source plant unrestricted stock (**strictly excluding Project Q-Stock**) and failing closed on shortage.
- `propose_bom_substitute` — BOM substitute swap gated by live 3D `bomcad-fit` clearance verification (`cad_project` + `fit_id`/`fit_a`+`fit_b`) or verified gap/interference measurements, failing closed on any clash.
- `propose_eco` — Engineering Change Order with revision progression, acyclic BOM redlines, and optional live 3D `bomcad-fit` clearance + `bomcad-compare` geometry diff evidence.
- (Use `propose_quote` when staging an RFQ customer quote or mutually exclusive CNC Qty-Break matrix into Approvals.)

## 6. Return clickable deep links for 1-click human sign-off

Every `propose_*` call returns the verified `ProposalRecord` plus `deep_link` (`web_route` and `bomcad_uri`, e.g. `/operations/US01/proposals/PROP-...` and `bomcad://operations/US01/proposals/PROP-...`). Always include:
1. The exact deterministic figures verified (6-dp costs, landed allocations, FIFO/unrestricted coverage, OMDU dates, job variances, or 3D clearance mm).
2. The clickable `deep_link` so the buyer, planner, or engineer opens Bomcad's **Approvals** (`Pending Review`) inbox and approves with one click.

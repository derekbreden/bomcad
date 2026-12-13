---
name: bomcad-ops
description: >-
  Operate Bomcad Operations, MRP (MD04/MD07), inventory, purchasing, builds,
  and ECOs from Claude Code, Antigravity, Codex, or OpenCode: query all 21
  master entities, run branchable MRP what-if simulations and deterministic
  analyzers, stage verified PO, Build, and ECO proposals into Pending Review,
  and return clickable deep links.
---

# Bomcad Operations

Use the `bomcad` MCP server to inspect master data, live FIFO stock, MRP requirements (`MD04` Stock/Requirements List and `MD07` Collective MRP Overview workflows), multi-plant ATP/CTP, and deterministic analyzers — then stage verified operational drafts into Bomcad's human **Pending Review** inbox.

## 1. Inspect master data, stock, and MRP state (strictly read-only)

- `master_search` — search any or all 21 master entity kinds in a tenant's `TenantDb` (`company`, `plant`, `warehouse_bin`, `customer`, `vendor`, `item`, `service_item`, `bom`, `routing`, `work_center`, `sales_order`, `quote_estimate`, `work_order`, `purchase_order`, `purchase_requisition`, `planned_order`, `fixed_asset`, `loan`, `tax_profile`, `recurring_schedule`, `bank_connection`).
- `books_stock` — inspect live FIFO inventory balances, lot valuation, WIP value, GL inventory reconciliation, and bar-stock remnants (e.g. `6061` bar stock).
- `erp_overview` — executive KPIs replayed live from an Enterprise Workspace (multi-plant stock valuation, exact `0.00` GL reconciliation, MRP exceptions, ETO Earned Value, ECOs).
- `erp_what_if` — run an isolated branchable MRP + Finite-Capacity APS What-If simulation (`InMemoryEventStore::fork_from`) for rush orders, supplier lead-time spikes, or work-center outages without mutating workspace state.
- `erp_atp` — evaluate live Multi-Plant Available-to-Promise and Finite-Capacity Capable-to-Promise across plants and intercompany STO lanes.
- `erp_configure` — run the live 3D geometry-coupled CPQ configurator (`VT-MCR`, `HSM-CFG`) with real `bomcad-fit` clearance verification.
- `erp_pick_spare` — resolve a 3D solid pick on a shipped serialized field asset through ECO supersession chains and retrofit adapter kits.
- `erp_reconcile_hsm` — verify acyclic BOM integrity and exact-cent spend reconciliation on a hardware-studio ledger in an isolated temporary store.
- `proposals_list` — review existing staged proposals in `proj_proposals` before creating new ones.

## 2. Run isolated deterministic analyzers

All `erp_copilot_*` tools run inside isolated in-memory forks and never mutate live workspaces:

- `erp_copilot_shortage` — analyze MRP shortages, cross-plant STO transfers, vendor expedites, and real `bomcad-fit` 3D substitute candidates.
- `erp_copilot_invoice_match` — validate and 3-way-match incoming XRechnung XML, CFDI 4.0 XML, EDI X12 `810`, or SAP IDoc `INVOIC02` invoices against Purchase Orders and Goods Receipts.
- `erp_copilot_sap_repair` — audit SAP S/4HANA and Business One CSV extracts for UoM defects, BOM cycles, intercompany price breaks, and blind stockouts.
- `erp_approval_queue` — inspect workspace copilot proposals with RBAC metadata and structured evidence.

## 3. Stage verified operational proposals with `propose_*`

Never assume an operational write happened automatically. Stage verified drafts through deterministic Rust pre-flight checks into `TenantDb` (`proj_proposals`):

- `propose_po` — stage a Purchase Order with exact **6-decimal-place** unit costs (`unit_cost_6dp`, e.g. `"1.333333"` per inch of bar stock) and optional `landed_cost_estimate` (freight, duty, handling allocated by `value` or `quantity`).
- `propose_build` — stage a multi-component BOM build with direct labor, overhead, outside processing, scrap, optional serial validation (exact count + uniqueness), acyclic BOM validation, and live FIFO stock coverage checks (set `require_stock_available: true` to fail closed on any shortage).
- `propose_eco` — stage an Engineering Change Order with revision progression, acyclic BOM redlines, and optional live 3D `bomcad-fit` clearance verification (fails closed on clash) and `bomcad-compare` geometry diff evidence.

## 4. Return clickable deep links for human sign-off

Every `propose_*` call returns the verified `ProposalRecord` plus `deep_link` (`web_route` and `bomcad_uri`, e.g. `/operations/US01/proposals/PROP-...` and `bomcad://operations/US01/proposals/PROP-...`, or `/engineering/...` for ECOs). Always include:
1. Key deterministic numbers verified (6-dp unit costs, landed allocations, BOM requirements, FIFO coverage, or 3D clearance mm).
2. The clickable `deep_link` so the buyer, planner, or engineer can open Bomcad's **Pending Review** inbox and approve with one click.

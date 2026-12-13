# The agent tools

What an agent is offered over MCP, by `bomcad mcp` (stdio, any folder on the Mac) and by the
Mac app's connection (loopback HTTP, only the folders the person has opened in the app). All
read tools are strictly read-only (`readOnlyHint: true`) and change nothing on disk. All
`propose_*` write-staging tools (`readOnlyHint: false`, `destructiveHint: false`,
`idempotentHint: true`) run deterministic Rust pre-flight verification and append **only** a
`proposal.created` record into the tenant's Pending Review inbox (`proj_proposals`) — never
directly posting journals, invoices, bills, POs, or inventory movements. Every CLI-visible tool
is also a command of the `bomcad` command line, asked through the same checks and code
([`listing`](src/lib.rs) is what the command line makes its commands from), so the two never
answer differently.

Each tool takes `project`, the project folder as an absolute path, opened when needed; the
engine reads again whatever changed in it before each answer. `link` and `picture` take a `3d` view's `compare`, `was` and `wipe`
([links](../link/LINKS.md)), so an agent can show a person, or see for itself, what its own change did. `measure`, `link`, `picture` and `pick` take `scene`, one model
file, instead. Paths in replies are from the project root; lengths are millimetres, volumes
mm³, in the world frame with +Z up. Every reply that shows something carries the `link` to it
([links](../link/LINKS.md)), which the person opens when they choose.

| Tool | What it answers |
| --- | --- |
| `project` | What the folder holds: name, id, places, counts, the default scene, every problem with its file and line, and where the checks stand as the engine knows them. |
| `parts` | The parts in the sidebar's sections, kept to those that hold `query`, each with its link. |
| `part` | One part's details (identity, model, contains and used in, print, fits, documents), with a link per view. |
| `bom` | Quantities to make and buy for an assembly, with the link to Materials for that build. Use `quantity` for the build size and `tree` for a nested list. With `plan: true` it answers what a build costs, what stock covers and what to buy: line costs, labor, stock and shortages, the order lines by seller and how many builds the stock on hand makes (`build.plan` in [`API.md`](../service/API.md)). |
| `link` | The link to any view: `3d`, `print`, `fit`, `check`, `change`, `guide` or `parts`, with the camera and how each solid is drawn. |
| `picture` | A PNG of a `3d`, `print` or `fit` view, drawn as the app draws it (a print's toolpaths, a fit's clearance colours, two versions compared), with its link in the caption. |
| `measure` | `info`, `where`, `around`, `features`, `gap`, `overlap`, `move`, `section` and `ray` on a model ([`COMMANDS.md`](../cli/COMMANDS.md)). `gap` and `overlap` take globs as rules files do: `overlap` of `*` and `*` lists every pair that cuts in, worst first. |
| `compare` | What changed in a model since an earlier version the engine keeps (by default the one before its last change): solids that changed shape, were added or removed, or were only re-meshed, whether the shape changed at all (`shape_changed`), volume added and removed to the precision the meshes allow, how far surfaces moved beyond what tessellation explains, the size before and after, in numbers and words, with the link to the compare view; `picture: true` draws that view instead (Difference unless `mode` says Wipe or Flip). |
| `fit` | Check a declared fit against its target, or pass `model` with two solid names in `a` and `b` to measure a pair in that assembly. The reply links to the same pair in Fit. |
| `print` | Layers, time, filament and evidence about whether the slice matches the model. Choose an assembly's `component` by ID or use `solid` to prefer a matching component. A recorded preview has no filament weight. |
| `checks` | Every check (rules, fits, the catalog, prints, solids a bom accounts for) as bomcad measured it in the background, at once, with evidence; `measure: true` measures now and waits. |
| `pick` | What a pasted pick names: the solid, the face, how far, the geometry measured there, and what made it. |
| `reference` | The full text of a format: `project` ([`PROJECT.md`](../project/PROJECT.md)), `costs` (its costs, labor and stock section), `rules`, `links`, `picks`, `requests` ([`API.md`](../service/API.md)). |
| `view_3d` | Opens or updates the interactive 3D MCP App side panel (`ui://bomcad/viewer.html`) for a project model or scene file, with pick mode and a link to Bomcad for Mac. |
| `open_model_file` | Host-invoked custom file viewer (`ui://bomcad/file-viewer.html`) for `.mesh`, `.glb`, and `.stl` files in MCP App hosts (Antigravity, Codex). |
| `viewer_bytes` | App-only helper (`visibility: ["app"]`) that streams base64 geometry bytes to the interactive 3D viewer iframe without storing large payloads in the chat transcript. |
| `erp_overview` | Executive KPIs replayed live from an Enterprise Workspace's `EventStore` and `state/erp_state.json`: stock valuation & 0.00 GL reconciliation, multi-entity consolidated financials, MRP exceptions, ETO earned value, ECOs, SAP anomalies, and statutory compliance pass rate. |
| `erp_configure` | Live 3D geometry-coupled CPQ configurator (for example `VT-MCR` motorized cable reel and other workspace product families): runs declarative constraint solving, Super-BOM / Super-Routing explosion, parametric 3D assembly generation, and real `bomcad-fit` clearance verification. |
| `erp_what_if` | Live isolated branchable MRP + finite-capacity APS what-if simulation (`InMemoryEventStore::fork_from`) returning exact `MrpDiff` shortages, delayed root orders, spend delta, and work-center capacity bottlenecks. |
| `erp_atp` | Live multi-plant Available-to-Promise / Capable-to-Promise (`evaluate_atp_ctp`) across all plants, live StockLedger unrestricted stock, scheduled receipts, and intercompany STO transfer lanes. |
| `erp_pick_spare` | Read-only 3D-solid-pick spare-parts resolver walking multi-hop ECO supersession chains and required retrofit adapter kits on a shipped `InstalledAsset` to build a priced spare-parts quote (`4200`). |
| `erp_reconcile_hsm` | Live strictly read-only reconciliation of a Tier 1 hardware-studio ledger checkout into an isolated temporary event store verifying acyclic BOM integrity and exact-cent spend reconciliation. |
| `erp_copilot_shortage` | Live read-only Shortage / Reschedule + 3D Substitute Fit Copilot running branchable MRP What-If simulations and real `bomcad-fit` 3D clearance/interference checks in an isolated fork to return draft proposals and 3D fit evidence. |
| `erp_copilot_invoice_match` | Live read-only XML / EDI / IDoc Supplier Invoice 3-Way Match Copilot validating XRechnung UBL 2.1, SAT CFDI 4.0, ANSI X12 `810`, or SAP IDoc `INVOIC02` payloads against workspace Purchase Orders and Goods Receipts in an isolated fork. |
| `erp_copilot_sap_repair` | Live read-only SAP S/4HANA + Business One Dirty-Data Repair Copilot auditing workspace SAP extracts and synthesizing human-approval-gated repair proposals in an isolated fork. |
| `erp_approval_queue` | Inspects all `pending_approval`, `approved`, `executed`, and `rejected` autonomous ERP copilot proposals replayed live from a workspace's `EventStore` with RBAC metadata and evidence. |
| `books_summary` | Strictly read-only Books company summary: company profile, cash & credit-card balances, AR/AP aging summaries reconciled to GL, uncategorized bank statement lines, receipts inbox count, and open fiscal period status. Supports both `tenant_dir` and standalone `vault_path`. |
| `books_statements` | Strictly read-only dual-basis (`cash` or `accrual`) Profit & Loss, full expanded Balance Sheet, Multi-Bank Cash Flow reconciled to GL, and Trial Balance for a date range. |
| `books_dimension_pnl` | Strictly read-only Profit & Loss grouped by analytical dimension (`enterprise` e.g. `Corn-2026`, `job_id`, `property_id` e.g. `Oakridge HOA`, `cost_center`, `class`, `field_tract`, `crew_id`, or `wbs`) under Cash or Accrual basis. |
| `books_stock` | Strictly read-only live FIFO stock positions, lot valuation, WIP balance, GL inventory reconciliation, and bar-stock remnants summary. |
| `books_invoices` | Strictly read-only customer invoices and estimates/quotes (including Qty-Break quotes) with open/overdue balances and GL AR reconciliation. |
| `books_bills` | Strictly read-only multi-line vendor bills and open/overdue Accounts Payable balances verified against GL `2100`. |
| `books_bank_lines` | Strictly read-only imported bank and credit-card statement lines (matched & unmatched) with deterministic payee-rule categorization suggestions. |
| `books_1099` | Strictly read-only 1099-NEC / 1099-MISC vendor threshold summary for a tax year, automatically excluding card / 1099-K payments and exempt corporate entities. |
| `books_job_profitability` | Strictly read-only recurring service routes and job profitability P&L (revenue, crew labor, mileage, materials, and margin). |
| `master_search` | Strictly read-only search across all 21 master entity kinds in a tenant's `TenantDb` (`MasterStore`: `company`, `plant`, `warehouse_bin`, `customer`, `vendor`, `item`, `service_item`, `bom`, `routing`, `work_center`, `sales_order`, `quote_estimate`, `work_order`, `purchase_order`, `purchase_requisition`, `planned_order`, `fixed_asset`, `loan`, `tax_profile`, `recurring_schedule`, `bank_connection`). |
| `proposals_list` | Strictly read-only query of pending, verified, approved, rejected, and executed proposals from a tenant's `TenantDb` (`proj_proposals`) Pending Review inbox. |
| `propose_bank_categorizations` | Write-staging (`proposal.created` only): validates active accounts, unmatched statement lines, and exact split totals, then stages batch bank categorizations into Pending Review and returns a clickable `deep_link`. |
| `propose_vendor_bill` | Write-staging (`proposal.created` only): validates positive line totals, active GL accounts, open period, and duplicate bills (e.g. from agent OCR of a receipt/invoice PDF), then stages into Pending Review with a clickable `deep_link`. |
| `propose_quote` | Write-staging (`proposal.created` only): validates standard or mutually exclusive CNC Qty-Break quotes (distinct tiers, non-negative rates, active revenue accounts), then stages into Pending Review with a clickable `deep_link`. |
| `propose_batch_invoices` | Write-staging (`proposal.created` only): validates recurring-route customer/property invoices, positive rates, and duplicate property/visit billing guards, then stages into Pending Review with a clickable `deep_link`. |
| `propose_po` | Write-staging (`proposal.created` only): validates 6-decimal-place unit costs and optional allocated landed-cost estimates, then stages a Purchase Order into Pending Review with a clickable `deep_link`. |
| `propose_build` | Write-staging (`proposal.created` only): validates multi-component acyclic BOM builds, labor/overhead/outside-process/scrap costs, serial counts, and optional FIFO stock coverage, then stages into Pending Review with a clickable `deep_link`. |
| `propose_journal` | Write-staging (`proposal.created` only): validates balanced double-entry journals (failing closed deterministically if `total_debits != total_credits`, targeting inventory control `1300..1390`, inactive accounts, or closed periods), then stages into Pending Review with a clickable `deep_link`. |
| `propose_eco` | Write-staging (`proposal.created` only): validates revision progression, acyclic BOM redlines, and optional live 3D `bomcad-fit` clearance / `bomcad-compare` geometry diffs (failing closed on clash), then stages into Pending Review with a clickable `deep_link`. |
| `cnc_analyze_part` | Strictly read-only 3D CNC manufacturability, OBB billet sizing, standard bar-stock recommendation, hole/pocket/DFM extraction, alloy machinability (including `17-4PH`, `7075-T6`, `316L`, `4140`, `Ti-6Al-4V`, `Inconel 718`), and lathe turning cycle-time analysis (`bomcad-query::cnc_analysis`). |
| `cnc_analyze_gcode` | Strictly read-only Fanuc/Haas/Mazak/Siemens NC G-code parser (`bomcad-print::nc_gcode`) extracting tools, RPMs, feeds, Z-depths, rapid/cutting distances, estimated cycle time, and CAD SHA-256 staleness verification. |
| `remnants_list` | Strictly read-only live bar-stock remnants projected from `RemnantLedger` and `StockLedger::unified_stock_positions` in `TenantDb` with remaining length, valuation, heat number, rack location, MTR attachment, and DFARS compliance. |
| `quote_matrix_evaluate` | Strictly read-only multi-quantity CNC job-shop RFQ pricing matrix (`JobQuoteCostModelV2`) across mutually exclusive quantity tiers (never summed) with setup/CAM/FAI NRE amortization, attended vs lights-out spindle rates, carbide tooling, outside-processing min-lot floors, scrap, and target margin. |
| `work_order_costing` | Strictly read-only live Quoted-vs-Actual `JobCostingSheet` for a Work Order from `TenantDb` aggregating net material (less remnant credits), setup vs run labor, machine overhead, lights-out hours, outside processing, scrap, tooling, effective shop rate, and element variances. |
| `quality_coc_status` | Strictly read-only fail-closed Certificate of Conformance (CoC) readiness validator (`QualityEngine::validate_coc_readiness`) reporting `COC_EVIDENCE_MISSING` / `COC_INSPECTION_FAILED` or full inspection, gauge, and NCR readiness. |
| `eco_blast_radius` | Strictly read-only 3D CAD + live ERP ECO Blast-Radius Analyzer (`bomcad-ecm::compute_blast_radius`) quantifying subtractive-CNC rework impossibility, per-op WIP splits, scrap write-offs, Customer Change Order quote delta, and concrete disposition actions. |
| `mrp_md04` | Strictly read-only live multi-plant SAP-grade MRP II (`run_mrp_v2`) Stock/Requirements (`MD04`) lists, planned orders, and OMDU exceptions hydrated directly from `TenantDb`. |
| `mrp_md07` | Strictly read-only live `MD07` Collective MRP Controller Exception Cockpit (`build_md07_cockpit`) and persisted exception triage records from `TenantDb`. |
| `mrp_pegging` | Strictly read-only multi-level upward pegging (`trace_supply_to_root_demands`) tracing any PO, WO, STO, or planned order document up to its root Sales Orders, WBS projects, or PIR forecasts. |
| `propose_mrp_reschedule` | Write-staging (`proposal.created` only): stages a verified OMDU `reschedule_po`, `cancel_po`, or `reschedule_wo` proposal via `ProposalBus::propose` into Pending Review with a clickable `deep_link`. |
| `propose_stock_transfer` | Write-staging (`proposal.created` only): stages a verified `SOBSL=40` cross-plant Stock Transfer Order (`StockTransferPayload`), verifying live source plant unrestricted stock (excluding Project Q-Stock) and failing closed on shortage. |
| `propose_bom_substitute` | Write-staging (`proposal.created` only): stages a verified BOM substitute swap (`BomSubstitutePayload`), gated by real 3D `bomcad-fit` clearance verification or verified gap/interference measurements, failing closed on clash. |
| `hana_coverage` | Strictly read-only SAP HANA Sandbox coverage scorecard (`HanaSandboxStore::latest_coverage`), GDPR/policy exclusions, 0L/2L/MBEW/TCURX/MANDT tie-outs, and bounded inline `Z*` custom table previews (<= 100 rows). |
| `hana_lineage` | Strictly read-only lossless SAP source column lineage and `ZZ_*` append extension fields (`HanaSandboxStore::get_lineage` / `list_lineage_for_table`) per entity or SAP table. |
| `hana_search_extensions` | Strictly read-only full-text search across every preserved SAP `ZZ_*` append column and `Z*` custom table row (`HanaSandboxStore::search_extensions`). |
| `hana_compare_source` | Strictly read-only live HANA Sandbox vs source parity reconciliation (`HanaSandboxStore::compare_vs_source` / `compare_vs_source_live`) comparing live `TenantDb` GL/PO/SO/stock balances against the SAP source snapshot or live SQLite/CSV mirror. |

A failed call is a tool error whose first line says what happened and whose second says what to
do, with the nearest names when a name found nothing. An argument a tool does not take, or of
the wrong type, is refused by name before the tool runs.

The text an agent reads when it connects is [`INSTRUCTIONS`](src/lib.rs).

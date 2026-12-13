# BOMCAD Workspace Layout & `bomcad serve` API Contract

This contract binds `crates/server`, `crates/platform-db`, `crates/auth`, `crates/master`, `crates/copilots`, `crates/remote`, `crates/ffi`, `crates/volttrack-sim`, `web/app/`, `web/remote/`, `crates/cli`, `crates/tools`, `app/`, and `mobile/ios/` so every client surface renders 100% live reconciled engine state with zero mock data.

## 1. Database-Per-Tenant & Workspace Directory Layout

Any workspace served by `bomcad serve --workspace <dir> --port 3480` (default `http://127.0.0.1:3480`) stores multi-tenant operational state in portable, open-file SQLite WAL databases alongside optional engineering CAD files and compliance/SAP artifacts:

```text
<workspace>/
  bomcad.toml                       # Standard BOMCAD project manifest (optional for pure ERP/Books tenants)
  parts.json                        # Engineering catalog (Git-pinned master)
  cad/
    <scene>.mesh                    # Watertight BOMCAD 3D scenes (assemblies, CNC parts, ECO before/after)
  .bomcad/                          # Durable v2 data root (or custom $BOMCAD_DATA_DIR; 0o700 dir, fail-closed on symlinks)
    auth.sqlite                     # Control-plane SQLite WAL DB (0o600): Argon2id users, sessions, scoped API/agent tokens, tenant roles
    v2/
      tenants/
        <slug>/
          workspace.sqlite          # Portable open-file SQLite WAL vault per company: append-only events + CQRS proj_* tables
  server.sqlite                     # Optional legacy single-workspace SqliteWalServerStore (or Tier 1 ledger/events/YYYY-MM/*.jsonl)
  compliance/
    mx-cfdi-*.xml                   # Signed + timbrado CFDI 4.0 XML artifacts
    de-xrechnung-*.xml              # EN 16931 / XRechnung 3.0 UBL 2.1 XML artifacts
    de-peppol-*.xml                 # EU reverse-charge Peppol BIS 3.0 XML artifacts
    de-gobd/index.xml               # GoBD/GDPdU audit package + CSVs
    us-sales-tax-return.json        # US nexus sales tax return
  sap/
    s4/*.csv                        # SAP R/3 & S/4HANA extracts (MARA/MARC/MARD/STKO/STPO/EKKO/EKPO/AFKO/VBAK/VBAP/MB51/ACDOCA)
    b1/*.csv                        # SAP Business One extracts (OITM/OITT/ITT1/OCRD/ORDR/RDR1/OPOR/POR1/OJDT/JDT1/OITW/OIGN/OIGE)
  state/
    erp_state.json                  # Optional serialized snapshot for single-workspace VoltTrack hydration
```

Notes:
- **Zero vendor lock-in**: Every company lives in its own open SQLite WAL file (`v2/tenants/<slug>/workspace.sqlite`) with strict slug validation (`[a-z0-9_-]{1,64}`) and SHA-256-verified `VACUUM INTO` `.tar.gz` backups (`GET /api/v2/tenants/{tenant}/backup`).
- **Read-only bare CAD Git checkouts**: When `bomcad serve` opens a bare CAD repository without an existing ERP database, Bomcad writes zero files inside the CAD checkout and isolates v2 state under `$HOME/.local/share/bomcad/v2-workspaces/<hash>/`.
- **Event truth**: Operational history lives in each tenant's append-only `events` table (`workspace.sqlite`, `PostgresTenantDb`, or Tier 1 `ledger/events/**/*.jsonl`) with atomic in-transaction CQRS projections (`proj_*`).

## 2. Unified Studio Hierarchy & Client Surfaces

Every BOMCAD client — the unified React/TypeScript/Vite Studio (`web/app/`), E2EE Paired Remote PWA (`web/remote/`), Native Mac (`Bomcad.app`), and Native iOS/iPadOS (`mobile/ios/`) — enforces one consistent **Company/Workspace FIRST → Area (`Engineering | Operations | Books`) SECOND → Destinations THIRD** hierarchy, paired with an always-on right-side **Properties Inspector**, first-class **Light | Dark** themes, and **Comfortable | Dense** density modes:

| Area | Scope | Destinations & Routes (`web/app/`) |
| --- | --- | --- |
| **Engineering** | `Project` | **5 destinations**: `Parts & 3D` (`/engineering/parts`), `CNC & G-Code` (`/engineering/cnc`), `Materials & BOM` (`/engineering/materials`), `Fit & Checks` (`/engineering/fit`), `Changes & ECO` (`/engineering/eco`). |
| **Operations** | `Workspace` | **9 destinations**: `Overview` (`/operations/overview`), `Pending Review` / Approvals (`/operations/review`), `Planning (MD04 / MD07 / APS)` (`/operations/planning`), `Inventory & Remnants` (`/operations/inventory`), `Shop Floor (MES)` (`/operations/mes`), `Quality & Certs` (`/operations/quality`), `Sales & CPQ` (`/operations/sales`), `Master Data (21)` (`/operations/master`), `Integrations & Import` (`/operations/integrations`). |
| **Books** | `Company` | **6 destinations**: `Overview` (`/books/overview`), `Money In` (`/books/money-in`), `Money Out` (`/books/money-out`), `Banking & Recon` (`/books/banking`), `Reports & CPA` (`/books/reports`), `Assets, Loans & Tax` (`/books/assets-tax`). |

- **Native Embed Mode (`data-embed="native"`)**: macOS `Bomcad.app` and iOS `BomcadMobile` load the unified Studio with `data-embed="native"` to suppress web topbar/sidebar chrome while keeping the active workspace stage and right-side Properties Inspector intact.
- **E2EE Paired Remote PWA (`web/remote/`)**: Connects to a paired Mac host over an end-to-end encrypted tunnel (`crates/remote`) and forwards Operations and Books `/api/v2/*` calls over the `"api.v2.request"` RPC method, enforcing the host's granted access scope.

## 3. Authentication, Cold-Start Local Owner Mode & CORS

- **Cold-Start Local Owner Mode**: `bomcad serve` boots in `LocalSingleOwner` mode by default, minting a per-launch 256-bit loopback token (or honoring `BOMCAD_LOOPBACK_TOKEN`) and printing an automatic local sign-in link: `http://127.0.0.1:3480/?loopback_token=...`. The Studio exchanges that token via `POST /api/v2/auth/loopback-exchange` into an `HttpOnly; SameSite=Lax` `bomcad_session` cookie.
- **First-Run Detection & Registration**: `GET /api/v2/health` (public, O(1), emitting zero host paths, tenant names, or emails) returns `needs_setup: bool` (`true` until at least one human account exists). `POST /api/v2/auth/register` creates the Argon2id-hashed user in `auth.sqlite` and atomically sets the `HttpOnly; SameSite=Lax` `bomcad_session` cookie on `201 Created`.
- **Fail-Closed Credential Extraction**: All authenticated `/api/v2/*` routes accept ONLY `Cookie: bomcad_session=...` or `Authorization: Bearer <token>` (`bct_...` scoped API tokens, `bcl_...` per-launch loopback token, or strictly draft-only `bca_...` agent tokens) checked against workspace roles and company/plant memberships stored in `auth.sqlite`. Unauthenticated requests fail closed with `HTTP 401 UNAUTHORIZED`; cross-tenant or insufficient-role calls fail closed with `HTTP 403 FORBIDDEN`.
- **Optimistic Concurrency & Exact-Match CORS**: All v2 `PUT` updates support `ETag` / `If-Match` optimistic concurrency (`HTTP 409 CONFLICT` on stale writes). CORS uses strict exact-origin allowlisting (`BOMCAD_CORS_ORIGINS`, never `*`) with `Access-Control-Allow-Credentials: true`, `Access-Control-Allow-Methods: GET, POST, PUT, PATCH, DELETE, OPTIONS`, and `Access-Control-Allow-Headers: Authorization, Content-Type, If-Match, X-Request-Id, Idempotency-Key`.

## 4. `bomcad serve` v2 HTTP, SSE & OData v4 Endpoints

Default listen address: `127.0.0.1:3480` (`bomcad serve --workspace <dir> --port 3480`).

Static assets:
- `GET /` and `/assets/*` -> `web/app/` unified React + TypeScript + Vite Studio (`Engineering | Operations | Books`)
- `GET /viewer/*` -> `web/viewer/` (`<bomcad-viewer>` WebGL component)
- `GET /cad/:file` -> `.mesh` scenes from `<workspace>/cad/` and dynamically configured CPQ `.mesh` scenes

Canonical v2 JSON envelope:
- Success: `{ "ok": true, "data": ... }`
- Error: `{ "ok": false, "error": { "code": "UNAUTHORIZED|FORBIDDEN|NOT_FOUND|CONFLICT|VALIDATION_ERROR|...", "message": "...", "details": ... } }`

### Health, Auth & Scoped Tokens (`/api/v2/*`)
- `GET  /api/v2/health` -> `{ status, api_version, version, auth_mode, storage_backend, loopback_enabled, needs_setup }` (public, O(1), zero PII/paths)
- `POST /api/v2/auth/register` -> Registers Argon2id-hashed user and sets `HttpOnly; SameSite=Lax` `bomcad_session` cookie on `201 Created`
- `POST /api/v2/auth/login` & `POST /api/v2/auth/loopback-exchange` -> Verifies password or per-launch loopback token and sets `bomcad_session` cookie
- `POST /api/v2/auth/logout` & `GET /api/v2/auth/me` -> Clears session or returns authenticated user and authorized tenant slugs
- `GET/POST /api/v2/auth/tokens` & `DELETE /api/v2/auth/tokens/{token_id}` -> Lists, mints (`bct_...` API or draft-only `bca_...` agent tokens), and revokes scoped bearer tokens

### Multi-Tenant Lifecycle, Sample Seeder, Backups & Event Stream
- `GET/POST /api/v2/tenants` -> Lists authorized tenants or creates a new isolated `v2/tenants/<slug>/workspace.sqlite` vault
- `POST /api/v2/tenants/seed-sample` -> 1-click seeder provisioning complete, balanced, real-mesh sample workspaces for 5 profiles (`hardware_d2c`, `ag_farm`, `cnc_job_shop`, `local_service`, `enterprise_mfg`)
- `GET  /api/v2/tenants/{tenant}` & `GET /api/v2/tenants/{tenant}/overview` -> O(1) tenant metadata, event counts, and executive KPIs
- `GET  /api/v2/tenants/{tenant}/backup` -> Downloads a portable, SHA-256-verified `VACUUM INTO` `.tar.gz` snapshot of `workspace.sqlite`
- `GET  /api/v2/tenants/{tenant}/stream` -> Per-tenant Server-Sent Events (`text/event-stream`) broadcasting domain commits plus out-of-process MCP writes detected via SQLite `PRAGMA data_version`

### Transactional Master Data (21 Entities) & Chart of Accounts
- `GET/POST /api/v2/tenants/{tenant}/master/accounts`, `POST .../master/accounts/apply-template`, `GET/PUT/DELETE .../master/accounts/{code}` -> Chart of Accounts management and profile template seeding (`ETag`/`If-Match` on `PUT`)
- `POST /api/v2/tenants/{tenant}/master/sequences/next` -> Monotonic document numbering sequences
- `GET/POST /api/v2/tenants/{tenant}/master/{kind}`, `GET/PUT/DELETE .../master/{kind}/{id}`, `POST .../master/{kind}/{id}/restore` -> Full transactional CRUD with `ETag`/`If-Match` optimistic concurrency across all 21 master entity kinds (`company`, `plant`, `warehouse_bin`, `customer`, `vendor`, `item`, `service_item`, `bom`, `routing`, `work_center`, `sales_order`, `quote_estimate`, `work_order`, `purchase_order`, `purchase_requisition`, `planned_order`, `fixed_asset`, `loan`, `tax_profile`, `recurring_schedule`, `bank_connection`)

### Finance, Books & CPA Exports
- `GET  /api/v2/tenants/{tenant}/finance/trial-balance`, `GET .../finance/statements`, `GET .../finance/dimension-pnl`, `POST .../finance/consolidation` -> Dual-basis Cash/Accrual financial statements, analytical dimension P&L, Trial Balance, and multi-entity consolidation
- `POST /api/v2/tenants/{tenant}/finance/journal`, `POST .../finance/journal/{id}/reverse`, `POST .../finance/periods/{period}/close|reopen`, `GET .../finance/1099-summary` -> Balanced Universal Journal posting, append-only reversals, fiscal period controls, and IRS 1099 summaries
- `POST /api/v2/tenants/{tenant}/books/op/{op}` -> Operational Books actions (invoicing, bills, payments, banking reconciliation, payee rules, batch billing) synced atomically to `workspace.sqlite`
- `GET  /api/v2/tenants/{tenant}/exports/accountant/download` & `POST .../exports/accountant/adjustments` -> CPA year-end `.zip` audit export and Period-13 adjusting journal import

### Multi-Plant MRP II, Inventory, Remnants, MES, Quality, Maintenance & Sales
- `GET  /api/v2/tenants/{tenant}/mrp/md04`, `GET .../mrp/md07`, `POST .../mrp/run`, `GET .../mrp/pegging/{doc_id}`, `GET .../mrp/cm25`, `POST .../mrp/what-if`, `POST .../mrp/planned-orders/{id}/convert` -> Time-phased `MD04`, `MD07` exception cockpit, upward pegging, `CM25` finite-capacity APS, branchable What-If diffs, and planned order conversion
- `GET  /api/v2/tenants/{tenant}/ledger/stock`, `POST .../ledger/movements`, `GET .../ledger/remnants`, `POST .../ledger/remnants/receive|cut`, `POST .../procure/landed-cost` -> FIFO/Moving-Average/Standard inventory positions, 6-dp heat-tracked bar remnants, and landed-cost allocation
- `POST /api/v2/tenants/{tenant}/mes/clock`, `GET .../mes/executions`, `POST .../ops/scrap-remake`, `GET .../ops/work-orders/{id}/costing`, `POST .../sales/quote-matrix` -> Shop-floor labor clocking, scrap/remake accounting, quoted-vs-actual job costing, and mutually exclusive CNC quantity-break quoting
- `GET/POST /api/v2/tenants/{tenant}/maintenance/breakdowns`, `POST .../maintenance/breakdowns/{id}/resolve`, `GET .../wms/bins`, `POST .../wms/waves/pick` -> Persistent machine breakdown outages coupled into APS and WMS bin/wave picking
- `/api/v2/tenants/{tenant}/quality/*` -> Fail-closed CoC readiness validation, calibrated gauges, inspection lots, and NCR/CAPA tracking

### CAD Bridge, CNC/NC Analysis & Printable Compliance PDFs
- `POST /api/v2/tenants/{tenant}/cad/sync`, `POST .../cad/cnc-analyze`, `POST .../cad/nc-analyze`, `POST .../cad/compare-eco`, `POST .../cad/fit`, `POST .../cad/print` -> CAD-to-BOM sync, 3D CNC billet/DFM/cycle-time analysis, Haas/Fanuc/Mazak/Siemens G-code analysis with CAD SHA-256 staleness verification, subtractive ECO blast radius, clearance fit, and print inspection
- `POST /api/v2/tenants/{tenant}/docs/quote|invoice|traveler|check|fai|coc|cert-packet` -> Pure-Rust white-label PDF and compliance packet generators (Quotes, Invoices, QR Travelers, Laser Voucher Checks, AS9102 FAI, CoCs, and merged Certification Packets)

### Integrations, Migrations, SAP HANA Sandbox & Live OData v4
- `/api/v2/tenants/{tenant}/integrations/*` & `POST /api/v2/webhooks/{provider}` -> Encrypted tenant credential vault connectors and idempotent inbound webhooks
- `/api/v2/tenants/{tenant}/migrations/*` -> QuickBooks `.zip`/CSV migration and SAP LTMC import
- `/api/v2/tenants/{tenant}/hana/*` -> SAP HANA Read-Only Sandbox (`import`, `coverage`, `lineage`, `extensions`, `compare`, `mrp/plan`)
- `/api/v2/tenants/{tenant}/odata/$metadata` & `/api/v2/tenants/{tenant}/odata/*` -> Authenticated CQRS SAP S/4HANA OData v4 router (`API_PRODUCT_SRV`, `API_BILL_OF_MATERIAL_SRV`, `API_SALES_ORDER_SRV`, `API_PURCHASEORDER_PROCESS_SRV`, `API_MATERIAL_DOCUMENT_SRV`)

## 5. Human-Gated Proposals & 62-Tool MCP Contract

BOMCAD enforces a strict boundary between external AI agent harnesses (Claude Code, Codex, Antigravity, OpenCode) and human posting authority. There are zero in-app AI chat drawers and zero in-app LLM API keys.

### `ProposalBus` HTTP Endpoints (`/api/v2/tenants/{tenant}/proposals/*`)
- `GET  /api/v2/tenants/{tenant}/proposals` -> Lists pending, verified, approved, rejected, and executed proposals (`PROP-0001`, `PROP-0002`, ...) from `proj_proposals` inside `workspace.sqlite`.
- `POST /api/v2/tenants/{tenant}/proposals` -> Permits both human sessions and draft-only `bca_...` agent bearer tokens to stage a proposal across Engineering, Operations, or Books; runs structured domain pre-flight verification checks (balanced journals, active accounts, open periods, live 3D `bomcad-fit` clearance / `bomcad-compare` diffs, live stock coverage) and returns `201 Created` with the `PROP-xxxx` record, verification checks, and deep links.
- `POST /api/v2/tenants/{tenant}/proposals/{id}/approve`, `/reject`, `/execute`, `/batch-approve`, `/batch-approve-and-execute` -> **Strictly human-only**. Draft-only `bca_...` agent tokens are rejected immediately with `HTTP 403 FORBIDDEN`. Execution is idempotent (`HTTP 409 CONFLICT` on repeat), commits real domain events into `workspace.sqlite`, and emits a per-tenant SSE notification.

### External Agent Harnesses & 62 MCP Tools
- External harnesses connect over `bomcad mcp` (JSON-RPC over stdio) or `Bomcad.app`'s loopback HTTP MCP endpoint, exposing **62 MCP tools**: **51 strictly read-only tools** plus **11 human-gated `propose_*` write-staging tools** documented in [`crates/tools/TOOLS.md`](../../crates/tools/TOOLS.md).
- Every `propose_*` MCP tool runs domain pre-flight checks, aborts with zero events on failure, appends only a `proposal.created` event into `proj_proposals`, and returns clickable Studio and `bomcad://` deep links for human sign-off.
- `bomcad serve` automatically detects out-of-process MCP writes to `workspace.sqlite` via SQLite `PRAGMA data_version` and broadcasts updates over `/api/v2/tenants/{tenant}/stream`.

## 6. Canonical `state/erp_state.json` Schema & Single-Workspace Compatibility Routes

When hydrating a VoltTrack FY2026 digital twin or legacy single-workspace bundle (`bomcad-volttrack-sim`), `state/erp_state.json` uses this top-level schema (with every nested value serialized from canonical Rust domain crate types):

```json
{
  "schema_version": 1,
  "workspace_name": "VoltTrack Motion Systems",
  "fiscal_year": 2026,
  "companies": [ /* Vec<bomcad_erp_core::CompanyProfile> */ ],
  "plants": [ /* Vec<bomcad_erp_core::PlantProfile> */ ],
  "fx_table": { /* bomcad_erp_core::FxTable */ },
  "valuation_policies": { /* BTreeMap<String, bomcad_ledger::LedgerPolicy> */ },
  "work_centers": [ /* Vec<bomcad_ops::WorkCenter> */ ],
  "routings": [ /* Vec<bomcad_ops::Routing> */ ],
  "work_orders": [ /* Vec<bomcad_ops::WorkOrder> */ ],
  "vendors": [ /* Vec<bomcad_procure::Vendor> */ ],
  "purchase_orders": [ /* Vec<bomcad_procure::PurchaseOrder> */ ],
  "mrp_input": { /* bomcad_mrp::MrpInput */ },
  "eto_projects": [ /* Vec<bomcad_eto::EtoProject> */ ],
  "sales_orders": [ /* Vec<bomcad_sales::SalesOrder> */ ],
  "transfer_lanes": [ /* Vec<bomcad_sales::TransferLane> */ ],
  "ecos": [ /* Vec<bomcad_ecm::Eco> */ ],
  "eco_blast_reports": [ /* Vec<bomcad_ecm::EcoBlastRadiusReport> */ ],
  "eco_meshes": { /* BTreeMap<String, { before_mesh: String, after_mesh: String }> */ },
  "field_assets": [ /* Vec<bomcad_field::InstalledAsset> */ ],
  "supersessions": { /* bomcad_field::SupersessionMap */ },
  "spare_prices": { /* BTreeMap<String, bomcad_erp_core::Money> */ },
  "sap_audit": { /* bomcad_sap_bridge::ShadowMigrationReport */ },
  "compliance_records": [ /* Vec<{ id, jurisdiction, format, filename, invoice_id, company, fiscal_uuid, valid, validator, errors, warnings, summary }> */ ],
  "fiscal_year_summary": {
    "months_closed": 12,
    "total_events": 0,
    "consolidation_currency": "USD",
    "consolidation_balanced": true,
    "intercompany_eliminations_count": 0,
    "compliance_passed": 0,
    "compliance_total": 0,
    "sap_anomalies_detected": 0,
    "cpq_verified_quotes": 0,
    "cpq_blocked_clashes": 0
  }
}
```

Single-workspace compatibility & enterprise protocol endpoints exposed alongside `/api/v2/*`:
- **3D CPQ, ECO, ETO, Multi-Plant ATP & Field Digital Twin**: `GET /api/configurator/families`, `POST /api/configurator/configure`, `GET /api/ecm/ecos`, `GET /api/eto/projects`, `GET /api/sales/orders`, `POST /api/sales/atp`, `POST /api/sales/sto-rescue`, `GET /api/field/assets`, `POST /api/field/pick-spare`, `GET /api/sap/audit`, `POST /api/migrate/graduate`
- **7-Country Statutory Compliance & Pure-Rust PDFs**: `GET /api/compliance/artifacts`, `GET /api/compliance/artifact/{id}/xml`, `POST /api/compliance/validate`, `GET /api/docs/catalog`, `GET /api/docs/pdf/{kind}` (`po`, `packing-slip`, `commercial-invoice`, `coc`, `hybrid-facturx`, `traveler`)
- **WMS, 3D MES Kiosk & Plant Maintenance**: `GET /api/wms/overview`, `POST /api/wms/putaway`, `POST /api/wms/scan`, `GET /api/mes/stations`, `POST /api/mes/operation`, `POST /api/mes/genealogy`, `POST /api/mes/qa`, `GET /api/maintenance/overview`, `POST /api/maintenance/meter`, `POST /api/maintenance/breakdown`
- **Enterprise Wire Protocols & S/4HANA OData v4**: `GET /api/wire/samples`, `POST /api/wire/parse` (`x12` / `idoc`), `GET /sap/opu/odata4/bomcad/$metadata` plus mounted entity sets (`API_PRODUCT_SRV/A_Product`, `API_BILL_OF_MATERIAL_SRV/MaterialBOM`, `API_SALES_ORDER_SRV/A_SalesOrder`, `API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder`, `API_MATERIAL_DOCUMENT_SRV/A_MaterialDocumentHeader`)

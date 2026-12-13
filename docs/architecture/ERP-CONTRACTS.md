# BOMCAD Shared ERP Crate Contracts

Every ERP and platform crate in this workspace builds on `bomcad-erp-core` (`crates/erp-core/src/`) with zero circular dependencies.

## 1. Persistence & Event Architecture

- **Engineering Master** (CAD, fits, BOMs, routings, variant rules, ECO definitions, QA specs): plain Git files at every tier, releasing immutable commit-pinned snapshots (`EventEnvelope.git_commit`).
- **Database-Per-Tenant Open-File Architecture (`bomcad-platform-db`, `bomcad-auth`)**: Under `bomcad serve`, authentication, Argon2id-hashed users, `HttpOnly; SameSite=Lax` sessions (`bcs_...`), scoped API tokens (`bct_...`), per-launch local loopback tokens (`bcl_...`), strictly draft-only agent tokens (`bca_...`), and tenant role memberships live in a hardened control-plane SQLite database (`auth.sqlite`, `0o700` directory / `0o600` DB and `-wal`/`-shm`/`-journal` sidecars, fail-closed on symlinks). Each company/workspace lives in its own portable open SQLite WAL database (`v2/tenants/<slug>/workspace.sqlite`) storing both the append-only `events` log and atomic in-transaction CQRS materialized projections (`proj_*`), exportable as SHA-256-verified `VACUUM INTO` `.tar.gz` backups with zero vendor lock-in.
- **Human-Gated AI Proposals (`ProposalBus` / `proj_proposals`)**: External agent harnesses (Claude Code, Codex, Antigravity, OpenCode) connect via the **62-tool MCP server** (`bomcad mcp` or `Bomcad.app` loopback HTTP MCP; see [`crates/tools/TOOLS.md`](../../crates/tools/TOOLS.md)) or authenticated draft-only `bca_...` bearer tokens. Write-staging calls (`propose_*` MCP tools or `POST /api/v2/tenants/{tenant}/proposals`) run domain pre-flight verification checks and append sequential human-readable proposals (`PROP-0001`, `PROP-0002`, ...) into the tenant's **Approvals** (`Pending Review`) inbox inside `workspace.sqlite`. Draft-only agent tokens can stage proposals and can never self-approve, reject, or execute (`HTTP 403 FORBIDDEN`); every ledger, procurement, shop-floor, or ECO commit requires explicit human approval.
- **Commercial/Operational Master** (21 transactional entity kinds via `bomcad-master` — companies, plants, warehouse bins, customers, vendors, items, service items, BOMs, routings, work centers, sales/purchase/work/planned orders, quotes, requisitions, fixed assets, loans, tax profiles, recurring schedules, bank connections — plus Chart of Accounts, FX, and tax tables): Git files in Tier 1; transactional SQLite WAL tables (`MasterStore`) with `ETag`/`If-Match` optimistic concurrency and event-sourced history in Tier 2–4.
- **Posted Operational Events**: append-only `EventEnvelope` (`v: 1`, UUIDv7 `EventId`, deterministic `UpcasterRegistry`). Posted corrections are reversals (`reverses: Some(orig_id)`). Unsent drafts remain editable.
- **Tier 1 (`JsonlSqliteStore`)**: sharded `ledger/events/YYYY-MM/<writer_id>.jsonl` in Git + gitignored `.bomcad/ledger.sqlite` WAL index + `ledger/checkpoints/<company>-YYYY-MM.checkpoint.json`.
- **Tier 2–4 (`TenantDb` / `SqliteWalServerStore` / `PostgresTenantDb`)**: ACID per-tenant SQLite WAL vaults (`workspace.sqlite`) served by `bomcad serve`, with optional PostgreSQL (`PostgresTenantDb` / `PostgresEventStoreSpec`) for multi-node deployments. One-way solo → server graduation via `graduate_from_jsonl()`. Branchable what-if simulations fork read-only snapshots via `InMemoryEventStore::fork_from()`.

## 2. Standard Account Codes (`bomcad_erp_core::accounts`)

All crates generating Universal Journal postings MUST use the canonical account codes in `bomcad_erp_core::accounts`:
- Assets: `1100` Cash, `1200` AR, `1250` Intercompany Receivable, `1300` Inventory Raw, `1310` Inventory WIP, `1320` Inventory FG, `1330` Inventory Project Q-Stock, `1340` Inventory Quarantine, `1390` Intercompany In-Transit, `1410` Input VAT Receivable.
- Liabilities: `2100` AP, `2110` GR/IR Clearing, `2200` Tax Payable, `2220` Withholding Tax Payable, `2300` Intercompany Payable, `2400` Deferred Revenue.
- Equity: `3000` Common Stock, `3100` Retained Earnings, `3200` CTA FX Translation.
- Revenue: `4000` Product Revenue, `4050` Intercompany Revenue, `4100` ETO Project Revenue, `4200` Spare Parts Revenue.
- Expenses / Costing: `5000` COGS, `5050` Intercompany COGS, `5100` Purchase Price Variance, `5110` Mfg Usage Variance, `5120` Scrap/Cycle-Count Variance, `5200` Direct Labor Applied, `5210` Machine Overhead Applied, `5300` Payroll Expense, `6100` FX Realized Gain/Loss, `6110` FX Unrealized Gain/Loss.

Every `JournalEntry` MUST pass `validate_balanced()` in both transaction currency and functional currency to exact `Decimal` zero.

## 3. Event Naming Conventions

| Crate | `aggregate_type` | Canonical `event_type` values |
| --- | --- | --- |
| `bomcad-ledger` | `"stock"` | `stock.received`, `stock.issued`, `stock.transferred`, `stock.sto_shipped`, `stock.sto_received`, `stock.scrapped`, `stock.cycle_counted`, `stock.build_completed`, `stock.reserved`, `stock.unreserved`, `stock.quarantined`, `stock.released`, `stock.reversed` |
| `bomcad-finance` | `"journal"`, `"ap"`, `"ar"`, `"period"` | `journal.posted`, `journal.reversed`, `ap.invoice_posted`, `ap.payment_posted`, `ar.invoice_posted`, `ar.receipt_posted`, `fx.revalued`, `period.closed`, `payroll.imported` |
| `bomcad-procure` | `"po"`, `"rfq"`, `"vendor"` | `vendor.upserted`, `pir.upserted`, `rfq.created`, `po.drafted`, `po.approved`, `po.received`, `po.invoice_matched`, `po.closed` |
| `bomcad-ops` | `"wo"`, `"routing"` | `wo.created`, `wo.released`, `wo.kitted`, `wo.operation_confirmed`, `wo.scrapped`, `wo.completed`, `wo.closed` |
| `bomcad-quality` | `"qm"`, `"ncr"`, `"capa"` | `qm.inspection_recorded`, `ncr.opened`, `ncr.dispositioned`, `capa.closed` |
| `bomcad-ecm` | `"eco"` | `eco.drafted`, `eco.analyzed`, `eco.approved`, `eco.implemented` |
| `bomcad-eto` | `"wbs"` | `wbs.created`, `wbs.provisional_bom_released`, `wbs.milestone_billed`, `wbs.closed` |
| `bomcad-sales` | `"quote"`, `"so"` | `quote.configured`, `so.created`, `so.allocated`, `so.shipped`, `so.invoiced` |
| `bomcad-copilots` | `"proposal"` | `proposal.created`, `proposal.approved`, `proposal.rejected`, `proposal.execution_claimed`, `proposal.execution_failed`, `proposal.executed` |

## 4. Compliance & E-Invoice Boundary

`bomcad-compliance` and `bomcad-compliance-global` implement `bomcad_erp_core::CompliancePack` and `EInvoiceTransport` over canonical `TaxInvoice` across 7 statutory jurisdictions:
- `US`: Nexus, exemption certificates, state/county/city sales tax rate-table loader.
- `DE`: German USt, EU reverse-charge, GoBD/GDPdU (`index.xml` + CSV), XRechnung/ZUGFeRD EN 16931 & Peppol BIS 3.0 XML validated offline against vendored official XSD + Schematron schemas.
- `MX`: CFDI 4.0 XML, real SAT catalogs, IVA & retenciones, `cadena original`, X.509 CSD RSA-SHA256 signing, pluggable PAC `timbrado` (`TimbreFiscalDigital` UUID), Pagos 2.0 (PPD), and cancellation validated offline against official SAT CFDI 4.0 XSDs.
- `FR` & `IT` (`bomcad-compliance`): Factur-X 1.07 EN 16931 CII XML + hybrid PDF/A-3b + 18-column DGFiP FEC, and FatturaPA v1.2.2 SDI XML validated offline against official XSDs.
- `BR` & `IN` (`bomcad-compliance-global`): SEFAZ NF-e 4.00 XML (`Chave de Acesso` + XMLDSig) and NIC GST e-Invoice v1.1 JSON (IRN + signed QR) validated offline against official schemas.

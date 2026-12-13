# BOMCAD Horizon 4 — Shared ERP Crate Contracts

Every ERP crate in this workspace builds on `bomcad-erp-core` (`crates/erp-core/src/`) with zero circular dependencies.

## 1. Persistence & Event Architecture

- **Engineering Master** (CAD, fits, BOMs, routings, variant rules, ECO definitions, QA specs): plain Git files at every tier, releasing immutable commit-pinned snapshots (`EventEnvelope.git_commit`).
- **Engineering Agent Revisions (`.bomcad/revisions.sqlite`)**: project-confined, gitignored SQLite WAL queue (`0o700` `.bomcad/`, `0o600` DB and `-wal`/`-shm`/`-journal` sidecars, fail-closed on symlinks) storing operator revision requests, local-agent proposals with SHA-256 `content_digest` integrity verification, and human approval/rejection/withdrawal records (`applies_changes: false` — never mutates operator source files automatically).
- **Commercial/Operational Master** (customers, vendors, price breaks, bins, GL accounts, cost centers, FX & tax tables): Git files in Tier 1; event-sourced in `EventStore` in Tier 2–4 (`aggregate_type = "master"`).
- **Posted Operational Events**: append-only `EventEnvelope` (`v: 1`, UUIDv7 `EventId`, deterministic `UpcasterRegistry`). Posted corrections are reversals (`reverses: Some(orig_id)`). Unsent drafts remain editable.
- **Tier 1 (`JsonlSqliteStore`)**: sharded `ledger/events/YYYY-MM/<writer_id>.jsonl` in Git + gitignored `.bomcad/ledger.sqlite` WAL index + `ledger/checkpoints/<company>-YYYY-MM.checkpoint.json`.
- **Tier 2–4 (`SqliteWalServerStore` / `PostgresEventStoreSpec`)**: ACID server store backing `bomcad serve`. One-way solo → server graduation via `graduate_from_jsonl()`. Branchable what-if simulations fork read-only snapshots via `InMemoryEventStore::fork_from()`.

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

## 4. Compliance & E-Invoice Boundary

`bomcad-compliance` and `bomcad-compliance-global` implement `bomcad_erp_core::CompliancePack` and `EInvoiceTransport` over canonical `TaxInvoice` across 7 statutory jurisdictions:
- `US`: Nexus, exemption certificates, state/county/city sales tax rate-table loader.
- `DE`: German USt, EU reverse-charge, GoBD/GDPdU (`index.xml` + CSV), XRechnung/ZUGFeRD EN 16931 & Peppol BIS 3.0 XML validated offline against vendored official XSD + Schematron schemas.
- `MX`: CFDI 4.0 XML, real SAT catalogs, IVA & retenciones, `cadena original`, X.509 CSD RSA-SHA256 signing, pluggable PAC `timbrado` (`TimbreFiscalDigital` UUID), Pagos 2.0 (PPD), and cancellation validated offline against official SAT CFDI 4.0 XSDs.
- `FR` & `IT` (`bomcad-compliance`): Factur-X 1.07 EN 16931 CII XML + hybrid PDF/A-3b + 18-column DGFiP FEC, and FatturaPA v1.2.2 SDI XML validated offline against official XSDs.
- `BR` & `IN` (`bomcad-compliance-global`): SEFAZ NF-e 4.00 XML (`Chave de Acesso` + XMLDSig) and NIC GST e-Invoice v1.1 JSON (IRN + signed QR) validated offline against official schemas.

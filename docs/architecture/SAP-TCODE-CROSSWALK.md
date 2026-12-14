# SAP S/4HANA & SAP Business One to BOMCAD T-Code & Table Crosswalk

This reference maps **114 crosswalk entries covering 150+ real SAP S/4HANA transaction codes, CDS/table structures, and SAP Business One (B1) tables** 1:1 to their live BOMCAD surfaces—including `⌘K` command-palette jumps, unified Studio routes (`web/app/`), native macOS `Bomcad.app` workspaces, REST / SSE / S/4 OData v4 endpoints (`bomcad serve`), CLI commands, 62 MCP agent tools, and Rust domain crates.

Every capability listed below executes live Rust domain logic over an append-only `EventStore` with exact `rust_decimal::Decimal` fixed-point arithmetic and strict RBAC (`bomcad_erp_core::Authorizer`)—zero stubs, zero floating-point money, and zero shadow spreadsheets.

See also:
- [ERP Architecture](SAP-TO-BOMCAD.md) — progressive formality (Tier 0–4), database-per-tenant SQLite WAL architecture, dual-SAP federation, 7-country statutory packs, and verified benchmarks.
- [ERP Data & GL Contracts](ERP-CONTRACTS.md) — database-per-tenant persistence, append-only `EventEnvelope` storage, canonical GL accounts (`1100`–`6110`), human-gated `ProposalBus` approvals, and compliance boundaries.
- [Platform & API Contracts](../../contracts/README.md) — database-per-tenant open-file layout, `/api/*` REST/SSE/OData v4 routes, authenticated session & draft-only agent tokens, and `ProposalBus` approvals.
- [Agent tools](../../crates/tools/TOOLS.md) — all **62 MCP tools** (`51` strictly read-only + `11` human-gated `propose_*` write-staging tools across Engineering, Operations, and Books).
- [Commands](../../crates/cli/COMMANDS.md) — `bomcad serve` and `bomcad erp` command-line reference.

---

## Quick Reference: What SAP Cannot Do (5 Geometry-Coupled Capabilities)

Traditional ERPs treat a part number (`MARA` / `OITM`) as an opaque string detached from 3D solid geometry. BOMCAD binds live watertight 3D meshes (`bomcad-scene`, `bomcad-fit`, `bomcad-compare`, `<bomcad-viewer>`) directly into commercial, shop-floor, quality, and lifecycle transactions:

1. **Quote-Time 3D Clash Blocking (`bomcad-configurator` + `bomcad-fit`)** — SAP LO-VC and AVC validate symbolic characteristic formulas, not physical interference. During every quote (`POST /api/configurator/configure`, `bomcad erp configure`, MCP `erp_configure`), BOMCAD builds the parametric 3D `.mesh` assembly and runs real `bomcad-fit` clearance and interference checks, transitioning clashing builds to `QuoteStatus::BlockedByGeometry` with exact interference metrics and remediation guidance before a sales order can ever be booked.
2. **3D + ERP ECO Blast-Radius Analysis (`bomcad-ecm` + `bomcad-compare`)** — Before an engineering change can pass `Permission::ApproveEco`, BOMCAD diffs the before/after 3D `.mesh` geometry (`shape_changed`, added/removed solids and volume in mm³), diffs the revisioned BOM, and joins the result live against `StockLedger` balances (Unrestricted, Quarantine `1340`, Project Q-Stock `1330`), open `PurchaseOrder` lines, and WIP `WorkOrder`s—producing exact dollar exposure and executable dispositions (`UseAsIs`, `Rework`, `Scrap`, `CancelOrRevisePo`).
3. **3D Shop-Floor MES Kiosk with Live Clearance Overlays (`bomcad-mes` + `<bomcad-viewer>`)** — Replaces static paper travelers and disconnected POD screens with a touch-ready 3D MES station (`#mes`) binding the live `<bomcad-viewer>` assembly and `bomcad-fit` clearance overlays directly to start/pause/resume/complete labor timers, barcode child lot/serial genealogy per solid, and automatic in-process QA/NCR blocking gates.
4. **Unified Digital CAD + Physical Quality Inspection (`bomcad-quality` + `bomcad-fit`)** — Incoming, In-Process, Final FAT, and ATEX inspection plans record BOMCAD digital CAD verification checks (`fit`, `rule`, `print`) alongside physical CMM and coupon measurements in a single inspection record, automatically posting SAP `322` quarantine (`1340`), NCR dispositions, balanced scrap (`5120`), and effectiveness-verified CAPA closures.
5. **20-Year As-Built 3D Field Digital Twin & Pick-to-Spare (`bomcad-field` + `<bomcad-viewer>`)** — Every serialized shipment freezes its commit-pinned `.mesh` snapshot, recursive as-built lot/serial/firmware BOM, and FAT certificates. Years later, clicking a solid on the installed unit (`POST /api/field/pick-spare`, MCP `erp_pick_spare`) walks multi-hop ECO supersession chains and cumulative retrofit adapter kits to issue an exact priced spare-parts quote (`4200`).

---

## 1. Basis, Organization & RBAC

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `T001` / `OX02` (Company Codes) | `OADM` (Company Details) | `⌘K → T001` · `#overview` · Entity Selector · `GET /api/health` · `bomcad-erp-core` (`CompanyProfile`) | Multi-entity USD/EUR/MXN company registry with functional currency, statutory jurisdiction, and `ErpOrigin` (`Bomcad`, `SapS4`, `SapB1`) in one workspace. |
| `T001W` / `OX10` (Plants & Locations) | `OWHS` (Warehouses) | `⌘K → T001W` · `#overview` · `#sap-atp` · `GET /api/overview` · `bomcad-erp-core` (`PlantProfile`) | Plants bind directly to company codes, transfer lanes, MRP inputs, and finite-capacity work-center calendars across S/4 and B1 sites. |
| `TCURR` / `OB08` (Exchange Rates) | `ORTT` (Exchange Rates & Indexes) | `⌘K → OB08` · `#finance` · `Bomcad.app` Overview · `GET /api/finance/consolidation` · `bomcad-erp-core` (`FxTable`, `FxRate`) | Exact `Decimal` date-effective FX table with 4-decimal precision, period-average rate helpers, and zero IEEE-754 rounding drift. |
| `T006` / `CUNI` (Units of Measure) | `OUOM` / `UGP1` (UoM Groups) | `⌘K → CUNI` · `bomcad-erp-core` (`Qty`, `Unit`, `Dimension`) | Strongly-typed dimensional arithmetic (`Count`, `Length`, `Mass`, `Volume`, `Time`) with UN/CEFACT codes (`EA`/`H87`, `M`/`MTR`, `KG`/`KGM`); refuses cross-dimension mixing (`M` vs `EA`) at compile/validation time. |
| `PFCG` (Role Maintenance) | Authorization Groups | `⌘K → PFCG` · Workspace Role Assignments · `HttpOnly; SameSite=Lax` sessions + scoped `bct_...` / draft-only `bca_...` tokens · `bomcad-auth` + `bomcad-erp-core` (`Role`, `Permission`, `Authorizer`) | 11 canonical workspace roles (`Admin` through `Agent`) and 13 granular permissions enforced uniformly on `/api/v2/*`, OData v4, FFI, and `ProposalBus` approvals; draft-only `bca_...` agent tokens can stage proposals and are strictly blocked (`HTTP 403`) from self-approving or executing postings. |
| `SU01` (User Maintenance) | `OUSR` (Users) | `⌘K → SU01` · `/api/v2/auth/*` (`auth.sqlite`) · Scoped API & Agent Tokens · `bomcad-auth` + `bomcad-erp-core` (`Actor`) | Argon2id-hashed user accounts, per-launch local owner loopback sign-in, and scoped `Actor` identities with tenant, `allowed_companies`, and `allowed_plants` isolation. |
| `CDHDR` / `CDPOS` / `SCU3` (Change Documents) | `ADOC` / `AITM` (History Log) | `⌘K → CDHDR` · Real-Time Event Stream + Audit Trail · `GET /api/v2/tenants/{tenant}/stream`, `GET /api/events` · `bomcad-erp-core` (`EventEnvelope`) | Full append-only event sourcing (`v: 1`, UUIDv7 `EventId`, `actor`, `git_commit`, `reverses`); operational history IS the immutable audit log with zero unlogged direct table overwrites. |
| `SCAL` (Factory Calendar) | Holiday Dates (`OHLD`) | `⌘K → SCAL` · `#mrp` · `bomcad-erp-core` (`BusinessCalendar`) | Country-aware working-day calendars (`for_country`) driving deterministic MRP lead-time offsets and finite-capacity APS scheduling. |

---

## 2. Material Master, BOMs & Engineering Change

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `MM01` / `MM02` / `MM03` (Material Master) | Item Master Data (`OITM`) | `⌘K → MM03` · `parts.json` + `Bomcad.app` Catalog · `GET /sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product` · `bomcad-project` + `bomcad-ecm` | Plain Git-versioned engineering catalog (`parts.json`) linked directly to `.mesh`/`.step` CAD solids; graduates from Tier 0 folder to Tier 4 multi-plant ERP without re-keying SKUs. |
| `MARA` / `MARC` (General & Plant Material Data) | `OITM` / `OITW` | `⌘K → MARA` · `#sap-atp` · `bomcad-sap-bridge` (`MaraRow`, `MarcRow`, `CanonicalPart`, `PlantMrpProfile`) | Strongly-typed S/4 + B1 ingestion normalizing duplicate part numbers, plant MRP profiles, procurement types, and special procurement keys (`SOBSL=50` phantoms). |
| `CS01` / `CS02` / `CS03` (Bill of Material) | Bill of Materials (`OITT` / `ITT1`) | `⌘K → CS03` · `#eto-ecm` · `GET /sap/opu/odata4/bomcad/API_BILL_OF_MATERIAL_SRV/MaterialBOM` · `bomcad-ecm` + `bomcad-mrp` | Acyclic, Git-commit-pinned BOMs verified directly against 3D `.mesh` scene solids to catch CAD-to-ERP drift (missing parts, wrong fastener counts, ghost solids). |
| `STKO` / `STPO` (BOM Header & Item Tables) | `OITT` / `ITT1` | `⌘K → STKO` · `#sap-atp` · `bomcad-sap-bridge` (`StkoRow`, `StpoRow`, `UnifiedBomEdge`) | Detects circular BOMs, broken phantom assemblies with stranded `MARD` stock, and S/4 vs. B1 quantity divergence before migration cutover. |
| `CS11` / `CS12` (Multi-Level BOM Explosion) | BOM Report | `⌘K → CS12` · `#mrp` · `#finance` · `bomcad-mrp` (`CompactBom`) + `bomcad-finance` (`StandardCostRollup`) | Deterministic Low-Level Code (LLC) multi-level explosion shared by MRP netting, standard cost rollup, and scrap-adjusted net requirements. |
| `CS15` (Single-Level / Multi-Level Where-Used) | Where-Used Report | `⌘K → CS15` · `#eto-ecm` · `GET /api/ecm/ecos` · `bomcad-ecm` (`compute_bom_diff`, `BlastRadiusReport`) | Instant reverse-explosion joined to 3D geometry diffs, live inventory buckets, open POs, and active WIP work orders. |
| `CC01` / `CC02` / `CC03` & `AENR` (Engineering Change Master) | No native ECO (manual revision text) | `⌘K → CC01` · `#eto-ecm` · `GET /api/ecm/ecos` · `bomcad-ecm` (`eco.drafted` → `eco.implemented`) | Revisioned `PartRevision` master with date and natural-serial effectivity, `Permission::ApproveEco` gating, multi-hop supersession + adapter-kit chains, and automated **3D `bomcad-compare` + ERP Blast-Radius Analysis**. |

---

## 3. Variant Configuration & 3D CPQ

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `CU41` (Configuration Profile) | External CPQ add-on | `⌘K → CU41` · `#configurator` · `Bomcad.app` Operations · `GET /api/configurator/families` · `bomcad erp families` · `bomcad-configurator` | Declarative product-family models (such as the `VT-MCR` motorized cable reel) pairing characteristic domains with live parametric 3D solid builders. |
| `CT04` / `CL02` (Characteristics & Classes) | User-Defined Fields (UDFs) | `⌘K → CL02` · `#configurator` · `bomcad-configurator` (`volttrack_family` and custom workspace families) | Strongly-typed characteristic domains with explicit allowed values, units, and real-time UI/API/MCP constraint validation. |
| `CU01` / `AVC` (Object Dependencies & Advanced Variant Config) | External configurator scripts | `⌘K → AVC` · `#configurator` · `POST /api/configurator/configure` · MCP `erp_configure` · `bomcad-configurator` | Fixed-point declarative constraint solver eliminating SAP procedural dependency loops and opaque ABAP user exits. |
| `CU50` (Configuration Simulation) | No native simulator | `⌘K → CU50` · `#configurator` · `bomcad erp configure <family> KEY=VAL` · `bomcad-configurator` + `bomcad-fit` | Live parametric `.mesh` synthesis + **quote-time `bomcad-fit` physical clash blocking** (`QuoteStatus::BlockedByGeometry`) so physically interfering hardware cannot be quoted. |
| Super-BOM (`CS01` + Selection Conditions) | Manual variant BOM cloning | `⌘K → CS01` · `#configurator` · `POST /api/configurator/configure` · `bomcad-configurator` | Exact configured BOM explosion with parametric cost, selling price, margin floor verification, and lead-time rollup from a single model definition. |
| Super-Routing (`CA01` + Selection Conditions) | Manual routing copies | `⌘K → CA01` · `#configurator` · `POST /api/configurator/configure` · `bomcad-configurator` | Dynamic operation times and work-center selection emitted directly alongside the configured BOM and 3D `.mesh` scene. |

---

## 4. Inventory Management

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `MATDOC` (Unified Material Document Table) | `OINM` (Warehouse Journal) | `⌘K → MATDOC` · `#ledger` · `Bomcad.app` Ledger & MRP · `GET /api/ledger/stock` · `bomcad-ledger` (`StockLedger::project`) | Unified `MATDOC` + `ACDOCA` event-sourced kernel over 7-dimensional `StockKey` with deterministic `0.00` subledger-to-GL reconciliation on every replay. |
| `MARD` (Storage Location Stock) | `OITW` (Item Warehouse Info) | `⌘K → MARD` · `#ledger` · `GET /api/ledger/stock` · `bomcad-ledger` (`StockPosition`) | Exact `Decimal` stock positions partitioned by company, plant, storage location, lot, serial, WBS element, and special-stock bucket. |
| `MBEW` (Material Valuation) | `OITM` Cost / Valuation Layers | `⌘K → MBEW` · `#ledger` · `bomcad-ledger` (`fifo_layers`, `weighted_average_cost`) | Native FIFO layer queues, Moving Average, and Standard Cost valuation with automatic PPV (`5100`), Mfg Usage (`5110`), and Scrap/Cycle-Count (`5120`) variance postings. |
| `MIGO 101` (Goods Receipt for PO) | `OPDN` (Goods Receipt PO) | `⌘K → MIGO` · `#ledger` · `POST /api/events` (`stock.received`) · `bomcad-ledger` (`MovementType::GoodsReceiptPo`) | Atomic inventory receipt into `1300` (or Project Q-Stock `1330`) paired with balanced GR/IR (`2110`) accrual and optional lot/serial genealogy registration. |
| `MIGO 261` (Goods Issue to Production Order) | `OIGE` (Issue for Production) | `⌘K → MIGO` · `#ledger` · `#mes` · `stock.issued` · `bomcad-ledger` (`MovementType::GoodsIssueToOrder`) | Consumes FIFO/Moving-Average/Standard layers from `1300`/`1330` into WIP (`1310`) with forward/backward lot and serial genealogy links. |
| `MIGO 101-WO` (Goods Receipt from Production) | `OIGN` (Receipt from Production) | `⌘K → MIGO` · `#ledger` · `#mes` · `stock.build_completed` · `bomcad-ledger` (`MovementType::GoodsReceiptFromOrder`) | Capitalizes finished assemblies from WIP (`1310`) to Finished Goods (`1320`) and settles production variances into `5110`. |
| `MIGO 301` / `311` (Plant / Storage Location Transfer) | `OWTR` (Inventory Transfer) | `⌘K → MIGO` · `#ledger` · `#wms-pm` · `stock.transferred` · `bomcad-ledger` (`PlantTransfer`, `StorageTransfer`) | Preserves FIFO cost layers and lot/serial traceability across storage locations (`311`) and intra-company plants (`301`) with zero valuation leakage. |
| `MIGO 322` / `321` (Transfer to / Release from Quality Quarantine) | Manual Warehouse Transfer | `⌘K → QA32` · `#ledger` · `#mes` · `stock.quarantined` / `stock.released` · `bomcad-ledger` + `bomcad-quality` | First-class Quarantine bucket (`1340`) automatically triggered by failed CAD or physical inspections, blocking MRP/ATP allocation until `321` QA release. |
| `MIGO 551` (Goods Issue for Scrapping) | Goods Issue (`OIGE`) | `⌘K → MIGO` · `#ledger` · `stock.scrapped` · `bomcad-ledger` (`MovementType::Scrap`) | Immediate inventory relief balanced against Scrap/Cycle-Count Variance (`5120`) with NCR/ECO disposition traceability. |
| `MIGO 601` (Goods Issue for Sales Delivery) | `ODLN` (Delivery) | `⌘K → VL01N` · `#sap-atp` · `#wms-pm` · `stock.issued` / `so.shipped` · `bomcad-ledger` (`SalesDelivery`) + `bomcad-sales` | Atomic serialized/lot delivery relieving `1320` into COGS (`5000`) or Intercompany COGS (`5050`) while freezing the 3D Field Digital Twin. |
| `MIGO 641` & `101-STO` (Two-Step Stock Transport Order) | `OWTR` + In-Transit Warehouse | `⌘K → MIGO` · `#sap-atp` · `stock.sto_shipped` / `stock.sto_received` · `bomcad-ledger` (`StoShip`, `StoReceive`) | Two-step cross-plant / intercompany STO routing inventory through Intercompany In-Transit (`1390`) with exact transfer-lane lead times. |
| `MI01` / `MI04` / `MI07` & `MIGO 701/702` (Physical Inventory & Cycle Count) | Inventory Counting (`OINC` / `OIQR`) | `⌘K → MI01` · `#wms-pm` (`CycleCountScan`) · `POST /api/wms/scan` · `stock.cycle_counted` · `bomcad-ledger` (`CycleCountAdjustment`) | Barcode-driven cycle counts posting `701` gain / `702` loss directly into `5120` while keeping WMS bin totals 100% conserved with `MATDOC`. |
| `MB51` / `MMBE` (Material Document List & Stock Overview) | Inventory Audit Report / Warehouse Stock | `⌘K → MB51` · `⌘K → MMBE` · `#ledger` · `GET /api/ledger/stock` · `GET /sap/opu/odata4/bomcad/API_MATERIAL_DOCUMENT_SRV/A_MaterialDocumentHeader` | Instant stock overview across all buckets + full movement audit trail + forward/backward lot & serial genealogy (`LotGenealogy`, `SerialGenealogy`). |

---

## 5. Procurement & Logistics Invoice Verification

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `BP` / `XK01` / `LFA1` (Vendor Master) | Business Partner Master (`OCRD`) | `⌘K → XK01` · `#ledger` · `GET /api/procure/orders` · `bomcad-procure` (`vendor.upserted`) | Unified vendor master with currency, payment terms, tax IDs, and intercompany counterparty flags across S/4 and B1 entities. |
| `ME11` / `ME12` / `ME13` & `EINA` / `EINE` (Purchasing Info Records) | Vendor Catalog / Special Prices | `⌘K → ME11` · `#ledger` · `bomcad-procure` (`pir.upserted`, `PriceBreak`) | Tiered quantity `PriceBreak` ranking and lead-time sourcing selection evaluated deterministically during RFQ and MRP conversion. |
| `ME41` / `ME47` / `ME49` (RFQ & Price Comparison) | Purchase Quotation (`OPQT`) | `⌘K → ME41` · `#ledger` · `bomcad-procure` (`rfq.created`) | Multi-vendor quote ranking with automatic conversion of winning bids into RBAC-gated Purchase Orders. |
| `ME21N` / `ME22N` / `ME23N` & `EKKO` / `EKPO` (Purchase Orders) | Purchase Order (`OPOR` / `POR1`) | `⌘K → ME21N` · `#ledger` · `GET /api/procure/orders` · `GET /sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder` · `bomcad-procure` | Draft-to-approved PO lifecycle (`Permission::ApprovePo`), partial Goods Receipts, WBS Q-stock account assignment, and pure-Rust PDF PO output (`GET /api/docs/pdf/po`). |
| `MIRO` (Logistics Invoice Verification — 3-Way Match) | A/P Invoice (`OPCH` / `PCH1`) matched to GRPO (`OPDN`) | `⌘K → MIRO` · `#ledger` · `#copilots` · `POST /api/copilots/run/invoice-match` · `bomcad-procure` (`ThreeWayMatchResult`) | Automated PO ↔ GR ↔ Invoice 3-way match enforcing strict quantity/price `MatchTolerance` rules, blocking overbills (`MatchBlockReason`), clearing GR/IR (`2110`), and booking PPV (`5100`). |
| `MIGO` / `MIRO` Delivery Costs (Landed Cost) | Landed Costs (`OIPF`) | `⌘K → MIRO` · `#ledger` · `bomcad-procure` (`allocate_landed_cost`, `LandedCostCharge`) | Deterministic freight, duty, and brokerage allocation across receipt lines by value, weight, or quantity—capitalizing landed cost straight into inventory valuation layers. |
| Tier 1 Studio Procurement & Spend Reconciliation | Spreadsheets / QuickBooks | `⌘K → ME23N` · `#ledger` · `bomcad erp reconcile-hsm` · MCP `erp_reconcile_hsm` · `bomcad-procure` | Verified read-only multi-year hardware-studio BOM/ledger reconciliation verified to `$0.00` variance and acyclic BOM integrity with zero manual re-keying. |

---

## 6. Material Requirements Planning & PP/DS

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `MD01N` (MRP Live) | MRP Wizard (`OMRP`) | `⌘K → MD01N` · `#mrp` · `GET /api/mrp/md04` · `bomcad-mrp` (`run_mrp`, `FastMrpEngine`) | `rayon`-parallel Rust engine verified at **100,000 SKUs / 1,000,000 BOM lines in ~67 ms** (60 time buckets, 6 LLC tiers, 4.17M planned orders) on an 8 GB Mac—eliminating overnight batch windows and HANA RAM licensing. |
| `MD04` (Stock/Requirements List) | MRP Order Recommendations (`ORCM`) | `⌘K → MD04` · `#mrp` · `Bomcad.app` Ledger & MRP · `GET /api/mrp/md04?plant=` · `bomcad-mrp` | Live time-phased `MD04` netting table showing on-hand, scheduled receipts, dependent demands, projected available balance, and exception messages per plant. |
| `MD05` (MRP List) | Saved MRP Scenario | `⌘K → MD05` · `#mrp` · `GET /api/mrp/md04` · `bomcad-mrp` | Deterministic snapshotable MRP output reproducible to the exact unit from any commit-pinned BOM and `EventStore` sequence number. |
| Low-Level Code (`MARC-DISST`) Explosion | MRP BOM Levels | `⌘K → MD01N` · `#mrp` · `bomcad-mrp` (`CompactBom`, `llc_of`, `parts_at_level`) | Automatic topological Low-Level Code assignment with cycle detection and scrap-inflated dependent demand (`effective_qty_per`). |
| `MD09` (Pegging) | Pegging Report | `⌘K → MD09` · `#mrp` · `GET /api/mrp/md04` · `bomcad-mrp` | Multi-level root pegging tracing every component shortage or planned purchase requisition all the way up to the originating customer sales order or ETO WBS milestone. |
| Lot-Sizing Rules (`EX`, `FX`, `PK`, `WB`) | Order Multiple / Min Order Qty | `⌘K → MD04` · `#mrp` · `bomcad-mrp` (`apply_lot_sizing`: `LotForLot`, `FixedOrderQty`, `PeriodOfSupply`, `PackMultiple`) | Exact `Decimal` lot-sizing policies respecting minimum order quantities, vendor pack multiples, and period-of-supply coverage. |
| `CM25` / PP/DS Finite Capacity Scheduling | Resource Capacity (`ORSC`) | `⌘K → CM25` · `#mrp` · `#wms-pm` · `bomcad-mrp` (`schedule_finite_capacity`, `ApsSchedule`) + `bomcad-maintenance` | Finite-capacity APS work-center load leveling with amber bottleneck alerts and live outage injection directly from Plant Maintenance breakdown events. |
| `MS01` / LTP (Long-Term Planning / What-If) | MRP Scenarios | `⌘K → MS01` · `#mrp` · `POST /api/mrp/what-if` · MCP `erp_what_if` · `bomcad-mrp` + `InMemoryEventStore::fork_from()` | **Instant branchable What-If simulation**: fork the live `EventStore` in memory, inject a rush order, vendor lead-time slip, or machine outage, and inspect the exact `MrpDiff` without touching production state. |

---

## 7. Production Orders & Shop-Floor MES

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `CR01` / `CR03` & `CRHD` (Work Centers) | Resource Master (`ORSC`) | `⌘K → CR03` · `#mrp` · `#mes` · `GET /api/ops/work-orders` · `bomcad-ops` (`WorkCenter`) | Work centers unify labor rate (`5200`), machine overhead rate (`5210`), daily minute capacity, APS scheduling, and PM equipment meters. |
| `CA01` / `CA03` & `PLKO` / `PLPO` (Routings) | Route Stages | `⌘K → CA03` · `#mes` · `GET /api/ops/work-orders` · `bomcad-ops` (`Routing`, `RoutingOperation`) | Multi-step setup + run routings feeding both `CK11N` standard cost rollups and live 3D MES station dispatch queues. |
| `CO01` / `CO02` / `CO03` & `AFKO` / `AFPO` (Production Orders) | Production Order (`OWOR` / `WOR1`) | `⌘K → CO01` · `#mes` · `GET /api/ops/work-orders` · `bomcad-ops` (`wo.created` → `wo.closed`) | Full production order lifecycle (`create`, `release`, `kit`, `confirm`, `scrap`, `complete`, `close`) gated by `Permission::ReleaseProduction`. |
| `CO27` / `MFBF` (Component Kitting & Backflushing) | Issue for Production (`OIGE`) | `⌘K → CO27` · `#mes` · `#ledger` · `bomcad-ops` (`issue_kit`) + `bomcad-ledger` | Links component reservations (`stock.reserved`) to atomic `261` kitting/backflushing into WIP (`1310`) with serial/lot capture. |
| `CO11N` / `CO15` (Production Operation Confirmations) | Time / Receipt Reporting | `⌘K → CO11N` · `#mes` · `POST /api/mes/operation` · `bomcad-ops` (`confirm_operation`) + `bomcad-mes` | Live start/pause/resume/complete operator timers automatically absorbing Direct Labor (`5200`) and Machine Overhead (`5210`) into WIP (`1310`) with real-time efficiency metrics. |
| `SAP DM / ME` (Digital Manufacturing POD & Genealogy) | Paper Shop-Floor Travelers | `⌘K → POD` · `#mes` · `GET /api/mes/stations`, `POST /api/mes/genealogy` · `bomcad-mes` (`MesEngine`) | **Touch-ready 3D MES Kiosk**: displays the interactive `<bomcad-viewer>` 3D assembly and `bomcad-fit` clearance overlays above the fold while scanning child serial/lot genealogy directly onto named CAD solids. |
| In-Process QA Hold & Paper Traveler Output | Manual QC Sign-off / Crystal Report | `⌘K → QA32` · `#mes` · `POST /api/mes/qa` · `GET /api/docs/pdf/traveler` · `bomcad-mes` + `bomcad-docs-pdf` | Out-of-tolerance measurements auto-lock the MES operation, open an NCR, and trigger `322` quarantine; printable QR Shop-Floor Travelers render in pure Rust. |

---

## 8. Universal Journal, CO & Group Reporting

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `ACDOCA` / `BKPF` (Universal Journal) | Journal Entries (`OJDT` / `JDT1`) | `⌘K → ACDOCA` · `#finance` · `GET /api/events?aggregate_type=journal` · `bomcad-finance` (`FinanceEngine`, `JournalEntry`) | Every stock, procurement, manufacturing, sales, ETO, payroll, and FX event writes a single validated Universal Journal entry balanced to exact `Decimal` zero in both transaction and functional currencies. |
| `FS00` / `SKA1` (Chart of Accounts) | Chart of Accounts (`OACT`) | `⌘K → FS00` · `#finance` · `bomcad-erp-core` (`accounts`) + `bomcad-finance` (`ChartOfAccounts`) | Canonical chart (`1100`–`6110`) with explicit normal balance, account classification, and intercompany partner flags across all entities. |
| `FB01` / `FB50` (Post G/L Document) | Journal Entry (`OJDT`) | `⌘K → FB50` · `#finance` · `POST /api/events` (`journal.posted`) · `bomcad-finance` | Enforces `Permission::PostJournal`, open fiscal-period verification, and `validate_balanced()` before appending to `EventStore`. |
| `FB03` / `FAGLL03` (Display Document & G/L Line Items) | General Ledger Report | `⌘K → FAGLL03` · `#finance` · `GET /api/finance/trial-balance` · `GET /api/events` · `bomcad-finance` | Complete line-item drill-down from Trial Balance back to the exact originating `EventEnvelope`, `git_commit`, PO, WO, or WBS element. |
| `FB08` (Reverse Document) | Cancel / Reverse Journal Entry | `⌘K → FB08` · `#finance` · `journal.reversed` · `bomcad-erp-core` (`JournalEntry::reversal`) + `bomcad-finance` | Immutable append-only reversals (`reverses: Some(orig_id)`) preserving a 100% tamper-evident GoBD / SOX audit trail. |
| `FBL1N` / `F110` (Vendor Open Items & AP Payment) | A/P Aging & Outgoing Payments (`OPCH` / `OVPM`) | `⌘K → FBL1N` · `#finance` · `bomcad-finance` (`post_ap_invoice`, `post_ap_payment`, `AgingReport`) | Automated AP open-item subledger (`2100`), aging buckets, payment clearing, and automatic realized FX gain/loss (`6100`). |
| `FBL5N` / `F-28` (Customer Open Items & AR Receipt) | A/R Aging & Incoming Payments (`OINV` / `ORCT`) | `⌘K → FBL5N` · `#finance` · `bomcad-finance` (`post_ar_invoice`, `post_ar_receipt`, `AgingReport`) | Automated AR open-item subledger (`1200`), aging buckets, MX Pagos 2.0 PPD receipt linking, and realized FX gain/loss (`6100`). |
| `F.01` / `FAGLB03` (Financial Statements & Trial Balance) | Balance Sheet / P&L / Cash Flow | `⌘K → F.01` · `#finance` · `GET /api/finance/trial-balance`, `GET /api/finance/statements` · `bomcad-finance` | Live replayed Trial Balance, Income Statement, Balance Sheet (`Assets == L+E` to `0.00`), Cash Flow Statement, and WBS Project Margin. |
| `OB52` / `MMPV` (Open/Close Posting Periods) | Posting Periods (`OFPR`) | `⌘K → OB52` · `#finance` · `period.closed` · `bomcad-finance` (`Permission::ClosePeriod`) | Cryptographically verifiable monthly period-close checkpoints (`ledger/checkpoints/`) that reject backdated postings to closed periods. |
| `FAGL_FCV` (Foreign Currency Valuation) | Exchange Rate Differences | `⌘K → FAGL_FCV` · `#finance` · `fx.revalued` · `bomcad-finance` (`revalue_foreign_balances`) | Period-end unrealized FX revaluation on open foreign-currency AR/AP/cash (`6110`) with automated next-period auto-reversal. |
| `CK11N` / `CK40N` (Standard Cost Estimate & Costing Run) | BOM Cost Rollup | `⌘K → CK11N` · `#finance` · `bomcad-finance` (`StandardCostRollup`, `CostingCatalog`) | Multi-level BOM + routing cost rollup separating purchased material, scrap, direct labor (`5200`), and machine overhead (`5210`) down to exact `Decimal` cents. |
| `CXCD` / SAP Group Reporting (Consolidation & Eliminations) | External Consolidation / Excel | `⌘K → CXCD` · `#finance` · `Bomcad.app` Overview · `GET /api/finance/consolidation` · `bomcad-finance` (`consolidate_group`) | Real-time **IAS 21 / ASC 830** multi-currency consolidation (`US01` USD + `DE01` EUR + `MX01` MXN), automatic Cumulative Translation Adjustment (`3200`), and exact `0.00` intercompany AR/AP (`1250`/`2300`) & Revenue/COGS (`4050`/`5050`) eliminations. |
| `PC00_M99_CIPE` (Payroll Posting to Accounting) | Manual Payroll Journal | `⌘K → FB50` · `#finance` · `payroll.imported` · `bomcad-finance` (`import_payroll_batch`) | Validated cost-center payroll batch import booking `5300` Payroll Expense and tax liabilities (`2220`) directly into the Universal Journal. |

---

## 9. Engineer-to-Order Project Systems

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `CJ20N` & `PROJ` / `PRPS` (Project Builder & WBS Master) | Project Management (`OPMG` / `OPRJ`) | `⌘K → CJ20N` · `#eto-ecm` · `GET /api/eto/projects` · `bomcad-eto` (`wbs.created`) | Native hierarchical WBS trees (`Engineering`, `LongLeadProcurement`, `Fabrication`, `FactoryAcceptanceTest`, `Commissioning`) linked directly to Git CAD assemblies. |
| `CNMM` (Project-Oriented Procurement / Progressive BOM) | Manual Long-Lead POs | `⌘K → CNMM` · `#eto-ecm` · `wbs.provisional_bom_released` · `bomcad-eto` (`ProgressiveBom`, `BomLineMaturity`) | Explicit engineering maturity gates (`DraftEngineering` → `ProvisionalLongLead` → `EngineeredFrozen` pinned to Git SHA) allowing long-lead procurement before final detailed design freezes. |
| Project Stock `Q` (`MSPR` / `MIGO 101 Q`) | Dedicated Project Warehouse | `⌘K → MSPR` · `#eto-ecm` · `#ledger` · `bomcad-eto` (`QStockReceiptInput`) + `bomcad-ledger` (`1330`) | WBS-isolated **Project Q-Stock (`1330`)** ensuring long-lead motors and forgings reserved for a specific customer contract cannot be cannibalized by standard stock orders. |
| `CN25` / `CJI3` (Project Progress & Actual Costs) | Project Cost Report | `⌘K → CN25` · `#eto-ecm` · `GET /api/eto/projects` · `bomcad-eto` + `bomcad-finance` (`wbs_project_margin`) | Live actual cost rollup from Q-stock receipts, WIP labor/overhead confirmations, and vendor invoices tagged with `with_wbs`. |
| `CNE1` / `CNE5` (Progress Analysis / Earned Value) | External EVM Spreadsheet | `⌘K → CNE5` · `#eto-ecm` · `GET /api/eto/projects` · `bomcad-eto` | Live **ANSI/EIA-748 Earned Value Management** computing `BAC`, `PV`, `EV`, `AC`, `CPI`, `SPI`, `EAC`, and live margin directly from posted events. |
| `DP90` / `VF01` (Resource-Related & Milestone Billing) | Stage Billing (`OINV`) | `⌘K → DP90` · `#eto-ecm` · `wbs.milestone_billed` · `bomcad-eto` + `bomcad-finance` | Contract milestone invoicing reconciling Deferred Revenue (`2400`) and ETO Project Revenue (`4100`) cleanly into `TaxInvoice` and AR (`1200`). |

---

## 10. Sales, Pricing & aATP

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `VA21` / `VA23` (Sales Quotation) | Sales Quotation (`OQUT`) | `⌘K → VA21` · `#configurator` · `POST /api/configurator/configure` · `quote.configured` · `bomcad-sales` + `bomcad-configurator` | Configured quotes embed live 3D `.mesh` geometry, `bomcad-fit` clearance sign-off, unit cost, and margin-floor enforcement before customer issue. |
| `VK11` / `PRCD_ELEMENTS` (Pricing Conditions) | Price Lists & Special Prices (`OSPP` / `ITM1`) | `⌘K → VK11` · `#configurator` · `#sap-atp` · `bomcad-sales` (`PriceListEntry`, `VolumeTier`, `CustomerTier`) | Deterministic tiered volume pricing and hard margin-floor guards preventing under-cost quoting. |
| `VA01` / `VA02` / `VA03` & `VBAK` / `VBAP` (Sales Orders) | Sales Order (`ORDR` / `RDR1`) | `⌘K → VA01` · `#sap-atp` · `GET /api/sales/orders` · `GET/POST /sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder` · `bomcad-sales` | Order-to-cash lifecycle (`so.created` → `so.invoiced`) exposed natively via REST, live S/4 OData v4, EDI X12 `850`, and SAP IDoc `ORDERS05`. |
| `CO09` / aATP (Availability Check & Multi-Plant ATP/CTP) | Available-to-Promise Report | `⌘K → CO09` · `#sap-atp` · `POST /api/sales/atp` · MCP `erp_atp` · `bomcad-sales` (`evaluate_atp_ctp`) | **Cross-Plant S/4 ↔ B1 Rescue STO**: evaluates local plant stock + intercompany transfer lanes (`US-01`, `DE-01` → `MX-01`) + scheduled receipts + finite-capacity CTP, solving regional B1 subsidiary blind stockouts automatically. |
| `VL01N` / `VL02N` & `LIKP` / `LIPS` (Outbound Delivery) | Delivery (`ODLN` / `DLN1`) | `⌘K → VL01N` · `#wms-pm` · `#sap-atp` · `so.shipped` · `GET /api/docs/pdf/packing-slip` · `bomcad-sales` + `bomcad-wms` + `bomcad-docs-pdf` | Pairs serialized `601` inventory issue and COGS (`5000`) with SSCC-18 Handling Units, GS1 Code128B Packing Slips, Customs Commercial Invoices, and Serialized CoCs. |
| `VF01` / `VF03` & `VBRK` / `VBRP` (Billing Document) | A/R Invoice (`OINV` / `INV1`) | `⌘K → VF01` · `#compliance` · `#finance` · `so.invoiced` · `bomcad-sales` + `bomcad-compliance` | Emits canonical `TaxInvoice` into AR (`1200`), Revenue (`4000`/`4050`), Tax Payable (`2200`), and the target country's statutory e-invoice pack in one atomic flow. |
| Intercompany Sales (`IV` / `STO` Mirroring) | Manual B1if / Re-keyed PO & SO | `⌘K → VA01` · `#sap-atp` · `GET /api/sap/audit` · `bomcad-sap-bridge` (`IntercompanyOrderLink`) + `bomcad-sales` | Automatically detects S/4↔B1 intercompany quantity, price, and currency breaks and pairs mirror legs for zero-diff consolidation eliminations. |

---

## 11. Quality Management

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `QA32` & `QALS` (Inspection Lot Selection & Lot Master) | Add-on / Manual QC Log | `⌘K → QA32` · `#mes` · `POST /api/mes/qa` · `qm.inspection_recorded` · `bomcad-quality` (`QualityEngine`) | Unifies `Incoming`, `InProcess`, `FinalFAT`, and `ATEX` inspection lots across procurement, shop-floor MES, and finished-goods release. |
| `QE51N` (Results Recording) | Spreadsheet Inspection Sheet | `⌘K → QE51N` · `#mes` · `bomcad-quality` (`DigitalCheckEvidence`, `PhysicalMeasurement`, `CouponVsCadDelta`) | **Unified CAD + Physical Checks**: records BOMCAD `bomcad-fit`, design rule, and print checks alongside CMM/coupon physical tolerances in one verifiable inspection lot. |
| `QA11` & `QAVE` (Usage Decision) | Manual Stock Release | `⌘K → QA11` · `#mes` · `#ledger` · `bomcad-quality` (`InspectionVerdict`) + `bomcad-ledger` | Usage decisions atomically trigger SAP `322` quarantine (`1340`), `321` release to unrestricted/Q-stock, or `551` scrap (`5120`) with zero lag between QA and inventory. |
| `QM01` / `QM02` / `QM03` & `QMEL` (Quality Notification / NCR) | Manual Issue Log | `⌘K → QM01` · `#mes` · `ncr.opened`, `ncr.dispositioned` · `bomcad-quality` (`open_ncr`, `disposition_ncr`) | Out-of-tolerance MES or receiving checks auto-open linked NCRs, lock the active shop-floor operation, and track formal MRB dispositions. |
| CAPA Management (`QM02` Tasks / QIM) | External QMS | `⌘K → QM02` · `capa.closed` · `bomcad-quality` (`open_capa`, `complete_corrective_action`, `verify_and_close_capa`) | Closed-loop corrective & preventive action lifecycle requiring explicit effectiveness verification before closure, linked back to the triggering ECO or vendor lot. |

---

## 12. Warehouse Management

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `EWM /SCWM/PRDI` (Inbound Delivery & Directed Putaway) | Bin Allocation on GRPO (`OBIN`) | `⌘K → PRDI` · `#wms-pm` · `GET /api/wms/overview`, `POST /api/wms/putaway` · `bomcad-wms` | Weighted directed-putaway scoring considering zone rules (Receiving, Bulk, PickFace, Cold/Hazmat, Quarantine), ABC velocity, dedicated parts, and bin weight/volume capacity heatmaps. |
| `LT01` / `/SCWM/ADHU` (Warehouse Transfer Order / Task) | Bin Location Transfer | `⌘K → LT01` · `#wms-pm` · `POST /api/wms/scan` (`ConfirmPutaway`) · `bomcad-wms` | Every bin move conserves exact quantities against `MATDOC` (`StockLedger`)—zero bin-to-GL inventory drift. |
| `VL06P` / `/SCWM/MON` (Wave Picking & Warehouse Monitor) | Pick and Pack Manager (`OPKL`) | `⌘K → VL06P` · `#wms-pm` · `GET /api/wms/overview`, `POST /api/wms/scan` (`ConfirmPick`) · `bomcad-wms` (`PickPathKey`) | Natural-sort aisle/rack/level/bin pick-path sequencing with FIFO and FEFO expiration enforcement. |
| `HU02` / `VEKP` (Handling Units & SSCC-18 LPNs) | Packaging / External Label Tool | `⌘K → HU02` · `#wms-pm` · `POST /api/wms/scan` (`PackToHandlingUnit`, `ShipHandlingUnit`) · `bomcad-wms` + `bomcad-docs-pdf` | Native **GS1 SSCC-18** License Plate Numbers with Mod-10 check-digit verification and vector Code128B barcode Packing Slips (`GET /api/docs/pdf/packing-slip`). |
| `/SCWM/RFUI` (RF Mobile Gun Interface) | Mobile WMS Add-on | `⌘K → RFUI` · `#wms-pm` · `POST /api/wms/scan` · `bomcad-wms` | Tablet-responsive barcode scanner workflow (`ConfirmPutaway`, `ConfirmPick`, `CycleCountScan`, `PackToHandlingUnit`, `ShipHandlingUnit`) built directly into the unified Studio (`web/app/`) and Paired Remote PWA. |

---

## 13. Plant Maintenance & Customer Service

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `IE01` / `IE02` / `IE03` & `EQUI` (Equipment Master) | Customer Equipment Card (`OINS`) | `⌘K → IE01` · `#wms-pm` · `GET /api/maintenance/overview` · `bomcad-maintenance` (`Equipment`) | Equipment assets link directly to work centers (`WorkCenter`), criticality tiers, capacity share, and active operational status (`is_available_for_production`). |
| `IK11` (Measurement Documents / Counters) | Manual Service Meters | `⌘K → IK11` · `#wms-pm` · `POST /api/maintenance/meter` · `bomcad-maintenance` (`MeterReading`) | Monotonic runtime-hour and cycle-counter ingestion with strict validation rejecting backward meter tampering. |
| `IP01` / `IP10` (Preventive Maintenance Plans & Scheduling) | Recurring Service Calls | `⌘K → IP01` · `#wms-pm` · `GET /api/maintenance/overview` · `bomcad-maintenance` | Dual-trigger calendar + counter preventive maintenance schedules with automatic due and overdue status evaluation. |
| `IW31` / `IW32` (Maintenance Order & Breakdown Reporting) | Service Call (`OSCL`) | `⌘K → IW31` · `#wms-pm` · `POST /api/maintenance/breakdown` · `bomcad-maintenance` + `bomcad-mrp` | **Live PM → APS Outage Coupling**: reporting a machine breakdown immediately computes `WorkCenterOutage` lost minutes and runs real `bomcad-mrp` finite-capacity APS CTP delay impact across open production orders. |
| `IB51` / `IB53` & `IBIB` (Installed Base) | Equipment Card (`OINS`) | `⌘K → IB51` · `#field` · `GET /api/field/assets` · `bomcad-field` (`InstalledAsset`) | **20-Year As-Built 3D Field Digital Twin**: freezes serialized shipment hierarchy, child lots/serials/firmware, FAT certificates, `git_commit`, and interactive `.mesh` geometry. |
| `IW51` (Service Notification & Spare Parts Order) | Service Call + Sales Quote | `⌘K → IW51` · `#field` · `POST /api/field/pick-spare` · MCP `erp_pick_spare` · `bomcad-field` (`resolve_spare_from_3d_pick`) | **3D Pick-to-Spare**: clicking a worn solid in `<bomcad-viewer>` on a 12-year-old shipped unit traverses multi-hop ECO supersessions + cumulative retrofit adapter kits to generate a priced spare-parts quote (`4200`). |

---

## 14. 7-Country Document & Reporting Compliance + Output

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `DRC` / `EDOC_COCKPIT` (Document & Reporting Compliance) | Electronic Documents Framework (EDoc) | `⌘K → EDOC_COCKPIT` · `#compliance` · `Bomcad.app` Audit & Tax · `GET /api/compliance/artifacts`, `POST /api/compliance/validate` · `bomcad-compliance` + `bomcad-compliance-global` | Unified `CompliancePack` + `EInvoiceTransport` trait across **7 statutory jurisdictions** validated offline against vendored official XSDs, DTDs, Schematron rules, and JSON Schemas (`17/17` verified passes)—zero per-document SAP BTP DRC fees. |
| US Sales Tax Engine (External Vertex / Avalara / Sabrix) | External Tax Add-on | `⌘K → FTXP` · `#compliance` · `bomcad erp validate-compliance` · `bomcad-compliance` (`UsSalesTaxPack`) | Native destination-based state/county/city rate tables, physical & economic nexus registry, industrial exemption certificates (e.g., Nebraska Form 13), and multi-state filing returns. |
| DE XRechnung / Peppol / GoBD (`EDOC_COCKPIT` + `DART`) | DE EDoc + DATEV Export | `⌘K → EDOC_COCKPIT` · `#compliance` · `bomcad-compliance` (`DeEuCompliancePack`) | German USt (`19%`/`7%`), EU B2B reverse charge (`AE`), exports (`G`), OASIS UBL 2.1 **XRechnung 3.0** & **Peppol BIS 3.0** (`xmllint` + EN 16931 Schematron), plus **GoBD / GDPdU** (`index.xml` validated against `gdpdu-01-08-2002.dtd` + 5 CSVs). |
| MX SAT CFDI 4.0 + Pagos 2.0 + Cancellation (`EDOC_COCKPIT`) | MX Electronic Invoice (EDoc) | `⌘K → EDOC_COCKPIT` · `#compliance` · `bomcad-compliance` (`MxCfdiPack`) | Official SAT catalogs, Annex 20 `cadena original`, OpenSSL **RSA-2048 X.509 CSD signing**, pluggable PAC `timbrado` (`TimbreFiscalDigital` 1.1 UUID), **Complemento de Pago 2.0 (PPD)**, and **Cancellation Motivos 01–04** validated offline against SAT XSDs. |
| FR Factur-X & DGFiP FEC (`RFUMSV00` / `FAGL_FEC`) | FR EDoc & FEC Export | `⌘K → EDOC_COCKPIT` · `#compliance` · `GET /api/docs/pdf/hybrid-facturx` · `bomcad-compliance` (`FrFacturXPack`) + `bomcad-docs-pdf` | **Factur-X 1.07 EN 16931** UN/CEFACT CII XML validated against D16B XSDs, embedded byte-identically into ISO 19005-3 **PDF/A-3b** invoices, plus **18-column DGFiP FEC** audit exports. |
| IT FatturaPA SDI (`EDOC_COCKPIT` IT) | IT EDoc SDI | `⌘K → EDOC_COCKPIT` · `#compliance` · `bomcad-compliance` (`ItFatturaPaPack`) | **FatturaPA v1.2.2** (`FPR12`/`FPA12`) SDI XML with Partita IVA, Codice Fiscale, Codice Destinatario, and Natura codes validated offline against official Agenzia delle Entrate XSDs. |
| BR SEFAZ NF-e 4.00 (`J1BNFE` / GRC NF-e) | BR Electronic Fiscal Note | `⌘K → J1BNFE` · `#compliance` · `bomcad-compliance-global` (`BrNfePack`) | **SEFAZ NF-e 4.00 (`PL_009`)** XML with IBGE municipality/CNPJ/NCM validation, Mod-11 `Chave de Acesso`, ICMS/IPI/PIS/COFINS tax groups, and XMLDSig validated against official SEFAZ XSDs. |
| IN NIC GST e-Invoice (`EDOC_COCKPIT` IN) | IN GST E-Invoice Add-on | `⌘K → EDOC_COCKPIT` · `#compliance` · `bomcad-compliance-global` (`InGstPack`) | **NIC GST e-Invoice v1.1** JSON with Mod-36 GSTIN check digit, HSN validation, SHA-256 IRN generation, and RS256 signed QR payload verified against official NIC JSON Schema. |
| `SFP` / `SMARTFORMS` / `NACE` (Adobe Forms & Output Mgmt) | Crystal Reports / PLD | `⌘K → NACE` · `#compliance` · `Bomcad.app` Copilots & Docs · `GET /api/docs/catalog`, `GET /api/docs/pdf/{kind}` · `bomcad-docs-pdf` | **Zero-external-binary pure-Rust PDF 1.7 + PDF/A-3b engine**: renders Purchase Orders, GS1 SSCC-18 Packing Slips (Code128B), Customs Commercial Invoices, Serialized CoCs, Hybrid Factur-X PDF/A-3b Invoices, and QR Shop-Floor Travelers in milliseconds. |

---

## 15. Migration, Wire Protocols & AI Copilots

| SAP S/4HANA T-Code / Table | SAP Business One | BOMCAD Surface (`⌘K` / UI / API / Crate) | Architectural Upgrade |
| --- | --- | --- | --- |
| `LTMC` / `LTMOM` (SAP S/4HANA Migration Cockpit) | Data Transfer Workbench (DTW) | `⌘K → LTMC` · `#sap-atp` · `GET /api/sap/audit` · `POST /api/migrate/graduate` · `bomcad erp graduate` · `bomcad-sap-bridge` | Strongly-typed CSV/JSON codecs for **12+ S/4HANA tables** (`MARA`, `MARC`, `MARD`, `MBEW`, `STKO`/`STPO`, `PLKO`/`PLPO`, `EKKO`/`EKPO`, `AFKO`, `VBAK`/`VBAP`, `MB51`, `ACDOCA`, `LOVC`) and **13 SAP B1 tables** (`OITM`, `OITT`/`ITT1`, `OCRD`, `ORDR`/`RDR1`, `OPOR`/`POR1`, `OJDT`/`JDT1`, `OITW`, `OIGN`/`OIGE`) plus S/4 CSV round-trip export and Tier 1 → Tier 2–4 graduation. |
| `WE02` / `BD87` / `WE19` (ALE IDoc Monitor & Reprocessing) | B1if IDoc Adapter | `⌘K → WE02` · `#sap-atp` · `GET /api/wire/samples`, `POST /api/wire/parse` · `bomcad-wire` (`SapIdoc`) | Pure-Rust XML and fixed-width flat-file parsers/emitters for `MATMAS05`, `BOMMAT04`, `ORDERS05`, and `INVOIC02` with full `EDI_DC40` control records. |
| EDI Subsystem (Seeburger / Sterling / OpenText) | External EDI VAN | `⌘K → EDI` · `#sap-atp` · `GET /api/wire/samples`, `POST /api/wire/parse` · `bomcad-wire` | Native strict **ANSI X12 EDI** parsers and emitters for `850` (PO), `855` (PO Ack), `856` (ASN), and `810` (Invoice) feeding directly into Sales and the Invoice 3-Way Match Copilot. |
| `/IWFND/MAINT_SERVICE` & `/IWFND/V4_ADMIN` (SAP Gateway OData v4) | B1 Service Layer | `⌘K → ODATA` · `#sap-atp` · `GET /sap/opu/odata4/bomcad/$metadata` + 5 S/4 API entity sets · `bomcad-wire` + `bomcad-server` | Drop-in mounted S/4HANA OData v4 router (`API_PRODUCT_SRV`, `API_BILL_OF_MATERIAL_SRV`, `API_SALES_ORDER_SRV`, `API_PURCHASEORDER_PROCESS_SRV`, `API_MATERIAL_DOCUMENT_SRV`) with EDMX `$metadata`, recursive-descent `$filter`/`$orderby`/`$top`/`$expand`, and RBAC enforcement. |
| `B1if` / Intercompany Integration Hub | SAP Business One Integration Framework (`B1if`) | `⌘K → B1IF` · `#sap-atp` · `GET /api/sap/audit` · `bomcad-sap-bridge` (`run_shadow_audit`, `UnifiedEntityGraph`) | Non-invasive **Dual-SAP Shadow-Diff Federation** catching all 6 enterprise failure classes (`DirtyMasterData`, `DriftedOrBrokenBom`, `CadErpDrift`, `IntercompanyRekeyBreak`, `GrIrAndInventoryGlBreak`, `BlindRegionalAtpGap`) and auto-computing exact cross-plant `RescueTransferPlan` STOs. |
| `SAP Joule` / `BTP Build Process Automation` | External RPA / Scripts | `⌘K → JOULE` · `/operations/review` (Approvals) · `GET/POST /api/v2/tenants/{tenant}/proposals` · 11 `propose_*` MCP tools · `bomcad-copilots` (`ProposalBus`) | External agent harnesses (Claude Code, Codex, Antigravity, OpenCode) stage verified proposals (`PROP-0001`, `PROP-0002`, ...) via MCP or draft-only `bca_...` tokens into the tenant's **Approvals** inbox with structured domain verification checks (balanced journals, 3D `bomcad-fit` clearance, live stock); human approval is mandatory (`HTTP 403` on agent self-approval; idempotent execution blocks double-posting). |
| SAP Fiori Launchpad (`/UI2/FLP`) & Agent Tooling | B1 Web Client | `bomcad serve --workspace <dir>` · `web/app/` (Company → Area → Destinations: 5 Engineering, 9 Operations, 6 Books + right-side Properties Inspector) · `web/remote/` (`"api.v2.request"`) · `Bomcad.app` (`data-embed="native"`) · `mobile/ios/` · **62 MCP tools** | Unified **Company → Area (`Engineering | Operations | Books`) → Destinations** Studio across Web Desktop/Mobile (Light/Dark, Comfortable/Dense), E2EE Paired Remote PWA, native Metal/SwiftUI macOS, and native iOS/iPadOS + **62 MCP tools** (`51` strictly read-only + `11` human-gated `propose_*` write-staging tools; see [`crates/tools/TOOLS.md`](../../crates/tools/TOOLS.md)). |

---

## Canonical GL Account Crosswalk (`bomcad_erp_core::accounts`)

Every `MATDOC`, `MIRO`, `CO11N`, `VA01`/`VF01`, `CJ20N`, `FAGL_FCV`, and `Group Reporting` posting maps deterministically to the canonical chart of accounts documented in [ERP Data & GL Contracts](ERP-CONTRACTS.md):

| Account Range | Canonical Codes | SAP Equivalent Account Group |
| --- | --- | --- |
| **Assets** | `1100` Cash · `1200` AR · `1250` Intercompany AR · `1300` Raw Inventory · `1310` WIP · `1320` FG · `1330` Project Q-Stock · `1340` Quarantine · `1390` Intercompany In-Transit · `1410` Input VAT Receivable | Cash, Customer Recon (`D`), BSX Inventory & Special Stock (`Q`, Quarantine, Transit), Input Tax (`VST`) |
| **Liabilities** | `2100` AP · `2110` GR/IR Clearing · `2200` Tax Payable · `2220` Withholding Tax Payable · `2300` Intercompany AP · `2400` Deferred Revenue | Vendor Recon (`K`), `WRX` GR/IR Clearing, Output Tax (`MWS`), Withholding, Contract Liabilities |
| **Equity** | `3000` Common Stock · `3100` Retained Earnings · `3200` CTA FX Translation | Share Capital, Retained Earnings, IAS 21 / ASC 830 Translation Reserve |
| **Revenue** | `4000` Product Revenue · `4050` Intercompany Revenue · `4100` ETO Project Revenue · `4200` Spare Parts Revenue | `ERL` Sales Revenue, Intercompany Revenue, Milestone Revenue, Aftermarket Service |
| **COGS, Costing & FX** | `5000` COGS · `5050` Intercompany COGS · `5100` PPV · `5110` Mfg Usage Variance · `5120` Scrap / Cycle-Count Variance · `5200` Direct Labor Applied · `5210` Machine Overhead Applied · `5300` Payroll Expense · `6100` FX Realized · `6110` FX Unrealized | `GBB-VAX` COGS, `PRD` Price/Usage Variance, `GBB-VNG`/`INV` Scrap & Cycle Count, Activity Allocation, `KDF`/`KDB` Exchange Rate Differences |

---

## Quick Launch: Verify Every Surface Locally

```sh
# 1. Generate the deterministic 3-plant (US01/DE01/MX01) FY2026 VoltTrack digital twin
cargo run -p bomcad-volttrack-sim -- --out ./volttrack

# 2. Boot the Axum HTTP + SSE + S/4 OData v4 server & unified 3-Area Studio (web/app/)
bomcad serve --workspace ./volttrack --port 3480

# 3. Run the 100k-SKU / 1M-BOM MRP scale benchmark (~67 ms explosion)
cargo test --release -p bomcad-mrp --test scale_benchmark -- --nocapture

# 4. Run 3D geometry-coupled CPQ + bomcad-fit clearance proof from CLI
bomcad erp configure VT-MCR drum_diameter_mm=600 motor_frame=IEC132

# 5. Reconcile a Tier 1 hardware studio ledger read-only ($0.00 spend delta)
bomcad erp reconcile-hsm /path/to/ledger
```

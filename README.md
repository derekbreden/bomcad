# Bomcad

**The open-file operating system you run with your agent.** [Bomcad](https://bomcad.com) unites **Engineering**, **Operations**, and **Books** on one open-file SQLite database (`workspace.sqlite`) across **Web**, **Mac (`Bomcad.app`)**, **Cross-Platform Desktop (`desktop/tauri/`)**, **Paired Remote E2EE PWA**, **iOS/iPadOS**, and **Android**.

- **Engineering** — 3D CAD viewer & exact measurements, Fit clearance/interference checks, Print & CNC manufacturability and G-code analysis, BOM & build planning, and ECO blast radius.
- **Operations** — Multi-plant MRP II (`MD04`/`MD07`), finite-capacity scheduling (`CM25`), Shop Floor MES & job costing, Quality & fail-closed CoCs/AS9102 FAI, Sales & CPQ (qty-break matrices and 3D variant configurator), SAP HANA Read-Only Sandbox, and Human Approvals (`Pending Review`).
- **Books** — Double-entry Cash & Accrual accounting, Bank/Card reconciliation, Schedule F / Schedule C / Form 1120-S CPA year-end packs, 1099s, job profitability, and QuickBooks (`.IIF` / CSV / QBO JSON) migration.

Every surface treats **Comfortable | Dense** and **Light | Dark** as first-class modes and keeps a screenshot-legible right-side **Properties Inspector** always available. Each area works standalone out of the box — run Books alone for a farm or service business, Engineering alone on a CAD folder, or all three together on one shared database — with zero in-app AI chat drawers, zero in-app LLM API keys, and zero silent ledger mutations.

![Bomcad showing the pump mount in the Engineering view on Mac](docs/images/hero-3d-1600.webp)

[See the fit](docs/images/fit-1600.webp) · [Inspect a print](docs/images/print-1600.webp) · [Plan a build](docs/images/materials-1600.webp) · [Mac interface](app/DESIGN.md)

## 60-Second Quick Start

Install the `bomcad` binary and start a local workspace:

```sh
cargo install --path crates/cli
bomcad serve --workspace ./my-workspace
```

`bomcad serve` binds on `127.0.0.1:3480` and prints a clickable local sign-in URL (`http://127.0.0.1:3480/?loopback_token=...`). Opening that URL signs you in via an `HttpOnly` session cookie and launches the guided **Welcome & Setup** flow:

- Load any of 5 live **sample companies** in one click: **Hardware D2C**, **Orchard/Farm**, **CNC Job Shop**, **Field Service**, or **Multi-Plant Mfg**.
- Or create your own company vault immediately and import **QuickBooks** (`.IIF` / CSV / QBO JSON), a local **CAD project folder**, or a read-only **SAP HANA** sandbox snapshot.

Every company tenant lives in its own isolated open-file SQLite WAL database (`<workspace>/.bomcad/v2/tenants/<slug>/workspace.sqlite`, with optional Postgres scale-out). Zero financial or PII data is ever written into tracked CAD Git repositories.

### Try the 3D CAD sample

In **Bomcad for Mac**, choose **File → Open the Sample** — or run the CLI directly against [`examples/pump-mount`](examples/pump-mount), which includes the assembly, priced parts catalog, sliced bracket, eight automated checks, and a one-page assembly guide:

```sh
bomcad project examples/pump-mount
bomcad --root examples/pump-mount checks
bomcad -s examples/pump-mount/cad/pump-mount.mesh gap pump cover
```

A [CAD project](crates/project/PROJECT.md) can start as any folder of models, prints, and PDFs. Add a `parts.json` catalog and a `bomcad.toml` to describe assemblies, fits, and costs; [Links](crates/link/LINKS.md) let you and your agent open the exact same view. Reading STEP files from the CLI uses Node and [`step/`](step) ([how it is found](crates/io/FORMATS.md#step-step-stp)).

## Run Bomcad with your own AI agent

Bomcad does not compete with your AI agent or trap you in an in-app chat box. Use **Claude Code**, **Codex**, **Antigravity**, or **OpenCode** directly in two complementary ways:

### 1. Visual Screenshot + Always-On Properties Inspector (zero setup)

Select any part, work order, quote, vendor bill, invoice, bank line, or MRP exception in Bomcad. The always-on right-side **Properties Inspector** displays stable IDs, company codes, dates, quantities, units, and GL accounts cleanly at a glance. Take a screenshot — or drop supplier invoice PDFs, receipts, or bank CSVs straight into your native agent harness — so your agent reads the exact context without setup.

### 2. 62-Tool MCP Server + Draft-Only Agent Token (`bca_...`) → Human Approvals

Click the in-app **Agents** button (or **Settings › Agents** on Mac) to mint a tenant-scoped, draft-only agent token (`bca_...` — strictly read + draft proposals, never approves or posts to ledgers) and copy ready-to-paste setup snippets for **Claude Code**, **Codex**, **Antigravity**, and **OpenCode**.

Or install the first-party [Bomcad Agent Plugin](plugin/README.md) (or run `bomcad mcp` over stdio) to expose all **62 MCP tools** directly to your harness:

- **51 strictly read-only tools** across Engineering/3D CAD, CNC & G-code analysis, Multi-Plant MRP II (`MD04`/`MD07`/pegging), Quality/CoCs, ECO blast radius, Books dual-basis accounting, 21-entity Master Data, and SAP HANA Sandbox introspection.
- **11 human-gated `propose_*` write-staging tools** that run deterministic Rust pre-flight checks (balanced debits = credits, active accounts, open periods, live FIFO stock coverage, acyclic BOMs, live 3D `bomcad-fit` clearance) and stage drafts into your **Approvals** (`Pending Review`) inbox with clickable deep links for 1-click human sign-off.

```sh
# Install the bomcad binary first
cargo install --path crates/cli

# Codex (directly from GitHub)
codex plugin marketplace add derekbreden/bomcad
codex plugin add bomcad@bomcad-local

# Antigravity (from this checkout)
agy plugin install ./plugin

# Claude Code (directly from GitHub)
claude plugin marketplace add derekbreden/bomcad
claude plugin install bomcad@bomcad-local

# Or register standalone stdio MCP directly
claude mcp add bomcad -- bomcad mcp
```

See the [Agent plugin guide](plugin/README.md) for full Claude Code, Codex, Antigravity, OpenCode, and Claude Desktop setup (including `BOMCAD_URL`, `BOMCAD_TENANT`, `BOMCAD_TOKEN`, and local `workspace.sqlite` discovery) and the [62-tool MCP reference](crates/tools/TOOLS.md).

## Clients & Platforms

### Web Workbench (`web/app/`)

Served automatically by `bomcad serve --workspace <dir>`. Unified offline-first PWA with `IndexedDB` field-mutation queuing, live Server-Sent Events (`/api/v2/tenants/{tenant}/stream`), embedded `<bomcad-viewer>` 3D stages, always-on Properties Inspector, and 2×2 display switches (**Comfortable | Dense** × **Light | Dark**).

### Native Mac App (`Bomcad.app`)

Requires Apple silicon, macOS 26, Xcode, [XcodeGen](https://github.com/yonaskolb/XcodeGen), Rust, and Node:

```sh
(cd step && npm ci)              # the STEP reader the app ships
scripts/build-app.sh --release   # prints the path of Bomcad.app
open app/build/DerivedData/Build/Products/Release/Bomcad.app
```

### Cross-Platform Desktop (`desktop/tauri/`)

Windows, Linux, and macOS desktop wrapper built with Tauri v2 (`nsis`/`msi`, `appimage`/`deb`, `dmg`/`app`). Manages an owner-private local `bomcad serve` process automatically with loopback-token session exchange; see [`desktop/tauri/README.md`](desktop/tauri/README.md).

### iOS / iPadOS & Android (`mobile/ios/`, `mobile/android/`)

- **iOS & iPadOS** ([`mobile/ios/README.md`](mobile/ios/README.md)) — Native SwiftUI app with persistent offline `WKWebView` storage, device Keychain token storage, explicit workshop LAN trust policy, `AVFoundation` barcode/QR scanner, and receipt photo capture.
- **Android** ([`mobile/android/README.md`](mobile/android/README.md)) — Capacitor v6 offline-first shell with `IndexedDB`/Service Worker persistence, ML Kit barcode/QR scanner, camera receipt capture, and `window.bomcadNative` API parity with iOS.

### Phone & Tablet Paired Remote PWA (`bomcad.com/remote`)

Open **Settings › Remote**, turn on **Allow remote access**, and choose **Pair New Device…** to generate a one-time QR code. Scan it on a phone or tablet to open `bomcad.com/remote` and add it to your Home Screen as a PWA.

- Models, thumbnails, print/fit renders, guides, and workspace views are served straight from your machine and encrypted end-to-end (`P-256 ECDH` + `AES-256-GCM`).
- `bomcad.com` acts solely as a blind coordinator; the pairing secret stays in the URL `#` fragment, burns on first scan, and each paired device can be revoked individually at any time.

### Embed `<bomcad-viewer>` on your own site

[`web/viewer`](web/viewer) is `<bomcad-viewer>`, a standalone web component that displays a 3D scene on any web page and copies exact pick text matching the desktop app ([viewer reference](web/viewer/README.md)):

```html
<script type="module" src="/viewer/bomcad-viewer.js"></script>
<bomcad-viewer src="/scenes/pump-mount.mesh"></bomcad-viewer>
```

## Migrations, SAP HANA Sandbox & Multi-Plant CLI

Every server, migration, sandbox, and manufacturing engine is also scriptable from the CLI:

```sh
# QuickBooks Desktop (.IIF), CSV, or QBO JSON migration with Trial Balance tie-out (omit --commit for dry-run)
bomcad migrate quickbooks ./exports/company.iif --tenant acme --commit

# SAP S/4HANA & Business One LTMC cutover migration
bomcad migrate sap ./sap-ltmc-dir --tenant acme --commit

# SAP HANA Read-Only Sandbox (import, coverage scorecard, source parity, lineage, ZZ_* extension search)
bomcad sandbox hana-import bkq-demo --tenant hana-sandbox --mandt 100 --commit
bomcad sandbox hana-coverage --tenant hana-sandbox
bomcad sandbox hana-compare --tenant hana-sandbox

# 3D Variant CPQ, statutory compliance validation, and Tier 1 -> Server SQLite graduation
bomcad erp families
bomcad erp configure VT-MCR drum_diameter_mm=600 motor_frame=IEC100 bracket_profile=Standard \
  travel_length_m=60 voltage=400V slip_ring_poles=8 atex_zone=Zone1 --mesh-out reel.mesh
bomcad erp validate-compliance ./volttrack/compliance/mx-cfdi-domestic-2026-001.xml
bomcad erp graduate ./solo-project --out ./factory/server.sqlite
```

### Run the 3-plant VoltTrack FY2026 digital twin

```sh
cargo run -p bomcad-volttrack-sim -- --out ./volttrack
bomcad serve --workspace ./volttrack
```

Generates a complete, reconciled 12-month multi-entity workspace across `US01` (Omaha, USD), `DE01` (Weil am Rhein, EUR), and `MX01` (Monterrey, MXN) with closed periods, watertight `.mesh` assemblies, `0.00` trial-balance / stock-GL / group-consolidation variance across automatic intercompany eliminations, 7-country statutory compliance (US, DE, MX, FR, IT, BR, IN), pure-Rust PDF / hybrid PDF/A-3b documents, EDI X12 & SAP IDoc payloads, WMS bins, 3D MES stations, PM assets, and live `bomcad-fit` CPQ clash blocking.

## Layout

| Path | What |
| --- | --- |
| `crates/scene` `io` `query` `manifold` `pick` `render` `wasm` | 3D geometry & CNC analysis: load CAD formats, measure, pick faces/edges, analyze billet/DFM/turning, render. |
| `crates/print` `fit` `compare` `project` `link` `stage-*` | Sliced prints & NC G-code analysis, fits, 3D diffs, project folders, links, and staged renderers. |
| `crates/service` `tools` `mcp` `cli` `ffi` | Unified engine requests, 62-tool MCP server (`bomcad mcp`), CLI (`bomcad`), and native Swift/macOS FFI bridge. |
| `crates/platform-db` `auth` `master` `cad-bridge` `integrations` | Database-per-tenant SQLite WAL (`workspace.sqlite`), fail-closed sessions & `bct_`/`bca_` tokens, 21-entity `MasterStore`, CAD/CNC bridge, QuickBooks/SAP migrations, and encrypted credential vault. |
| `crates/erp-core` `ledger` `finance` `books` `procure` `ops` `mrp` `quality` | Append-only event store, FIFO/remnant `MATDOC` stock ledger, Universal Journal & consolidation, dual-basis Cash & Accrual Books (Schedule F/C/1120-S, bank recon, 1099s), procurement, Shop Floor job costing, multi-plant MRP II (`MD04`/`MD07`/APS), and fail-closed Quality/CoC/AS9102 FAI. |
| `crates/compliance` `compliance-global` `docs-pdf` | 7-country statutory compliance (US, DE, MX, FR, IT, BR, IN) and pure-Rust PDF 1.7 / hybrid PDF/A-3b document generator (invoices, quotes, checks, POs, travelers, CoCs, FAI packets). |
| `crates/ecm` `configurator` `eto` `sales` `field` `sap-bridge` | 3D ECO blast radius, `bomcad-fit` 3D Variant CPQ & qty-break matrices, ETO WBS/Q-stock/EVM, multi-plant ATP/CTP, serialized field twins, and read-only SAP HANA SQL sandbox + S/4HANA & B1 shadow audits. |
| `crates/wms` `mes` `maintenance` `wire` `copilots` | Warehouse Management, 3D Shop-Floor MES, Plant Maintenance bridged to APS, EDI X12 / SAP IDoc / S/4 OData v4 wire adapters, deterministic `ProposalBus` approval inbox, and isolated read-only analyzers. |
| `crates/volttrack-sim` `crates/server` | 3-plant US/DE/MX FY2026 digital twin generator and `bomcad serve` Axum `/api/v2/*` HTTP + SSE + OData v4 server. |
| `contracts/` | Frozen OpenAPI 3.1.0 (`openapi_v2.yaml`), canonical event catalog (`events_v2.json`), and error envelope (`error_envelope.json`). |
| `web/app` `web/viewer` `web/remote` `web/mcp-app` | Unified offline-first web workbench (`web/app/`), embeddable `<bomcad-viewer>`, E2EE paired remote PWA, and embedded MCP App 3D viewer. |
| `app/` | Native macOS app (`Bomcad.app`) uniting Engineering (Metal 3D), Operations, and Books. |
| `desktop/tauri/` | Cross-platform Tauri v2 desktop app for Windows, Linux, and macOS. |
| `mobile/ios/` `mobile/android/` | Native SwiftUI iOS/iPadOS app and Capacitor v6 Android offline PWA shell with barcode/QR scanning and receipt photo capture. |
| `plugin/` | First-party agent plugin and skills (`bomcad-3d`, `bomcad-books`, `bomcad-ops`) for Claude Code, Codex, Antigravity, and OpenCode. |
| `crates/remote` `relay/` | End-to-end encrypted paired remote server and blind coordinator relay (`relay.bomcad.com`). |
| `step/` | STEP reader powered by OpenCascade (`occt-import-js`). |
| `examples/` | The `pump-mount` sample project, test scenes, and bounded reference worker examples. |
| `docs/` | `bomcad.com` site sources and architecture specifications (`docs/architecture/`). `python3 scripts/build-site.py` builds its reference pages. |

## Reference

[Links](crates/link/LINKS.md) · [Picks](crates/pick/GRAMMAR.md) ·
[Projects](crates/project/PROJECT.md) · [Agent tools (62 MCP tools)](crates/tools/TOOLS.md) ·
[Commands](crates/cli/COMMANDS.md) · [File formats](crates/io/FORMATS.md) ·
[Fit](crates/fit/FIT.md) · [Print](crates/print/PRINT.md) · [Agent plugin](plugin/README.md)

Platform & Architecture Contracts:
[v2 Platform Contracts](contracts/README.md) ·
[SAP to BOMCAD](docs/architecture/SAP-TO-BOMCAD.md) ·
[ERP Crate Contracts](docs/architecture/ERP-CONTRACTS.md) ·
[Server & Workspace API Contract](docs/architecture/SERVER-API-CONTRACT.md)

Rendered reference pages: [bomcad.com/reference](https://bomcad.com/reference/).

## Licence

MIT ([`LICENSE`](LICENSE)). Third-party components shipped with Bomcad, including `occt-import-js`
and OpenCascade under the LGPL 2.1, are listed in [`THIRD-PARTY.md`](THIRD-PARTY.md).

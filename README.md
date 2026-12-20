# Bomcad

[Bomcad](https://bomcad.com) is open-source software for designing, building and getting paid. Start with the job in front of you.

- [Write an electrical estimate](https://bomcad.com/quoting-software/) or [make an invoice](https://bomcad.com/invoice-maker/). The customer PDF opens again to revise, and a link or QR code shares it. Bring the same job into your workspace when you need it there.
- [Open and measure a STEP file](https://bomcad.com/step-viewer/) on your device.
- [Design a mounting plate](https://bomcad.com/mounting-plate/). Download the DXF to cut it and keep the drawing to edit it again.

These tools open in your browser without an account. For your stock, books, crew schedules and other shared records, open the job in your company workspace. Use the [free desktop app](https://bomcad.com/#get), [run a team server](https://bomcad.com/reference/team-server/), or [ask about managed hosting](https://bomcad.com/#hosting).

## Studios

| Studio | What you can do |
| --- | --- |
| **[BOM](https://bomcad.com/bom/)** | Count inventory, plan purchases and builds, cost an assembly or study the impact of a change. |
| **[CAD](https://bomcad.com/cad/)** | Open a model, measure a clearance, inspect drawings and review a CNC program. |
| **[Shop](https://bomcad.com/shop/)** | Run today’s bench across concurrent operations, release transfer batches, log downtime reasons and track live OEE and job margin. |
| **[Books](https://bomcad.com/books/)** | Double-entry Cash & Accrual GL, multi-currency AP/AR & FX revaluation, concurrent **Counter Sale** till (`Role::Cashier`, split cash/card/store-credit tender, last-item reservations, receipt PDFs, partial returns), checks and bills, bank CSV/OFX reconciliation, US sales tax, payroll register import (Form 941 & Form 943/H-2A), 1099-NEC/MISC IRIS, MACRS/§179 fixed assets, CPA collaboration (`Role::Auditor`/`Role::Accountant`, Schedule F/C/1120-S `.zip` packages, round-trip adjusting entries), and QuickBooks/PcMars import + `.IIF` export. |
| **[Tickets](https://bomcad.com/tickets/)** | Dispatch crews, track a software release, review a capital request or follow a support ticket through delivery. |
| **[Sales](https://bomcad.com/sales/)** | Price a quote, accept an order, check availability, split a delivery and follow it through shipment. |

Explore a [sample company](https://bomcad.com/samples/) to try a stock lookup, a software release or a sales order before bringing your own records.

![Bomcad showing the pump mount in the Mac app](docs/images/hero-3d-1600.webp)

[See the fit](docs/images/fit-1600.webp) · [Inspect a print](docs/images/print-1600.webp) · [Plan a build](docs/images/materials-1600.webp) · [Mac interface](app/DESIGN.md)

## 60-Second Quick Start

Install the `bomcad` binary and start a local workspace:

```sh
cargo install --path crates/cli
bomcad serve --workspace ./my-workspace
```

`bomcad serve` binds on `127.0.0.1:3480` and prints a clickable local sign-in URL (`http://127.0.0.1:3480/?loopback_token=...`). Opening that URL signs you in via an `HttpOnly` session cookie and launches the guided **Welcome & Setup** flow:

- Load any of 5 live **sample companies** in one click: **Hardware D2C**, **Orchard/Farm**, **CNC Job Shop**, **Field Service**, or **Multi-Plant Mfg**.
- Or create your own company immediately and import **QuickBooks** (`.IIF` / CSV / QBO JSON), a local **CAD project folder**, or a read-only **SAP HANA** sandbox snapshot.

Every company tenant lives in its own isolated open-file SQLite WAL database (`<workspace>/.bomcad/tenants/<slug>/workspace.sqlite`). Zero financial or PII data is ever written into tracked CAD Git repositories.

## Verify & Audit (5-Minute Evaluation)

Bomcad's core accounting, inventory, reservation, settlement, period-lock, shop-floor, and payroll/sales-tax invariants live in a zero-dependency Rust kernel ([`crates/erp-kernel`](crates/erp-kernel/src/lib.rs)) verified under `verus --no-cheating` (249 verification conditions) alongside 6 Lean 4 models (87 theorems), migration-v5 SHA-256 hash-chained SQLite event logs, fail-closed backup verification, and 9 randomized `proptest` fuzzers. Read [`proofs/TRUST.md`](proofs/TRUST.md) for the full guarantee matrix and explicit out-of-scope limits, or run the checks directly:

```sh
# Print the binary's machine-readable trust-boundary manifest
bomcad verify --manifest

# Run formal Verus + Lean 4 proofs and anti-theater production wiring audit (~7s)
python3 scripts/verify_kernel.py

# Dry-run or commit a QuickBooks Desktop (.IIF) import, then run 7-check live verification
bomcad migrate quickbooks ./company.iif --tenant acme --root ./workspace --commit
bomcad verify ./workspace/.bomcad/tenants/acme/workspace.sqlite --json

# Import a bank CSV/OFX statement, export a CPA ZIP package, import CPA adjustments, or export portable QuickBooks IIF
bomcad books import-bank ./statement.csv --tenant acme --root ./workspace
bomcad books export-cpa ./cpa-2026.zip --tenant acme --root ./workspace --from 2026-01-01 --to 2026-12-31
bomcad books import-cpa-adjustments ./adjustments.csv --tenant acme --root ./workspace
bomcad books export-iif ./export.iif --tenant acme --root ./workspace
```

### Try the 3D CAD sample

In **Bomcad for Mac**, choose **File → Open the Sample** — or run the CLI directly against [`examples/pump-mount`](examples/pump-mount), which includes the assembly, priced parts catalog, sliced bracket, eight automated checks, and a one-page assembly guide:

```sh
bomcad project examples/pump-mount
bomcad --root examples/pump-mount checks
bomcad -s examples/pump-mount/cad/pump-mount.mesh gap pump cover
```

A [CAD project](crates/project/PROJECT.md) can start as any folder of models, prints, and PDFs. Add a `parts.json` catalog and a `bomcad.toml` to describe assemblies, fits, and costs; [Links](crates/link/LINKS.md) let you and your agent open the exact same view. Reading STEP files from the CLI uses Node and [`step/`](step) ([how it is found](crates/io/FORMATS.md#step-step-stp)).

## Work with an AI assistant

Share a screenshot or a supplier's PDF with your assistant, or [connect it to Bomcad](plugin/README.md)
to work from your records. Ask which orders need a part, then ask for a draft purchase order.
Follow the link to **Pending Review** to check the order and decide whether to approve it.

See [assistant tools](crates/tools/TOOLS.md) for what an assistant can read and draft.

To rebuild the embedded 3D panel, run `(cd web/mcp-app && npm ci && npm run build)` before
compiling Bomcad. Set `BOMCAD_VIEWER_HTML` to a local HTML file to try changes without recompiling.

## Clients & Platforms

### Web Workbench (`web/app/`)

Served automatically by `bomcad serve --workspace <dir>`. Unified offline-first PWA with `IndexedDB` field-mutation queuing, live Server-Sent Events (`/api/tenants/{tenant}/events`), embedded `<bomcad-viewer>` 3D stages, always-on Properties Inspector, and 2×2 display switches (**Comfortable | Dense** × **Light | Dark**).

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

# 3D Variant CPQ and statutory compliance validation
bomcad erp families
bomcad erp configure VT-MCR drum_diameter_mm=600 motor_frame=IEC100 bracket_profile=Standard \
  travel_length_m=60 voltage=400V slip_ring_poles=8 atex_zone=Zone1 --mesh-out reel.mesh
bomcad erp validate-compliance ./volttrack/compliance/mx-cfdi-domestic-2026-001.xml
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
| `crates/service` `tools` `mcp` `cli` `ffi` | Unified engine requests, MCP server (`bomcad mcp`), CLI (`bomcad`), and native Swift/macOS FFI bridge. |
| `crates/platform-db` `auth` `master` `cad-bridge` `integrations` | Database-per-tenant SQLite WAL (`workspace.sqlite`), fail-closed sessions & `bct_`/`bca_` tokens, 21-entity `MasterStore`, CAD/CNC bridge, QuickBooks/SAP migrations, and encrypted credential vault. |
| `crates/erp-kernel` `erp-core` `ledger` `finance` `books` `procure` `ops` `mrp` `quality` | Zero-dependency Verus-verified ERP kernel (`erp-kernel`), append-only event store, FIFO/remnant `MATDOC` stock ledger, Universal Journal & consolidation, dual-basis Cash & Accrual Books (Schedule F/C/1120-S, bank recon, 1099s), procurement, Shop Floor job costing, multi-plant MRP II (`MD04`/`MD07`/APS), and fail-closed Quality/CoC/AS9102 FAI. |
| `crates/compliance` `compliance-global` `docs-pdf` | 7-country statutory compliance (US, DE, MX, FR, IT, BR, IN) and pure-Rust PDF 1.7 / hybrid PDF/A-3b document generator (invoices, quotes, checks, POs, travelers, CoCs, FAI packets). |
| `crates/ecm` `configurator` `eto` `sales` `field` `sap-bridge` | 3D ECO blast radius, `bomcad-fit` 3D Variant CPQ & qty-break matrices, ETO WBS/Q-stock/EVM, multi-plant ATP/CTP, serialized field twins, and read-only SAP HANA SQL sandbox + S/4HANA & B1 shadow audits. |
| `crates/wms` `mes` `maintenance` `wire` `copilots` | Warehouse Management, 3D Shop-Floor MES, Plant Maintenance bridged to APS, EDI X12 / SAP IDoc / S/4 OData v4 wire adapters, deterministic `ProposalBus` approval inbox, and isolated read-only analyzers. |
| `crates/volttrack-sim` `crates/server` | 3-plant US/DE/MX FY2026 digital twin generator and `bomcad serve` Axum `/api/*` HTTP + SSE + OData v4 server. |
| [`proofs/`](proofs/README.md#guarantees-and-boundaries) | Independent Lean 4 models, Verus kernel guarantees, differential fuzzers, and CI verification ([`scripts/verify_kernel.py`](scripts/verify_kernel.py)). |
| `contracts/` | Generated OpenAPI 3.1.0 specification (`openapi.yaml`) and canonical event catalog (`events_v2.json`). |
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
[Projects](crates/project/PROJECT.md) · [Agent tools](crates/tools/TOOLS.md) ·
[Commands](crates/cli/COMMANDS.md) · [File formats](crates/io/FORMATS.md) ·
[Fit](crates/fit/FIT.md) · [Print](crates/print/PRINT.md) · [Agent plugin](plugin/README.md)

Platform & Architecture Contracts:
[Platform Contracts](contracts/README.md) ·
[OpenAPI 3.1.0 Spec](contracts/openapi.yaml) ·
[SAP to BOMCAD](docs/architecture/SAP-TO-BOMCAD.md) ·
[ERP Crate Contracts](docs/architecture/ERP-CONTRACTS.md)

Rendered reference pages: [bomcad.com/reference](https://bomcad.com/reference/).

## Licence

MIT ([`LICENSE`](LICENSE)). Third-party components shipped with Bomcad, including `occt-import-js`
and OpenCascade under the LGPL 2.1, are listed in [`THIRD-PARTY.md`](THIRD-PARTY.md).

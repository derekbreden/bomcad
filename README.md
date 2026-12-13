# Bomcad

**Build your product with your agent.** [Bomcad](https://bomcad.com) unites **Engineering**, **Operations**, and **Books** in one workspace across **Mac, Web (Desktop & Phone), Paired Remote PWA, and iOS/iPadOS**. Choose a part, check how it fits, preview a print, queue verified agent design revisions, and run your materials, manufacturing, and company ledger from the same project folder.

![Bomcad showing the pump mount in the unified Engineering sidebar on Mac](docs/images/hero-3d-1600.webp)

## Try the pump mount

Choose **File → Open the Sample**. The [sample project](examples/pump-mount) includes the assembly,
the priced parts catalog, the sliced bracket, eight checks, and a one-page assembly guide.

- Pick the bracket (`PM-0003`) in **3D**, then switch to **Fit** or **Print** on the same selected part (use **Frame** or `F` to re-center).
- In **Materials**, adjust build quantity to inspect unit pricing (`$52.62`/build) and stock shortages.
- Select a face and choose **Ask your agent…**, or open **Revision Requests…** to queue a bounded local agent proposal (such as thickening the bracket foot from 4 mm to 6 mm via `examples/agents/pump-bracket/`) with real Fit, Bambu Studio Slice, and Cost proof stored strictly inside `.bomcad/revisions.sqlite` (`applies_changes: false`).
- Switch the top-left Area menu cleanly across **Engineering** (5 destinations: Parts, Materials, Checks, Changes, Guides), **Operations** (12 public destinations), and **Books** (5 sections: Review, Money out, Money in, Banking, Builds & close).

[See the fit](docs/images/fit-1600.webp) · [Inspect a print](docs/images/print-1600.webp) · [Plan a build](docs/images/materials-1600.webp) · [Mac interface](app/DESIGN.md)

A [project](crates/project/PROJECT.md) can start as a folder of models, prints and PDFs.
Add a parts catalog and a `bomcad.toml` to describe assemblies and the fits that matter.
[Links](crates/link/LINKS.md) let you and your agent open the same view.

## Build the Mac app

Apple silicon, macOS 26, Xcode, [XcodeGen](https://github.com/yonaskolb/XcodeGen), Rust and Node.

```sh
(cd step && npm ci)              # the STEP reader the app ships
scripts/build-app.sh --release   # prints the path of Bomcad.app
open app/build/DerivedData/Build/Products/Release/Bomcad.app
```

## Install the command

```sh
cargo install --path crates/cli
bomcad project examples/pump-mount
bomcad --root examples/pump-mount checks
bomcad -s examples/pump-mount/cad/pump-mount.mesh gap pump cover
```

Reading STEP from the command needs Node and [`step/`](step) ([how it is found](crates/io/FORMATS.md#step-step-stp)).

## Connect an agent

In the app, open **Settings › Agents** and turn on **Let agents connect**. It shows the line to
paste into Claude Code, Codex, Antigravity, OpenCode, VS Code, Cursor or Claude Desktop. The
connection listens only on 127.0.0.1, only while switched on, and only answers requests that
carry its token.

Without the app, run the command as the agent app's MCP server over stdio:

```sh
claude mcp add bomcad -- bomcad mcp
```

### First-party plugin (Antigravity, Codex & Claude Code)

Install the [agent plugin](plugin/README.md) to open `.mesh`, `.glb` and `.stl` files directly in 3D tabs, let your agent update a live `Bomcad 3D` side panel, and attach picked faces straight to your prompt. In Claude Code the same plugin connects Bomcad's tools and its `bomcad-3d` skill, and answers with text, PNG pictures and links into Bomcad for Mac:

```sh
cargo install --path crates/cli

# Codex (directly from GitHub)
codex plugin marketplace add derekbreden/bomcad
codex plugin add bomcad@bomcad-local

# Antigravity (from this checkout)
agy plugin install ./plugin

# Claude Code (directly from GitHub)
claude plugin marketplace add derekbreden/bomcad
claude plugin install bomcad@bomcad-local
```

## Phone and tablet remote access

Open **Settings › Remote**, turn on **Allow remote access**, and choose **Pair New Device…** to generate a one-time QR code and link. Scan it on a phone or tablet to open `bomcad.com/remote` and add it to your Home Screen as a PWA.

- Everything — the remote UI, `<bomcad-viewer>`, models, thumbnails, print/fit renders, and guides — is served straight from your Mac and encrypted end-to-end (`P-256 ECDH` + `AES-256-GCM`).
- `bomcad.com` only coordinates the connection; the pairing secret stays in the URL `#` fragment, is shown once during creation, burns on first scan, and each paired device can be revoked individually at any time.

## On your project's own site

[`web/viewer`](web/viewer) is `<bomcad-viewer>`, an element that shows a scene in a web page.
Its pick mode writes the same pick text the app copies, so a visitor can point at a part and
hand it to an agent. Copy the folder (not `tests/`, `demo.html` or the README) beside a scene file:

```html
<script type="module" src="/viewer/bomcad-viewer.js"></script>
<bomcad-viewer src="/scenes/pump-mount.mesh"></bomcad-viewer>
```

It runs on [bomcad.com](https://bomcad.com/#site); [its reference](web/viewer/README.md).

## From folder to global ERP (Horizon 4)

The same project folder scales from a solo bench to a multi-plant enterprise without splitting CAD from operations. Engineering masters stay in Git while operational events flow through one append-only `EventStore` — conflict-free sharded JSONL + SQLite WAL index at Tier 1 (`JsonlSqliteStore`, verified via read-only multi-year hardware ledger reconciliation: 0 discrepancies, `$0.00` spend delta, plus a 25-unit batch build plan), graduating via one command (`bomcad erp graduate`) to an ACID SQLite WAL or Postgres server at Tiers 2–4.

### Unified 3-Area Workbench & Live Server (`bomcad serve`)

```sh
bomcad serve --workspace <dir> --port 3480
```

Serves the zero-build unified 3-Area **Browser Workbench** (`web/erp/`) across **Engineering** (5 views: Parts, Materials, Checks, Changes, Guides + shared Revision Requests drawer), **Operations** (12 public views: Overview, Approvals, Configurator, Engineering changes, Planning, Inventory, Shop floor, Warehouse, Sales & availability, Field service, Journal, Compliance), and **Books** (5 owner-facing sections: Review, Money out, Money in, Banking, Builds & close) on desktop and 390px phone screens. Includes embedded `<bomcad-viewer>` 3D stages, live Server-Sent Events (`/api/stream`), header-enforced RBAC (`X-Bomcad-Role`), mounted S/4HANA OData v4 endpoints (`/sap/opu/odata4/bomcad/*`), fail-closed `/api/engineering/revisions` + `bomcad-revisions` CLI, and live Rust engines for Stock Ledger (`MATDOC`), Universal Journal (`ACDOCA`), time-phased `MD04` MRP + what-if branching, 3D Variant Configurator, ETO/ECO blast radius, multi-plant ATP/CTP, Dual-SAP S/4 + B1 shadow audits, 7-country statutory compliance + 6 pure-Rust printable PDF / hybrid PDF/A-3b templates, 3D field digital twins, touch-safe 3D shop-floor kiosk, WMS + Plant Maintenance, EDI X12 / SAP IDoc wire adapters, and Agentic Copilots with an event-sourced Human Approval Queue. Open the same workspace natively in **Bomcad for Mac**, over the end-to-end encrypted **Paired Remote PWA**, or in the native **iOS/iPadOS** companion (`mobile/ios/`).

### Run the 3-plant VoltTrack FY2026 digital twin

```sh
cargo run -p bomcad-volttrack-sim -- --out ./volttrack
bomcad serve --workspace ./volttrack
```

Generates a complete, reconciled 12-month enterprise workspace spanning three legal entities — `US01` (Omaha, S/4HANA, USD), `DE01` (Weil am Rhein, S/4HANA, EUR), and `MX01` (Monterrey, SAP Business One, MXN) — with 650 events, 12/12 closed periods, 7 watertight `.mesh` assemblies, `0.00` trial-balance / balance-sheet / stock-GL / USD group-consolidation variance (`$5,132,108.43` assets == L+E) across 9 automatic intercompany eliminations, **17/17** offline `xmllint` + OpenSSL + JSON Schema statutory validations across **7 countries** (US sales tax, DE XRechnung 3.0 / Peppol BIS 3.0 / GoBD, MX SAT CFDI 4.0 + Pagos 2.0 + Cancellation, FR Factur-X 1.07 CII + 18-col DGFiP FEC, IT FatturaPA v1.2.2, BR SEFAZ NF-e 4.00, IN NIC GST e-Invoice v1.1), 6 real printable PDF / hybrid PDF/A-3b documents, 8 EDI X12 & SAP IDoc wire payloads, 14 WMS bins, 3 3D MES stations, 3 PM assets, 26 SAP S/4+B1 anomalies across all 6 failure categories, live `bomcad-fit` CPQ clash blocking, 3D ECO blast radius, ETO port-crane EVM, and 12.5-year 3D spare-part resolution.

### `bomcad erp` commands & `erp_*` MCP agent tools

Every Horizon 4 workflow is scriptable from the CLI and exposed over MCP (`bomcad mcp`):

```sh
bomcad erp families                                            # list configurable 3D product families (e.g. VT-MCR)
bomcad erp configure VT-MCR drum_diameter_mm=600 motor_frame=IEC100 bracket_profile=Standard \
  travel_length_m=60 voltage=400V slip_ring_poles=8 atex_zone=Zone1 --mesh-out reel.mesh
bomcad erp reconcile-hsm /path/to/hardware-ledger              # read-only Tier 1 ledger reconciliation
bomcad erp validate-compliance ./volttrack/compliance/mx-cfdi-domestic-2026-001.xml
bomcad erp graduate ./solo-project --out ./factory/server.sqlite
bomcad-revisions pending --project /path/to/project --part PM-0003
```

Connected agents receive ten ERP operator & copilot tools alongside the geometry tools: six read-only tools (`erp_overview`, `erp_configure`, `erp_what_if`, `erp_atp`, `erp_pick_spare`, `erp_reconcile_hsm`) plus four human-gated Agentic Copilot tools (`erp_copilot_shortage`, `erp_copilot_invoice_match`, `erp_copilot_sap_repair`, `erp_approval_queue`) ([agent tools reference](crates/tools/TOOLS.md)).

## Layout

| Path | What |
| --- | --- |
| `crates/scene` `io` `query` `manifold` `pick` `render` `wasm` | Geometry: read files, measure, name what was pointed at, draw. |
| `crates/print` `fit` `compare` `project` `link` `stage-*` | Sliced prints, fits, 3D diffs, project folders, links and staged renderers. |
| `crates/service` `tools` `mcp` `cli` `ffi` | One set of requests, answered to agents (MCP, command line) and to the app. |
| `crates/erp-core` `ledger` `finance` `procure` `ops` `mrp` `quality` | Horizon 1 ERP spine: event stores (`JsonlSqliteStore`, `SqliteWalServerStore`, Postgres spec), `MATDOC` stock ledger, Universal Journal & IAS 21 consolidation, procurement/3-way match, shop floor, sub-100 ms `MD04` MRP + APS, and unified digital+physical QM/NCR/CAPA. |
| `crates/compliance` `compliance-global` `docs-pdf` | 7-country official-schema statutory compliance (US, DE, MX + Pagos/Cancel, FR Factur-X/FEC, IT FatturaPA, BR NF-e 4.00, IN GST e-Invoice) and pure-Rust PDF 1.7 / hybrid PDF/A-3b document engine (PO, packing slip, commercial invoice, CoC, hybrid Factur-X, QR traveler). |
| `crates/ecm` `configurator` `eto` `sales` `field` `sap-bridge` | Horizon 2–4 differentiators: 3D ECO blast radius, `bomcad-fit` 3D Variant CPQ, ETO WBS/Q-stock/EVM, multi-plant ATP/CTP, 20-year as-built 3D field digital twins, and SAP S/4HANA + Business One shadow-diff federation. |
| `crates/wms` `mes` `maintenance` `wire` `copilots` | Warehouse Management (directed putaway, waves, SSCC-18, barcode), 3D Shop-Floor MES kiosk, Plant Maintenance bridged to APS, ANSI EDI X12 / SAP IDoc / S/4 OData v4 wire adapters, and 3 RBAC human-gated Agentic ERP Copilots. |
| `crates/volttrack-sim` `crates/server` `web/erp` | 3-plant US/DE/MX FY2026 digital twin generator, `bomcad serve` Axum HTTP + SSE + OData v4 + RBAC + Revisions server (`bomcad-revisions`), and the zero-build unified 3-Area Browser Workbench. |
| `app/` | Native macOS app (`Bomcad.app`) uniting Engineering (Metal 3D), Operations (12 views), Books (5 sections), and live Revision Requests sheets. |
| `mobile/ios/` | Native SwiftUI iOS & iPadOS companion (`BomcadMobileCore` + `BomcadMobile`) with capability-gated 3-Area navigation, Books sync, and Revision Requests. |
| `web/viewer` | A web component that shows a scene in a page (`Frame` camera button, `Pick` text parity). |
| `web/mcp-app` `plugin/` | The first-party plugin: the MCP App 3D file viewer and side panel for Antigravity and Codex, and the tools and skill for Claude Code. |
| `crates/remote` `web/remote` `relay/` | End-to-end encrypted Paired Remote PWA: laptop asset server, mobile/desktop PWA bundle (including paired Operations, Books, and Revisions), and blind coordinator relay (`relay.bomcad.com`). |
| `step/` | Reads STEP files through OpenCascade. |
| `examples/` | The pump-mount sample, test scenes, and bounded pure-Python reference agent worker (`examples/agents/pump-bracket/`). |
| `docs/` | bomcad.com and architecture specs (`docs/architecture/`). `python3 scripts/build-site.py` builds its reference pages and copies the viewer into `docs/viewer/`. |

## Reference

[Links](crates/link/LINKS.md) · [Picks](crates/pick/GRAMMAR.md) ·
[Projects](crates/project/PROJECT.md) · [Agent tools](crates/tools/TOOLS.md) ·
[Commands](crates/cli/COMMANDS.md) · [File formats](crates/io/FORMATS.md) ·
[Fit](crates/fit/FIT.md) · [Print](crates/print/PRINT.md) · [Agent plugin](plugin/README.md)

Architecture & Horizon 4 ERP:
[SAP to BOMCAD](docs/architecture/SAP-TO-BOMCAD.md) ·
[ERP Crate Contracts](docs/architecture/ERP-CONTRACTS.md) ·
[Server & Workspace API Contract](docs/architecture/SERVER-API-CONTRACT.md)

The same reference pages, rendered: [bomcad.com/reference](https://bomcad.com/reference/).

## Licence

MIT ([`LICENSE`](LICENSE)). Other people's work shipped with bomcad, including occt-import-js
and OpenCascade under the LGPL 2.1, is listed in [`THIRD-PARTY.md`](THIRD-PARTY.md).

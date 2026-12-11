# BOMCAD

Native macOS desktop app, pure-Rust 3D CAD/BOM engine, CLI, Finder Quick Look extensions, and local MCP server for hardware engineering projects.

[Website](https://bomcad.com) · [Support](https://bomcad.com/support/) · [Privacy Policy](https://bomcad.com/privacy/) · [MIT License](LICENSE)

![BOMCAD Parts 3D workspace showing a 737-solid assembly in Metal with the part inspector](docs/assets/screens/hsm-01-parts-3d.jpg)

BOMCAD inspects 3D CAD assemblies, 3D print toolpaths, mechanical clearances, engineering drawings, assembly guides, before/after changes, BOM unit costs, inventory stock, and multi-unit production forecasts directly from local files on disk—with no cloud account, database server, or telemetry.

---

## The Six Places

Every BOMCAD window is organized into six places in the left navigation rail:

| Place | Purpose |
| :--- | :--- |
| **Parts** | Browse every assembly, printed plate, made-to-order part, off-the-shelf component, and tool in the project. Open multiple tabs for 3D Metal inspection (solid/edge picking, section planes, blueprint X-ray, rulers, ViewCube, PNG export), layer-by-layer Print toolpath playback, Fit inspection (`Seated` / `Apart`), and linked engineering drawings alongside the Stock, Cost, and Where-Used inspector. |
| **Changes** | Review before/after engineering change entries (`changes/<id>/entry.md`) with visual comparison pairs, callout marks, commit references, and links back to affected 3D models. |
| **Guides** | Read assembly instructions and engineering drawings discovered from project PDFs (with optional `.pdf.json` metadata sidecars and cover previews). |
| **Cost** | Inspect rolled-up BOM parts cost, attended labor, machine/print time, capital investment recovery, finish variants, and the interactive Unit 1 → N production cash & shortage forecast. |
| **Build** | Answer "What can we build?" with live shelf coverage, sub-assemblies to make, resource shortages, and atomic stock event recording (`receipt`, `count`, `completion`) to `stock.json`. |
| **Your Agent** | Toggle the embedded loopback MCP server (`127.0.0.1:48271/mcp`) so local AI coding and CAD agents can query 3D geometry, render offscreen views, run engineering verification checks, inspect costs/stock, and open live tabs inside the running app. |

### Screenshots

<table>
  <tr>
    <td>
      <img src="docs/assets/screens/hsm-02-parts-print.jpg" alt="BOMCAD 3D Print toolpath playback with layer scrubber and Bambu Studio handoff" />
      <br />
      <strong>Print Toolpath Playback</strong> — Layer-by-layer Metal toolpath replay (1,090 layers, 989.1 g PET-GF) with speed/feature filters and one-click slicer handoff.
    </td>
    <td>
      <img src="docs/assets/screens/sample-03-parts-fit.jpg" alt="BOMCAD Fit inspection on Bench Valve Module sample product" />
      <br />
      <strong>Clearance &amp; Fit Inspection (Sample Product)</strong> — Live 3D gap measurement (<code>+0.220 mm</code> vs <code>0.25 mm</code> sliding target) with Seated/Apart toggle on <code>BVM-0001</code>.
    </td>
  </tr>
</table>

![BOMCAD Cost dashboard and Unit 1 to Unit 10 production forecast](docs/assets/screens/hsm-06-cost.jpg)
*Cost dashboard — Parts, labor, unit build cost, print/turn time, and interactive Unit 1 → 10 inventory and purchase cash forecast.*

---

## Built-in Sample Product, Quick Look & Slicer Integration

- **Built-in Sample Product (`Bench Valve Module — BVM-0001`)**: Ships inside the binary so you can test every feature without an external repo. Includes 14 numbered materials, a multi-solid 3D assembly, 2 sliced print plates, 3 clearance fits, a 4-page assembly guide PDF, an engineering drawing PDF, before/after change entries, BOM/labor/machine/investment ledgers, and stock/forecast data. Open it from the app or pass `--sample` to `bomcad`.
- **Finder Quick Look Extensions**: `BOMCAD.app` embeds two sandboxed macOS Quick Look extensions (`Contents/PlugIns/`):
  - `BOMCADThumbnail.appex` — renders studio PBR icons in Finder for `.step.mesh`, `.mesh`, `.3mf`, `.gcode.3mf`, `.stl`, `.glb`, `.obj`, `.step`, and `.stp`.
  - `BOMCADPreview.appex` — renders a 1024×768 Spacebar Quick Look studio preview with a file metadata banner, powered offline by `libbomcad_ffi.a` (`bomcad_quicklook_png`).
- **Bambu Studio & Slicer Integration**: Click **Print** on any plate or printable part to open its `.3mf`, `.gcode.3mf`, or `.stl` directly in **Bambu Studio** (`/Applications/BambuStudio.app`), automatically falling back to **OrcaSlicer** (`/Applications/OrcaSlicer.app`) or the system default handler. BOMCAD also parses Bambu Studio / OrcaSlicer `.gcode.3mf` and `.gcode` files natively for 3D toolpath replay.

---

## Architecture

BOMCAD separates all geometry, parsing, rendering, planning, and MCP protocol logic into a 7-crate pure-Rust workspace (Rust 2024 edition). The macOS desktop app and Finder Quick Look extensions link statically against `libbomcad_ffi.a` via a thin C ABI (`crates/bomcad-ffi/include/bomcad_ffi.h`), while the standalone `bomcad` CLI links the same crates directly for headless and Linux/macOS automation.

```text
+------------------------------------------------------------------------------+
|  macOS Desktop & Finder (Swift 6 / SwiftUI / Metal / macOS 15.0+ arm64)      |
|                                                                              |
|   +--------------------------+  +--------------------+  +-----------------+  |
|   |        BOMCAD.app        |  | BOMCADThumbnail    |  | BOMCADPreview   |  |
|   |  Six Places · Metal 3D   |  |     (.appex)       |  |    (.appex)     |  |
|   |  Print Replay · PDFKit   |  | Finder Thumbnails  |  | Spacebar Preview|  |
|   +------------+-------------+  +---------+----------+  +--------+--------+  |
|                |                          |                      |           |
+----------------+--------------------------+----------------------+-----------+
                 |        C-FFI (crates/bomcad-ffi/include/bomcad_ffi.h)       |
                 v                                                             |
+------------------------------------+      +----------------------------------+
|            bomcad-ffi              |      |            bomcad-cli            |
|  staticlib (libbomcad_ffi.a)       |      |  Standalone `bomcad` binary      |
|  JSON queries · Zero-copy GPU bufs |      |  Spatial · Render · Cost · MCP   |
+-----------------+------------------+      +----------------+-----------------+
                  |                                          |
                  +--------------------+---------------------+
                                       v
+------------------------------------------------------------------------------+
|  Core Rust Workspace (crates/, Rust edition 2024, zero native C deps)        |
|                                                                              |
|  +------------------------------------------------------------------------+  |
|  | bomcad-mcp                                                             |  |
|  | Streamable HTTP (127.0.0.1) & stdio JSON-RPC 2.0 · 15 tools · UI hooks |  |
|  +-----------------------------------+------------------------------------+  |
|                                      v                                       |
|  +------------------------------------------------------------------------+  |
|  | bomcad-project                                                         |  |
|  | ProjectSession · materials.json & zero-config discovery · BOM/labor/   |  |
|  | machine/investment cost · stock ledger & lot forecast · changes ·      |  |
|  | guides · fits · fuzzy search · checks · built-in BVM-0001 sample       |  |
|  +------------------+---------------------+------------------+------------+  |
|                     v                     v                  v               |
|  +------------------------+  +---------------------+  +-------------------+  |
|  | bomcad-mesh            |  | bomcad-print        |  | bomcad-render     |  |
|  | STEP/STL/OBJ/glTF/3MF/ |  | .gcode.3mf & .gcode |  | Pure-Rust CPU PBR |  |
|  | .step.mesh/.step.npz   |  | toolpath parser ·   |  | rasterizer · X-ray|  |
|  | Crease edges · BVH     |  | binary replay ·     |  | sections · fits · |  |
|  | where/gap/overlap/ray  |  | plate discovery     |  | PNG export        |  |
|  +------------------------+  +---------------------+  +-------------------+  |
+------------------------------------------------------------------------------+
```

---

## Building & Testing

### Prerequisites

- **Rust workspace & CLI (macOS or Linux)**: Rust toolchain supporting edition 2024 (`rustc` 1.85+ via `rustup`).
- **macOS Desktop App**: macOS 15.0+ (Apple Silicon), Xcode 16+, and [XcodeGen](https://github.com/yonaskolb/XcodeGen) (`brew install xcodegen`).

### Rust Tests & CLI

```bash
# Run unit and integration tests across all 7 crates
cargo test --workspace

# Build the standalone `bomcad` CLI binary -> target/release/bomcad
cargo build --release -p bomcad-cli

# Smoke test against the built-in Bench Valve Module sample product
./target/release/bomcad --sample overview
```

### macOS App & Quick Look Extensions

```bash
# Release build (builds libbomcad_ffi.a + bomcad CLI, runs xcodegen, builds BOMCAD.app)
./scripts/build_app.sh

# Ad-hoc signed build (no Apple Developer certificate required)
./scripts/build_app.sh --adhoc

# Other options
./scripts/build_app.sh --debug                 # Xcode Debug configuration
./scripts/build_app.sh --skip-rust             # Reuse existing target/release/libbomcad_ffi.a
./scripts/build_app.sh --appstore-entitlements # Use App Store entitlements
```

Build outputs:
- App bundle: `app/DerivedData/Build/Products/Release/BOMCAD.app`
- Quick Look extensions: `BOMCAD.app/Contents/PlugIns/BOMCADThumbnail.appex` and `BOMCADPreview.appex`
- CLI binary: `target/release/bomcad`

---

## CLI Reference (`bomcad`)

Global flags accepted by every subcommand:
- `--project <PATH>` — Open a local hardware project folder (defaults to current working directory if it contains project files, otherwise falls back to the built-in sample product).
- `--sample` — Always open the built-in `Bench Valve Module (BVM-0001)` sample product.
- `--json` — Emit machine-readable JSON output.

| Subcommand | Description |
| :--- | :--- |
| `bomcad overview` | Print project metadata, discovered 3D models, catalog counts, and check summary. |
| `bomcad parts [--query Q] [--kind K] [--acquisition A] [--solids] [--model M]` | List BOM materials and optionally 3D solid meshes with triangle/vertex counts. |
| `bomcad where <SOLID> [--model M]` | Inspect world AABB bounds, dimensions, triangle/face count, volume, and surface area. |
| `bomcad gap <SOLID_A> <SOLID_B> [--model M]` | Measure exact minimum triangle-to-triangle clearance and closest points in mm. |
| `bomcad overlap <SOLID_A> <SOLID_B> [--model M]` | Check 3D interference, intersecting triangle pairs, and estimated penetration depth. |
| `bomcad ray <OX> <OY> <OZ> <DX> <DY> <DZ> [--model M] [--hide S]` | Cast a pick ray in world millimeters and return hit solid, normal, and face index. |
| `bomcad section [--axis x\|y\|z] [--offset MM] [--normal nx,ny,nz] [--model M]` | Slice a 3D cross-section plane and list cut solids and 2D contour bounds. |
| `bomcad render --out FILE.png [--width W] [--height H] [--xray] [--ortho] [--section-axis A] [--only S] [--hide S] [--highlight S]` | Render a headless CPU PBR / X-ray / section PNG image without a GPU. |
| `bomcad fit <SOLID_A> <SOLID_B> [--motion static\|sliding\|press] [--model M]` | Compute a live 3D clearance/interference fit against motion allowances. |
| `bomcad cost [--finish F] [--horizon N]` | Compute BOM parts, labor, machine time, investment recovery, and Unit 1..N forecast. |
| `bomcad build [MATERIAL_ID] [--qty N] [--finish F]` | Compute buildable capacity, required sub-assemblies/materials, and stock shortages. |
| `bomcad plates` | List discovered 3D print plates, layer counts, filament usage, and print times. |
| `bomcad check [--finish F] [--strict]` | Run engineering checks across BOM, stock, fits, plates, and guides (`--strict` exits 1 on failure). |
| `bomcad search <QUERY> [--category C] [--limit N]` | Unified fuzzy search across parts, placements, plates, guides, drawings, fits, and changes. |
| `bomcad mcp (--stdio \| --http [--port 48271])` | Host the BOMCAD MCP server over stdin/stdout or loopback HTTP (`127.0.0.1`). |

Examples:

```bash
bomcad --sample fit manifold-block valve-spool --motion sliding
bomcad --sample render --out /tmp/bvm-xray.png --xray --width 1280 --height 960
bomcad --project /path/to/my-hardware --json check --strict
```

---

## Connecting AI Agents (MCP)

BOMCAD includes an embedded pure-Rust Model Context Protocol (MCP) server supporting protocol revisions `2024-11-05`, `2025-03-26`, `2025-11-25`, and `2026-07-28`.

1. Enable **Local Agent Server (MCP)** in the **Your Agent** place (listens on `http://127.0.0.1:48271/mcp`), or run headlessly with `bomcad --project /path/to/project mcp --http --port 48271` (or `--stdio`).
2. Connect your client with one command:

**Claude Code**
```bash
claude mcp add --transport http --scope user bomcad http://127.0.0.1:48271/mcp
```

**Antigravity**
```bash
agy mcp add --type http bomcad http://127.0.0.1:48271/mcp
```

**Codex**
```bash
codex mcp add bomcad --url http://127.0.0.1:48271/mcp
```

**OpenCode**
```bash
opencode mcp add bomcad --url http://127.0.0.1:48271/mcp
```

**VS Code**
```bash
code --add-mcp '{"name":"bomcad","type":"http","url":"http://127.0.0.1:48271/mcp"}'
```

**Cursor** (`~/.cursor/mcp.json`)
```json
{
  "mcpServers": {
    "bomcad": {
      "url": "http://127.0.0.1:48271/mcp"
    }
  }
}
```

### Exposed MCP Tools (15)

| Category | Tools |
| :--- | :--- |
| **Project & Catalog** | `bomcad_project_overview`, `bomcad_search`, `bomcad_list_parts`, `bomcad_material_info` |
| **3D Geometry** | `bomcad_where`, `bomcad_gap`, `bomcad_overlap`, `bomcad_ray`, `bomcad_section` |
| **Visual & Fits** | `bomcad_render_view`, `bomcad_fit_check` |
| **Cost, Build & Quality** | `bomcad_cost_plan`, `bomcad_build_plan`, `bomcad_run_checks` |
| **Live Desktop UI** | `bomcad_open_tab` |

**Security model**: The HTTP server binds exclusively to `127.0.0.1`, validates `Origin` headers to block DNS rebinding, requires no cloud relay, and only runs while toggled on.

---

## Supported File Formats & Project Conventions

### Supported File Formats

| Domain | Formats |
| :--- | :--- |
| **3D CAD & Mesh** | `.step` / `.stp` (fast path via sibling `.step.mesh` + pure-Rust ISO-10303-21 fallback), `.step.mesh` / `.glb.mesh` / `.mesh` (BOMCAD binary mesh v2/v3/v4), `.step.npz` / `.scene.npz` / `.npz`, `.3mf` (including Bambu/Orca production extensions), `.stl` (binary & ASCII), `.obj`, `.glb` / `.gltf` |
| **3D Print & Slicer** | `.gcode.3mf` (Bambu Studio / OrcaSlicer sliced plates), `.gcode` / `.gco`, `.3mf`, and BOMCAD binary print replay packages |
| **BOM, Cost & Stock** | `materials.json`, `bom.md`, `bom.csv`, `labor.md`, `machine-time.md`, `purchases.md`, `purchases.export.json`, `stock.json`, `batch-forecast.json` |
| **Fits, Docs & Changes** | `fitted-clearances.json`, PDF guides & engineering drawings (`.pdf` + optional `.pdf.json` sidecar), `changes/<id>/entry.md` + `.png`/`.jpg`/`.webp` pairs |

### Zero-Config Folder Mode

You do not need any manifest or schema to inspect a hardware folder. Open any folder containing 3D models, print plates, PDFs, or a `bom.csv` / `bom.md`:
- BOMCAD recursively scans the folder (skipping `.git`, `target`, `node_modules`, build directories, and `.retired` folders), synthesizes a root catalog (`PRT-0001`), and links discovered models, `.gcode.3mf`/`.gcode` plates, PDFs, and BOM lines automatically.

### Structured Projects & `bomcad.toml`

For full BOM hierarchy, CAD body-to-material binding, labor/investment rollups, stock tracking, and clearance fit tables, place project ledgers in `hardware/ledger/`, `ledger/`, or the project root—BOMCAD auto-detects all three layouts:

```text
my-hardware-project/
├── bomcad.toml                           # Optional project metadata (see bomcad.toml.example)
├── changes/
│   └── 2026-04-12-manifold-bore/
│       ├── entry.md                      # Frontmatter + before/after view specs
│       ├── before.png
│       └── after.png
└── hardware/
    ├── assemblies/
    │   └── main-enclosure.step           # (+ optional .step.mesh companion)
    ├── guides/                           # Assembly guide PDFs (+ optional .pdf.json sidecar)
    ├── drawings/                         # Engineering drawing PDFs
    ├── printed-parts/                    # .gcode.3mf / .gcode plates (+ optional plates.json)
    └── ledger/
        ├── materials.json                # Numbered material catalog & CAD body bindings
        ├── bom.md                        # Priced BOM (or bom.csv)
        ├── labor.md                      # Attended labor operations & shop rate
        ├── machine-time.md               # Print / machine hours & throughput
        ├── purchases.md                  # Capital / tooling investment log
        ├── stock.json                    # Event-sourced inventory ledger
        ├── batch-forecast.json           # Vendor lot pricing for Unit 1..N forecasting
        └── fitted-clearances.json        # Recorded clearance fit specs
```

Copy [`bomcad.toml.example`](bomcad.toml.example) to `bomcad.toml` in your repository root to customize project name, default 3D assembly, target sale price, investment recovery scenario, and fallback labor rate.

---

## Links & License

- **Website**: https://bomcad.com
- **Privacy Policy**: https://bomcad.com/privacy/
- **Support**: https://bomcad.com/support/
- **License**: [MIT License](LICENSE)

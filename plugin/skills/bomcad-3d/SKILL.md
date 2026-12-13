---
name: bomcad-3d
description: >-
  Inspect 3D CAD models in the Bomcad side panel or custom file viewer, resolve
  face/edge picks, run deterministic clearance, print, CNC manufacturability,
  G-code staleness, bar-stock remnant, and ECO blast-radius checks, stage
  3D-verified ECO and BOM-substitute proposals into Approvals, and hand off
  heavy views to Bomcad for Mac. Use when working with hardware projects, CAD
  files (.mesh, .glb, .stl, .step, .3mf, .obj), clearances, prints, CNC
  machining, BOMs, or Engineering Change Orders.
---

# Bomcad 3D

Use the `bomcad` MCP server to inspect hardware projects, show live 3D views inside your harness, verify CAD geometry and CNC manufacturability deterministically, and stage 3D-verified Engineering Change Orders and BOM substitutes into Bomcad's human **Approvals** (`Pending Review`) inbox. There is no in-app AI chat and no direct mutation of released BOMs or revisions.

## 1. Read screenshots and picks directly in your harness

- **Properties Inspector screenshots**: When the user shares a screenshot of Bomcad's always-on right-side **Properties Inspector** showing a selected part, revision, fit, print, CNC operation, or ECO, read the exact part ID, revision, material/alloy, and workspace/tenant details directly from the image before calling MCP tools.
- **Pasted face/edge picks**: When the user shares pick lines (`file:`, `solid:`, `face:`, `edge:`, `click:`), pass the full text to `pick` to resolve the exact solid, face geometry, coordinates, and CAD source records.

## 2. Showing a model in the side panel or via PNG + link

- Call `view_3d` with `project` (absolute folder path) and optional `model` (part ID, name, or file), or with `scene` (absolute model path). Pass `highlight`, `xray`, `only`, `find`, or `view` (`"az,el"`) to frame specific parts or features. Calling `view_3d` again updates the open side panel in place after editing geometry. (`open_model_file` opens `.mesh`, `.glb`, and `.stl` tabs in hosts that support custom file viewers.)
- **Where there is no inline 3D panel (Claude Code, OpenCode)**: `view_3d` returns solids and a link only. Call `picture` with `view: "3d"`, `name` (the model file), and the same `highlight`, `xray`, or `only` filters to render a PNG, and return the clickable `link` beside it.

## 3. Measuring, prints, BOMs, and comparing revisions (read-only)

- `project`, `parts`, `part`, `bom` (pass `plan: true` for build cost, labor, stock coverage, and shortages; `tree: true` for nested BOM), `checks`, and `reference` inspect CAD project folders (`bomcad.toml`, `parts.json`, `stock.json`, `bomcad.rules.toml`).
- `measure` (`info`, `where`, `around`, `features`, `gap`, `overlap`, `move`, `section`, `ray`), `fit`, and `print` deliver exact millimeter / mm³ and slicer measurements in the world frame (+Z up).
- After editing a model file, call `compare` to inspect solid changes, added/removed volume, and surface displacement beyond tessellation, and return the compare view link (or `picture: true`).

## 4. CNC manufacturability, G-code staleness, remnants & ECO blast radius (read-only)

- `cnc_analyze_part` — deterministic 3D CNC manufacturability, OBB billet sizing, standard imperial/metric bar-stock recommendation, hole/pocket/DFM extraction, alloy machinability (`6061-T6`, `7075-T6`, `316L`, `17-4PH`, `4140`, `Ti-6Al-4V`, `Inconel 718`, etc.), and lathe turning cycle-time analysis (`scene` or `project` + `model`).
- `cnc_analyze_gcode` — parses Fanuc/Haas/Mazak/Siemens NC G-code (`path` or inline `gcode`) for tool table, RPMs, feeds, Z-depths, rapid/cutting distances, estimated cycle time, and CAD SHA-256 staleness against `cad_path` or `expected_cad_sha256`.
- `remnants_list` — checks live bar-stock remnants in a tenant's `workspace.sqlite` (`tenant_dir` at `<workspace>/.bomcad/v2/tenants/<slug>`) including remaining usable length, heat number, rack location, MTR attachment, and DFARS compliance.
- `quote_matrix_evaluate` — evaluates mutually exclusive multi-quantity CNC RFQ tiers (setup/CAM/FAI NRE amortization, attended vs. lights-out spindle rates, carbide tooling, outside-processing min-lot floors, scrap, target margin).
- `eco_blast_radius` — combines live `TenantDb` stock, open POs, and open WOs with before/after 3D CAD models to quantify subtractive-CNC rework impossibility, per-op WIP splits, scrap write-offs, Customer Change Order quote deltas, and concrete dispositions.

## 5. Staging 3D-verified Engineering proposals into Approvals

Pass `tenant_dir` (absolute path to `<workspace>/.bomcad/v2/tenants/<slug>` containing `workspace.sqlite`). Both tools fail closed on any 3D interference/clash and append **only** a `proposal.created` record into `proj_proposals`:

- `propose_eco` — stage an Engineering Change Order (`eco_id`, `part_id`, `from_revision`, `to_revision`, `reason`, optional `bom_changes`, and `cad_project` + `fit_id` or `fit_a`/`fit_b` + `run_compare: true`).
- `propose_bom_substitute` — stage a BOM substitute swap (`parent_part_id`, `original_part_id`, `substitute_part_id`), gated by live 3D `bomcad-fit` clearance checking (`cad_project` + `fit_id` or `fit_a`/`fit_b`) or verified `measured_min_gap_mm` / `measured_interference_mm3`.

Always return the clickable `deep_link` (`web_route` / `bomcad_uri`) alongside any 3D view link so the engineer approves with one click in Bomcad's **Approvals** (`Pending Review`) inbox.

## 6. Handing off heavy views to Bomcad for Mac

- Inline 3D views cap geometry payloads at 10 MiB. For large assemblies, interactive Fit clearance sections, Print toolpath playback, or full-screen inspection, return the `https://bomcad.com/open#...` link from `view_3d` or `link` so the user opens the exact view in Bomcad for Mac with one click.

---
name: bomcad-3d
description: >-
  Inspect 3D CAD models in the Bomcad side panel or custom file viewer, resolve
  face/edge picks, run deterministic clearance and revision checks, stage
  3D-verified ECO proposals, and hand off heavy views to Bomcad for Mac. Use
  when working with hardware projects, CAD files (.mesh, .glb, .stl, .step,
  .3mf), clearances, prints, BOMs, or Engineering Change Orders.
---

# Bomcad 3D

Use the `bomcad` MCP server to inspect hardware projects, show live 3D views inside your harness, verify geometry deterministically, and stage Engineering Change Orders into Bomcad's Pending Review inbox.

## Showing a model in the side panel

- Call `view_3d` with `project` (absolute folder path) and optional `model` (part ID, name, or file), or with `scene` (absolute model path).
- Pass `highlight`, `xray`, `only`, `find`, or `view` (`"az,el"`) to frame specific parts or features.
- Calling `view_3d` again updates the open side panel in place, so refresh it after editing geometry.

## Showing a model where there is no panel

- Claude Code and OpenCode draw no inline 3D panel: `view_3d` replies with the model's solids and its link only.
- Call `picture` with `view: "3d"`, `name` (the model file), and the same `highlight`, `xray`, or `only` to get a PNG of the view, and hand the person the clickable link beside it.

## Measuring, comparing, and resolving picks

- Use `measure` (`info`, `where`, `around`, `features`, `gap`, `overlap`, `move`, `section`, `ray`), `fit`, `print`, and `checks` for exact millimeter / mm³ deterministic measurements.
- After editing a model file, call `compare` to inspect solid changes, added/removed volume, and surface displacement, and hand back the compare view link.
- When the user shares pick lines (`file:`, `solid:`, `face:`, `edge:`, `click:`), pass the full text to `pick` to resolve the exact solid, face geometry, and CAD source records.

## Staging 3D-verified ECOs into Pending Review

- When a CAD revision or BOM change should flow into Operations / Books, call `propose_eco` with `tenant_dir`, `eco_id`, `part_id`, `from_revision`, `to_revision`, `reason`, optional `bom_changes`, and `cad_project` + `fit_id` (or `fit_a` / `fit_b`) + `run_compare: true`.
- `propose_eco` runs live `bomcad-fit` (failing closed on clash) and `bomcad-compare` checks in Rust and stages **only** a `proposal.created` record into `proj_proposals` — never mutating released revisions or BOMs directly.
- Always return the returned clickable `deep_link` (`web_route` / `bomcad_uri`) alongside any 3D view link so the user approves with one click in Bomcad's Pending Review inbox.

## Handing off heavy views to Bomcad for Mac

- Inline 3D views cap geometry payloads at 10 MiB. For very large assemblies, interactive Fit clearance sections, Print toolpath playback, or Bambu Studio re-slicing, return the `https://bomcad.com/open#...` link from `view_3d` or `link` so the user opens the exact view in Bomcad for Mac with one click.

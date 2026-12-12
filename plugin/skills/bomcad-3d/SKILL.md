---
name: bomcad-3d
description: >-
  Inspect 3D CAD models in the Bomcad side panel or custom file viewer, handle
  face/edge picks attached from the viewer, and hand off heavy views to Bomcad
  for Mac. Use when working with hardware projects, CAD files (.mesh, .glb,
  .stl, .step, .3mf), clearances, prints, or BOMs.
---

# Bomcad 3D

Use the `bomcad` MCP server to inspect hardware projects and show live 3D views inside your harness.

## Showing a model in the side panel

- Call `view_3d` with `project` (absolute folder path) and optional `model` (part ID, name, or file), or with `scene` (absolute model path).
- Pass `highlight`, `xray`, `only`, `find`, or `view` (`"az,el"`) to frame specific parts or features.
- Calling `view_3d` again updates the open side panel in place, so refresh it after editing geometry.

## Showing a model where there is no panel

- Claude Code and OpenCode draw no panel: `view_3d` there replies with the model's solids and its link only.
- Call `picture` with `view: "3d"`, `name` (the model file), and the same `highlight`, `xray`, or `only` to get a PNG of the view, and give the person the link beside it.

## Handling picks from the viewer

- When the user attaches or sends pick lines (`file:`, `solid:`, `face:`, `edge:`, `click:`), pass the full pick text to the `pick` tool to resolve the exact solid, face geometry, and CAD source records.

## Handing off to Bomcad for Mac

- Inline 3D views cap geometry payloads at 10 MiB. For very large assemblies, interactive Fit clearance sections, Print toolpath playback, or Bambu Studio re-slicing, return the `https://bomcad.com/open#...` link from `view_3d` or `link` so the user can open the exact view in Bomcad for Mac with one click.

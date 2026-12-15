# 3D File Formats & SolidWorks STEP Export Guide

Bomcad inspects 3D assemblies, parts, and 2D engineering drawing PDFs directly in your browser or desktop app without requiring a local CAD seat.

## Supported files

| Format | Extensions | Recommended use |
| --- | --- | --- |
| **STEP (solid B-rep)** | `.step`, `.stp` | Primary exchange format from SolidWorks, Fusion, Inventor, Creo, NX, and Onshape. Preserves exact part names, assembly hierarchy, and dimensions. Opens in the Mac app and on a team server. |
| **2D engineering drawings** | `.pdf` | Controlled drawings stored in **Engineering → Parts & 3D → Drawings & Vault**, with revision lifecycle and ECO approval gating. |
| **3MF** | `.3mf` | Multi-part assemblies and slicer packages (Bomcad also reads print time and filament usage from sliced 3MF files). |
| **glTF / GLB** | `.glb`, `.gltf` | Lightweight visual assemblies and textured models for fast browser inspection. |
| **STL & OBJ** | `.stl`, `.obj` | Single-body meshes for 3D printing, quick geometry checks, and legacy scans. |
| **G-code** | `.gcode` | Sliced print toolpaths for time, mass, and cost estimation in **Engineering → CNC & 3D Print**. |

## Exporting from SolidWorks (and other parametric CAD)

Bomcad opens neutral **STEP** files and **2D PDF** drawings rather than proprietary native `.SLDPRT`, `.SLDASM`, or `.SLDDRW` binary files. This keeps your vault portable across vendors, machinists, and long-term archives without vendor lock-in.

To export cleanly from SolidWorks:

1. Open your part or top-level assembly in SolidWorks and choose **File → Save As**.
2. Set **Save as type** to **STEP AP214 (`.step`)** (recommended for color and assembly structure) or **STEP AP242**.
3. Click **Options…** and verify:
   - **Output as:** Solid/Surface geometry (avoid wireframe-only export).
   - **Export face/edge properties** enabled if you want part colors preserved.
   - **Split periodic faces** left at default unless a specific cylinder fails to mesh.
4. For your controlled 2D print, choose **File → Save As → Adobe Portable Document Format (`.pdf`)** from the `.SLDDRW` sheet and attach the PDF in **Parts & 3D → Drawings & Vault** (or directly inside an Engineering Change Order).

## Revision control & ECO-gated releases

Controlled files in **Drawings & Vault** track revision status (`In Work`, `In Review`, `Released`, `Obsolete`). Moving a controlled 2D drawing PDF to **Released** requires an approved Engineering Change Order (ECO) so unreviewed drawings never reach the shop floor.

## Troubleshooting CAD imports

- **On Windows:** the Windows app opens 3MF, glTF, STL, and OBJ files. Export one of those from your CAD program, or open the STEP file in the Mac app or on a team server.
- **Model opens empty or missing faces:** Re-export as **solid STEP AP214 or AP242**. Surface-only or wireframe STEP exports without closed solid bodies may not triangulate cleanly.
- **Dimensions look 25.4× off:** STL and OBJ files do not store physical units; switch the viewer unit toggle (`in` / `mm`) or export **STEP** or **3MF**, which carry explicit physical units.
- **Assembly loads as one merged body:** Export as a multi-body STEP assembly (`AP214` / `AP242`) or `.3mf` rather than a flattened `.stl` so Bomcad can display each sub-part in the component tree and run clearance checks between mating parts.
- **Very large assemblies slow to load:** Suppress cosmetic threads, embossed text, and tiny purchased fastener internals before exporting STEP for shop-floor and quoting previews.

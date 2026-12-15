# 3D files and SolidWorks export

Bomcad opens 3D models and PDF drawings in the desktop app and in the browser, without a CAD program on the computer. This page says which files it opens, and how to export them from SolidWorks.

## The files Bomcad opens

| File | Extensions | What it's for |
| --- | --- | --- |
| **STEP** | `.step`, `.stp` | Bring an assembly in from SolidWorks, Fusion, Inventor, Creo, NX or Onshape. Check a file on your device in the [browser viewer](https://bomcad.com/step-viewer/). To keep it with a part, use the Mac app or a team server. |
| **PDF drawings** | `.pdf` | A part's controlled drawings, kept in **CAD → Parts & 3D → Drawings & Vault** with their revisions. |
| **3MF** | `.3mf` | Assemblies of several parts, and sliced print files: Bomcad reads a slice's print time and filament. |
| **glTF** | `.glb`, `.gltf` | Light models that load quickly, with their colors. |
| **STL and OBJ** | `.stl`, `.obj` | Single meshes for 3D printing, quick checks and scans. |
| **G-code** | `.gcode` | Sliced toolpaths, for the time, filament and cost of a print in **CAD → CNC & 3D Print**. |

## Exporting from SolidWorks

Bomcad opens STEP models and PDF drawings, not SolidWorks' own `.SLDPRT`, `.SLDASM` and `.SLDDRW` files, so export those first.

1. Open the part, or the top-level assembly, and choose **File → Save As**.
2. Set **Save as type** to **STEP AP214 (`.step`)**, which keeps colors and the assembly's structure, or to **STEP AP242**.
3. Click **Options…** and check that:
   - **Output as** is **Solid/Surface geometry**, not wireframe.
   - **Export face/edge properties** is on, to keep the parts' colors.
   - **Split periodic faces** is left as it is, unless one cylinder fails to show.
4. For the drawing, open the `.SLDDRW` sheet and choose **File → Save As → Adobe Portable Document Format (`.pdf`)**. Attach the PDF in **Parts & 3D → Drawings & Vault**, or to the engineering change it belongs to.

## Releasing a drawing

Each drawing in **Drawings & Vault** is **In Work**, **In Review**, **Released** or **Obsolete**. A drawing becomes **Released** only when the engineering change that carries it is approved, so the shop floor sees only reviewed drawings.

## When a model doesn't look right

- **On Windows:** the Windows app opens 3MF, glTF, STL and OBJ files. Export one of those from your CAD program, or open the STEP file in the Mac app or on a team server.
- **Faces are missing, or the model is empty:** export it again as solid STEP AP214 or AP242. A STEP export with only surfaces or wireframes, and no closed solids, may not show every face.
- **It's 25.4 times too big or too small:** STL and OBJ files don't say whether they are in inches or millimetres. Switch the viewer between **in** and **mm**, or export STEP or 3MF, which carry their units.
- **The assembly comes in as one body:** export a STEP assembly or a 3MF rather than one STL, so each part shows in the part tree and the clearance between parts can be checked.
- **A large assembly is slow to open:** leave out cosmetic threads, embossed text and the insides of bought fasteners before you export.

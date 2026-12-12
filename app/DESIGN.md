# Bomcad for Mac

![The project browser, assembly, viewport tools and inspector](../docs/images/hero-3d-1600.webp)

## Window

Open a folder to browse its files. A project can provide a parts catalog, checks, changes
and guides. Its name and folder menu sit above the destinations in the sidebar.
The window title identifies the item in the active tab; a tab on Print or Fit adds the view to the
name ("Bracket · Print"). A model keeps 3D, Print and Fit together in the toolbar. The inspector shows the part number, dimensions,
relationships and linked documents.

An empty folder offers Show in Finder and Open Another Folder. Add a model to the folder
and its thumbnail and counts appear in the open window. A folder with only guides opens
on the guide shelf.

- A click opens an item here. Use ⌘-click, a middle click or a double click to open another tab.
- Use ⌘[ and ⌘] for Back and Forward. Tabs support dragging, merging and restoring on launch.
- Open Quickly (⇧⌘O) searches the project by name or ID.
- Share offers Copy Link (⇧⌘C), Copy Picture, Save Picture and Reveal in Finder.
  A [link](../crates/link/LINKS.md) opens a tab or brings a matching tab forward, with keyboard
  focus on what the tab shows.
- The sidebar and Details (⌥⌘I) can each be hidden.

## Sidebar

The project menu opens another folder, switches to a recent project or reveals the folder in
Finder. In the sample, the same menu saves a working copy. Each available destination has a
name, a symbol and a count when available.

- **Parts** opens the catalog with category filters. Problems found opening the project fold into
  one line above it, with their files behind a disclosure and a question for the agent to fix them. Select a part to see its model, print or
  catalog record. The compact browser groups parts by category or folder. Search matches
  names, IDs, aliases and filenames. Switch to tiles beside the search field or in View.
  A printer marks parts or assemblies with print previews. A red dot flags a failed check.
- **Materials** opens the selected assembly’s bill of materials. Choose a product and quantity
  to see what to make and buy. With a project ledger, check priced rows, labor and stock.
- **Project review** contains Checks, Changes and Guides. The Go menu also opens each one, and
  Parts and Materials.
- **Checks** groups results by status, with failures first, each in a plain sentence. Run Again
  repeats the checks. A print check links to the preview and model and offers Re-slice
  when the plate is out of date.
- **Changes** lists changes on disk and recorded versions. Review a pair with the wipe,
  side by side or by flipping the images.
- **Guides** shows document covers, shelved under each folder's name, and opens PDFs with search, zoom, print and links to parts.
  A page strip appears for multi-page guides.
- **Ask your agent…** prepares an editable question with the selection, a local view link
  and the current measurement, print or build when available. Copy it to share in chat.
  **Agent connection** opens the connection controls.

## The stage

The light studio shades from `#FCFDFD` through `#EFF3F5` to `#DDE5EA`. Dark mode uses
`#333A42`, `#252B31` and `#181D22`. Soft shadows place the model on the ground. The stage
uses the same appearance for the open model and thumbnails.

Drag to orbit. Scroll or pinch to zoom toward the pointer. Right-drag, ⇧-drag or middle-drag
to pan. Double-click a solid to frame it, or empty space to frame the whole assembly.
Click a face, edge or corner of the view cube for a standard direction.

### 3D

- Choose Part, Face or Edge to control selection. Section, X-ray, Edges and Rulers use
  text and symbols when space permits. Compact controls retain tooltips and VoiceOver labels.
- **Hover** outlines what a click would pick. **Click** selects it in the selection colour and
  shows it in Details. A capsule appears above the controls: the name, **Copy Pick** (⌥⌘C,
  and ⌘C when nothing else takes Copy), Isolate, Hide, Frame. Escape clears.
- **Section** puts a plane through the model with a handle to drag along its normal; X, Y, Z
  and Flip sit beside it. Cut faces are capped.
- **Find** (⌘F) lists the model's solids as you type; Return frames and selects.
- **When the file changes**: the model updates where it stands. A capsule at the top leading
  corner says "Updated just now", with **Compare** when the engine keeps the version before.
- **Compare** (View › Compare with Previous Version, ⌥⌘P) shows the earlier version and the
  current one from the same camera: **Wipe** (a divider to drag, earlier on the left),
  **Difference** (where the current surface stands outside the earlier one in blue, inside in orange, the earlier surface that stood out faint orange; re-meshing alone tints nothing) and **Flip** (hold, or
  ⌥⌘B, to see the earlier version in place); **Done** goes back. Details says what changed.

### Print

![Playback and layer controls](../docs/images/print-960.webp)

The summary shows the printer, layer count, time and filament. Drag the vertical slider for
a layer or use playback, the timeline and speed below the plate. Choose Type, Height, Speed
or Filament to color the paths. The legend toggles individual paths. Initial framing accounts
for the playback bar, summary and layer slider.

Choose a printable component in the assembly or select it in 3D before opening Print.
**Print…** opens a sliced file in the chosen app. **Slice…** opens the source model in a
slicer for an unsliced part or a recorded preview.

**Re-slice** sits beside **Slice out of date** in the preview and Details. It runs Bambu
Studio locally on the current STL with the settings from the existing `.gcode.3mf`.
Bomcad checks the new toolpaths and settings before replacing the plate. The preview
and checks refresh in place. Printing remains a separate action.

Automatic slicing supports one upright STL in millimetres, one plate and one filament.
For custom placement, overrides or other formats, open the source in your slicer and
save the plate there. Hover over the warning for the evidence behind it.

### Fit

![Minimum gap between the pump and its cover](../docs/images/fit-960.webp)

Choose two solids in the current model, by clicking them or searching their names.
The readout shows the gap and any target range defined by the project. Locate gap frames the
tightest point. The inspector shows the clearance chart and travel report for the current pair.
With the inspector hidden, choose Fit report to see the same measurements. Switch between
Seated and Apart, cut a section through the tightest point or check against another solid.

## Materials

![Quantities for one pump mount](../docs/images/materials-960.webp)

Choose the assembly and set the number to build. The plan totals each component across
subassemblies. A project ledger adds material costs, labor and a Stock tab. Estimated
balances and unknown quantities have separate labels. The plan leaves the ledger unchanged.

## Details

The inspector leads with the part kind, ID and description. A selection adds a copyable pick.
Components have individual links and quantities. A catalog record links back to the assemblies
that use it, including for parts without geometry. Open a document by its title or reveal
the file in Finder. Related parts link directly to their models or catalog records.

## Colour and type

System text and materials adapt to appearance. Teal `#007A76` marks selected parts and
active tools. The interface uses monospaced digits for measurements and a monospaced face
for IDs. Status uses system green, red, orange and the secondary label colour.

| Meaning | Colours |
| --- | --- |
| Selection on the model | `#FFB224` |
| Added and removed material | `#38BDF8`, `#FB7C45` |
| Moving and fixed fit sides | `#3589AF`, `#D17A49` |
| Interference, tight, in range, loose | `#E5484D`, `#F5A524`, `#30A46C`, `#8DA4EF` |

## First run

Welcome offers Open a Folder, Open the Sample and Connect an Agent. The right side previews
the pump mount on first use and lists recent projects when available. A project whose folder
is gone is not listed and its windows are not restored.

## Agents

Settings › Agents holds one switch, the line to paste into each agent app, and what agents
have asked recently. The switch is off until the person turns it on. The connection answers
only on this Mac.

## Code layout

```
app/
  project.yml            XcodeGen: the app target and the Quick Look extensions
  Bomcad/                windows, tabs, menus, links, settings, welcome
  Packages/BomcadKit/    one Swift package, one target per area
    CBomcad Engine Design Stage Catalog Part3D PartPrint PartFit Details Places Agents
```

Each area builds by itself (`swift build --target Part3D`) and has a small demo executable
that shows it against a project folder and can write a PNG, so its look can be checked
without the rest of the app.

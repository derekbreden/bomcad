# Bomcad for Mac

![The project browser, assembly, viewport tools and inspector](../docs/images/hero-3d-1600.webp)

## Window

Every window follows a three-level hierarchy in the sidebar: **Area** (`Engineering`, `Operations`,
or `Books`), **Scope** (`Project folder`, `Workspace`, or `Company`), and the destinations for that
area. Engineering and Operations share the open project folder in the same window; Books runs in a
separate window with its own private company folder grant.

Open a folder to browse its files. An Engineering project can provide a parts catalog, bill of
materials, checks, changes, and guides. The window title identifies the item in the active tab; a
tab on Print or Fit adds the view to the name ("Bracket · Print"). A model keeps native Metal **3D**
(`⌘1`), **Print** (`⌘2`), and **Fit** (`⌘3`) together in the toolbar on the same selected part. The
always-on right-side Properties Inspector shows the solid name, part ID, face/edge ID, world
coordinates, bounding box, dual `in`/`mm` measurements, relationships, and linked documents.

An empty folder offers Show in Finder and Open Another Folder. Add a model to the folder
and its thumbnail and counts appear in the open window. A folder with only guides opens
on the guide shelf.

- Switch areas from the sidebar header or Go menu: **Engineering** (`⌃⌘1`), **Operations** (`⌃⌘2`),
  and **Books** (`⌃⌘3`, or File › Open Books `⇧⌘B`).
- Jump directly to Engineering destinations from the Go menu in sidebar order: **Parts** (`⌥⌘1`),
  **Materials** (`⌥⌘2`), **Checks** (`⌥⌘3`), **Changes** (`⌥⌘4`), and **Guides** (`⌥⌘5`).
- A click opens an item here. Use ⌘-click, a middle click or a double click to open another tab.
- Use ⌘[ and ⌘] for Back and Forward. Tabs support dragging, merging and restoring on launch.
- Open Quickly (⇧⌘O) searches the project by name or ID.
- Share offers Copy Link (⇧⌘C), Copy Picture, Save Picture and Reveal in Finder.
  A [link](../crates/link/LINKS.md) (`bomcad://`) opens a tab or brings a matching tab forward,
  with keyboard focus on what the tab shows.
- The sidebar (⌃⌘S) and Details (⌥⌘I) can each be hidden.

## Sidebar

The area switcher sits at the top of the sidebar. Directly below it, the scope menu (`Project
folder`, `Workspace`, or `Company`) opens another folder or company, switches to a recent one, or
reveals it in Finder; in the sample project, the same menu saves a working copy.

### Engineering

Each available destination has a name, a symbol and a count when available, ordered **Parts**,
**Materials**, **Checks**, **Changes**, **Guides**:

- **Parts** opens the catalog with category filters. Problems found opening the project fold into
  one line above it, with each file, message, and Reveal in Finder behind a disclosure. Select a
  part to see its model, print or catalog record. The compact browser groups parts by category or
  folder. Search matches names, IDs, aliases and filenames. Switch to tiles beside the search field
  or in View. A printer marks parts or assemblies with print previews. A red dot flags a failed
  check.
- **Materials** opens the selected assembly’s bill of materials. Choose a product and quantity
  to see what to make and buy, what it costs, the work, what stock covers and what to order.
- **Checks** groups results by status, with failures first, each in a plain sentence. Run Again
  repeats the checks. A print check links to the preview and model and offers Re-slice
  when the plate is out of date.
- **Changes** lists changes on disk and recorded versions. Review a pair with the wipe,
  side by side or by flipping the images.
- **Guides** shows document covers, shelved under each folder's name, and opens PDFs with search,
  zoom, print and links to parts. A page strip appears for multi-page guides.
- **Agent connection** and **Remote access** controls sit at the bottom of the Engineering sidebar.

### Operations

Operations shares the open project folder as a **Workspace** and organizes twelve destinations:
**Overview** and **Approvals** at the top, followed by **Product** (`Configurator`, `Engineering
changes`), **Production** (`Planning`, `Inventory`, `Shop floor`, `Warehouse`), **Commercial**
(`Sales & availability`, `Field service`), and **Finance** (`Journal`, `Compliance`).

All twelve destinations render inside the thin native `WebAppHostView` mounting the unified
`web/app/dist` bundle over the in-process `bomcad-operations://` and `bomcad-app://` WebKit
schemes — forwarding `/api/*` requests (including base64 PDFs and `.zip` exports) directly to
`bomcad_server::InProcessServer` via `crates/ffi/src/api_bridge.rs` with zero open TCP ports.
Appearance (`light`/`dark`), density (`comfortable`/`dense`), PDF previews, file saves, and
`bomcad://` deep links back to native Metal 3D stay integrated with the Mac window.

### Books

Books opens in a dedicated window scoped to a private per-company folder (**Company** menu to open,
switch recent companies, or create a new company). Its five sidebar destinations are **Review**,
**Money out**, **Money in**, **Banking**, and **Assets, loans & tax** (fixed assets and
depreciation, loans, payroll liabilities and sales tax), rendered by the same unified `web/app`
host over the in-process `/api/*` bridge. Purchase orders, receipts and builds are Operations
records: Money out makes and receives purchase orders with the same drawers Purchasing uses.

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
  updates the right-side Properties Inspector with the solid name, part ID, face/edge ID, world
  coordinates, and dual `in`/`mm` measurements. A capsule appears above the controls: the name,
  Isolate, Hide, Frame. Escape clears.
- **Section** puts a plane through the model with a handle to drag along its normal; X, Y, Z
  and Flip sit beside it. Cut faces are capped.
- **Find** (⌘F) lists the model's solids as you type; Return frames and selects.
- **When the file changes**: the model updates where it stands. A capsule at the top leading
  corner says "Updated just now", with **Compare** when the engine keeps the version before.
- **Compare** (View › Compare with Previous Version, ⌥⌘P) shows the earlier version and the
  current one from the same camera: **Wipe** (a divider to drag, earlier on the left),
  **Difference** (where the current surface stands outside the earlier one in blue, inside in orange,
  the earlier surface that stood out faint orange; re-meshing alone tints nothing) and **Flip**
  (hold, or ⌥⌘B, to see the earlier version in place); **Done** goes back. Details says what changed.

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
subassemblies, with each line's cost in the project's currency when parts have prices. A stock
file adds a Stock tab: each part or supply with its place, what is on order, what this build
still needs and what to buy (packs, cost, seller, days). The inspector says how many builds
the stock covers, what limits it and the total to buy, and copies the order list by seller.
Estimated balances and unknown quantities have separate labels; unknown is never shown as 0.
The plan leaves the project's files unchanged.

## Properties Inspector

The right-side Properties Inspector leads with the part kind, ID, and description. Any 3D
selection pins a screenshot-legible **Selection** section at the top displaying the solid name,
part ID, face or edge ID, feature measurement in both `mm` and `in`, world coordinates in `mm`
and `in`, and bounding box dimensions in `mm` and `in`. Components have individual links and
quantities. A catalog record links back to the assemblies that use it, including for parts without
geometry. Open a document by its title or reveal the file in Finder. Related parts link directly
to their models or catalog records.

External agents interact through the local MCP connection, clickable `bomcad://` deep links, and
Bomcad's unified **Pending Review** proposal inbox in Operations — never in-app prompt composers or
copy-paste crutches.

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

Welcome offers **Open Engineering…**, **Open Operations…**, **Open Books**, **Open the Sample**,
and **Connect an Agent…**. The right side previews the pump mount on first use and lists recent
projects when available. A project whose folder is gone is not listed and its windows are not
restored.

## Agents

Settings › Agents holds one switch, the line to paste into each agent app, and what agents
have asked recently. The switch is off until the person turns it on. The connection answers
only on this Mac.

## Remote access

Settings › Remote serves open projects directly from this Mac to paired phones and tablets over an
end-to-end encrypted relay (off by default, with an optional prevent-sleep toggle). Pairing uses a
one-time link or QR code; paired devices can be revoked individually or all at once.

Read-only 3D, Print, Fit, and catalog browsing is separate from application access. Choosing
**Access…** on a connected device grants scoped, per-connection access to an open project's
**Operations** (role plus project, single company, or single plant boundary) and/or **Books**
(Auditor or Accountant role on one company vault). Access ends automatically when revoked or when
the connection closes.

## Code layout

```
app/
  project.yml            XcodeGen: the app target and the Quick Look extensions
  Bomcad/                windows, tabs, menus, links, settings, welcome
  Operations/            staged unified web/app WebKit host and /api bridge for Operations & Books
  Packages/BomcadKit/    one Swift package, one target per area
    CBomcad Engine Design Stage StepImport Catalog Part3D PartPrint PartFit Details Places Books Agents Remote
```

Each area builds by itself (`swift build --target Part3D`) and has a small demo executable
that shows it against a project folder and can write a PNG, so its look can be checked
without the rest of the app.

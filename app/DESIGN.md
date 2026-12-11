# Bomcad for Mac: the interface

Bomcad is the person's seat in a hardware project that agents work on. An agent hands the
person a link; the person looks, checks, points back, and prints.

## Rules

1. **A Mac app first.** The system draws the window, toolbar, sidebar, tabs, menus, type and
   accent colour, in light and dark. Bomcad draws nothing the system already draws.
2. **The model is the picture.** Chrome stays quiet. Colour belongs to geometry (selection,
   clearance, toolpaths) and to state (pass, fail), never to decoration.
3. **Every view has a link.** Whatever is on screen can be copied as a link, and any link
   opens exactly that view ([`LINKS.md`](../crates/link/LINKS.md)).
4. **The app never speaks first.** Nothing opens, moves or pops up unless the person clicked.
   When a file changes, what is on screen updates in place and the camera stays put.
5. **Nothing is specific to one project.** A place with nothing in it is not shown.
6. **Nothing blocks.** Every engine call runs off the main thread. A view that is waiting
   shows what it is waiting for.

## Window

One tab group per project. A tab is one view, which is one link.

```
┌─────────────┬──────────────────────────────────────────────────────────────┐
│ ● ● ●       │ ‹ ›  Enclosure front top        [ 3D | Print | Fit ]     ⬆  ⓘ │ toolbar
│ Project ⌄   ├──────────────────────────────────────────────────────────────┤
│ ▣ ✓ ⇄ ▤ $ ⚒ │ Machine │ Enclosure front top │ Cost                       + │ tabs (native)
│ ⌕ Search    ├──────────────────────────────────────────────────────────────┤
│             │                                                 │            │
│ Assemblies  │                                                 │  Details   │
│ ▢ ▢         │                    the view                     │ (inspector)│
│ Made        │                                                 │            │
│ ▢ ▢ ▢ ▢     │                                                 │            │
└─────────────┴─────────────────────────────────────────────────┴────────────┘
```

- **Tabs** are native window tabs: ⌘T, drag out, merge, and the tab overview all work. Tabs
  and their views come back on relaunch.
- **A click in the sidebar** shows that item in the current tab. ⌘-click, middle-click or
  double-click opens it in a new tab. **A link from outside** opens a new tab, or brings
  forward the tab that already shows the same thing.
- **Back and forward** (⌘[ and ⌘]) walk the tab's history, as in a browser.
- **Title**: the item's name. **Subtitle**: its id, then the project's name.
- **Toolbar**, leading to trailing: sidebar toggle, back/forward, title, the mode picker
  (only the modes the item has), flexible space, Share (Copy Link ⇧⌘C, Copy Picture, Save
  Picture…, Reveal in Finder), Details toggle (⌥⌘I).
- **Open Quickly** (⇧⌘O): type a name or id, jump to anything in the project.

## Sidebar

- **Project header**: the project's name. Its menu: Open Folder…, recent projects, Reveal in
  Finder.
- **Places**: one segmented row of icons with tooltips. Parts, Checks, Changes, Guides, Cost,
  Build. Only places the project has anything for.
- **Search** filters the list below.
- **Parts** is a grid of tiles, two across at the default width, in sections: the roots
  first, then by kind (Assemblies, Made, Bought, Tools) for a project with a catalog, or by
  folder without one. A tile is a thumbnail on the stage colour (4:3, 8 pt corners), the name
  (two lines at most), and the id in small monospaced digits. A small printer glyph marks a
  part that has a print; a red dot marks one with a failing check. A list layout with small
  thumbnails is the alternative (View menu).
- **Checks**: rows with a pass, fail or could-not-measure mark, the name, and the measured
  value. Failing first.
- **Changes**: rows with the before and after thumbnails, the title and the date, newest
  first. Models that changed on disk since the app last looked come first, as "Just now".
- **Guides**: cover tiles.
- **Cost** and **Build**: their sections, and the parts that can be built.
- **Footer**: the agent connection, as one quiet row: a dot and "Agents on" or "Agents off".
  It opens the connection popover.

## The stage (3D, Print, Fit)

The model fills the content area edge to edge, under the toolbar's glass.

- **Backdrop**: one studio, in light and dark alike: a slate gradient
  (`#75838B` at the centre top, `#66737A`, `#4F5B62` at the edges), a soft contact shadow under
  the model, feature edges on.
- **Pointer**: drag orbits about +Z. Scroll and pinch zoom toward the pointer. Right-drag,
  ⇧-drag and middle-drag pan. Double-click frames what is under the pointer; on empty space
  it frames everything. (Settings can make two-finger scroll pan.)
- **View cube**, top trailing: click a face, edge or corner to look from there.
- **Floating controls** are glass capsules over the stage, never panels with borders.

### 3D

- **Bottom centre**: Select (Part, Face, Edge), then Section, X-ray, Edges, Rulers.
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

- **The plate** with the toolpaths, coloured by type.
- **Dock**, a glass bar along the bottom: Play, the timeline, elapsed and total time, speed;
  colour by (Type, Height, Speed, Filament); the legend, each entry a switch; **Print**.
- **Layer slider** on the trailing edge.
- **Summary**, top leading: layers, time, filament, material, printer.
- **Print** hands the sliced file to what prints in this shop: the printer app or slicer found
  on the Mac, chosen once, changeable from the button's menu.
- A model with no sliced file says so and offers to open it in the slicer. A slice older than
  its model says so.

### Fit

- The two parts in two colours, everything else faint.
- **Clearance colours** on the surfaces that meet: cutting in, tight, as meant, loose.
- **Seated / Apart**, and a section through the tightest point.
- **Readout**: least clearance against the range meant, where it is, how far the part can
  travel, and one verdict: Fits, Too tight, Too loose, Cuts in, or Could not measure.
- For a part with several fits, they are listed in Details; any other solid can be chosen to
  check against.

## Details (inspector)

Sections appear only when they have something: identity; the model (file, size, volume,
solids); the selection (its pick text, with Copy); Contains and Used in; Print; Fits;
Documents; More.

## Other places

- **Checks**: the check's statement, what was measured, pass or fail, and the geometry that
  shows it on a stage.
- **Changes**: before and after from the same camera, with a wipe, side by side, and flip.
- **Guides**: the PDF, with page thumbnails.
- **Cost**, **Build**: tables and bars with system type and colours; every part named is a
  link to it.

## Colour and type

- Interface: system colours and materials only; the accent is the person's system accent.
- Stage selection: amber `#FFB224`. Compare: added `#38BDF8`, removed `#FB7C45`. Fit: part A `#4C9AFF`, part B `#F25FAE`. Clearance:
  cutting in `#E5484D`, tight `#F5A524`, as meant `#30A46C`, loose `#8DA4EF`.
- State: system green, red, orange and secondary label.
- Type: the system font. Numbers that line up use monospaced digits; ids use the monospaced
  face one size down. No all-caps labels beyond the system's own section headers.

## First run

A welcome window: Open a Folder…, Open the Sample, recent projects, and "Connect your agent".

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

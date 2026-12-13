# The agent tools

What an agent is offered over MCP, by `bomcad mcp` (stdio, any folder on the Mac) and by the
Mac app's connection (loopback HTTP, only the folders the person has opened in the app). Every
tool only reads; none changes a file or what the app shows. Every tool is also a command of the
`bomcad` command line, asked through the same checks and code ([`listing`](src/lib.rs) is what
the command line makes its commands from), so the two never answer differently.

Each tool takes `project`, the project folder as an absolute path, opened when needed; the
engine reads again whatever changed in it before each answer. `link` and `picture` take a `3d` view's `compare`, `was` and `wipe`
([links](../link/LINKS.md)), so an agent can show a person, or see for itself, what its own change did. `measure`, `link`, `picture` and `pick` take `scene`, one model
file, instead. Paths in replies are from the project root; lengths are millimetres, volumes
mm³, in the world frame with +Z up. Every reply that shows something carries the `link` to it
([links](../link/LINKS.md)), which the person opens when they choose.

| Tool | What it answers |
| --- | --- |
| `project` | What the folder holds: name, id, places, counts, the default scene, every problem with its file and line, and where the checks stand as the engine knows them. |
| `parts` | The parts in the sidebar's sections, kept to those that hold `query`, each with its link. |
| `part` | One part's details (identity, model, contains and used in, print, fits, documents), with a link per view. |
| `bom` | Quantities to make and buy for an assembly, with the link to Materials for that build. Use `quantity` for the build size and `tree` for a nested list. With `plan: true` it answers what a build costs, what stock covers and what to buy: line costs, labor, stock and shortages, the order lines by seller and how many builds the stock on hand makes (`build.plan` in [`API.md`](../service/API.md)). |
| `link` | The link to any view: `3d`, `print`, `fit`, `check`, `change`, `guide` or `parts`, with the camera and how each solid is drawn. |
| `picture` | A PNG of a `3d`, `print` or `fit` view, drawn as the app draws it (a print's toolpaths, a fit's clearance colours, two versions compared), with its link in the caption. |
| `measure` | `info`, `where`, `around`, `features`, `gap`, `overlap`, `move`, `section` and `ray` on a model ([`COMMANDS.md`](../cli/COMMANDS.md)). `gap` and `overlap` take globs as rules files do: `overlap` of `*` and `*` lists every pair that cuts in, worst first. |
| `compare` | What changed in a model since an earlier version the engine keeps (by default the one before its last change): solids that changed shape, were added or removed, or were only re-meshed, whether the shape changed at all (`shape_changed`), volume added and removed to the precision the meshes allow, how far surfaces moved beyond what tessellation explains, the size before and after, in numbers and words, with the link to the compare view; `picture: true` draws that view instead (Difference unless `mode` says Wipe or Flip). |
| `fit` | Check a declared fit against its target, or pass `model` with two solid names in `a` and `b` to measure a pair in that assembly. The reply links to the same pair in Fit. |
| `print` | Layers, time, filament and evidence about whether the slice matches the model. Choose an assembly's `component` by ID or use `solid` to prefer a matching component. A recorded preview has no filament weight. |
| `checks` | Every check (rules, fits, the catalog, prints, solids a bom accounts for) as bomcad measured it in the background, at once, with evidence; `measure: true` measures now and waits. |
| `pick` | What a pasted pick names: the solid, the face, how far, the geometry measured there, and what made it. |
| `reference` | The full text of a format: `project` ([`PROJECT.md`](../project/PROJECT.md)), `costs` (its costs, labor and stock section), `rules`, `links`, `picks`, `requests` ([`API.md`](../service/API.md)). |
| `view_3d` | Opens or updates the interactive 3D MCP App side panel (`ui://bomcad/viewer.html`) for a project model or scene file, with pick mode and a link to Bomcad for Mac. |
| `open_model_file` | Host-invoked custom file viewer (`ui://bomcad/file-viewer.html`) for `.mesh`, `.glb`, and `.stl` files in MCP App hosts (Antigravity, Codex). |
| `viewer_bytes` | App-only helper (`visibility: ["app"]`) that streams base64 geometry bytes to the interactive 3D viewer iframe without storing large payloads in the chat transcript. |
| `erp_overview` | Executive KPIs replayed live from an Enterprise Workspace's `EventStore` and `state/erp_state.json`: stock valuation & 0.00 GL reconciliation, multi-entity consolidated financials, MRP exceptions, ETO earned value, ECOs, SAP anomalies, and statutory compliance pass rate. |
| `erp_configure` | Live 3D geometry-coupled CPQ configurator (for example `VT-MCR` motorized cable reel and other workspace product families): runs declarative constraint solving, Super-BOM / Super-Routing explosion, parametric 3D assembly generation, and real `bomcad-fit` clearance verification. |
| `erp_what_if` | Live isolated branchable MRP + finite-capacity APS what-if simulation (`InMemoryEventStore::fork_from`) returning exact `MrpDiff` shortages, delayed root orders, spend delta, and work-center capacity bottlenecks. |
| `erp_atp` | Live multi-plant Available-to-Promise / Capable-to-Promise (`evaluate_atp_ctp`) across all plants, live StockLedger unrestricted stock, scheduled receipts, and intercompany STO transfer lanes. |
| `erp_pick_spare` | Read-only 3D-solid-pick spare-parts resolver walking multi-hop ECO supersession chains and required retrofit adapter kits on a shipped `InstalledAsset` to build a priced spare-parts quote (`4200`). |
| `erp_reconcile_hsm` | Live strictly read-only reconciliation of a Tier 1 hardware-studio ledger checkout into an isolated temporary event store verifying acyclic BOM integrity and exact-cent spend reconciliation. |
| `erp_copilot_shortage` | Live read-only Shortage / Reschedule + 3D Substitute Fit Copilot running branchable MRP What-If simulations and real `bomcad-fit` 3D clearance/interference checks in an isolated fork to return draft proposals and 3D fit evidence. |
| `erp_copilot_invoice_match` | Live read-only XML / EDI / IDoc Supplier Invoice 3-Way Match Copilot validating XRechnung UBL 2.1, SAT CFDI 4.0, ANSI X12 `810`, or SAP IDoc `INVOIC02` payloads against workspace Purchase Orders and Goods Receipts in an isolated fork. |
| `erp_copilot_sap_repair` | Live read-only SAP S/4HANA + Business One Dirty-Data Repair Copilot auditing workspace SAP extracts and synthesizing human-approval-gated repair proposals in an isolated fork. |
| `erp_approval_queue` | Inspects all `pending_approval`, `approved`, `executed`, and `rejected` autonomous ERP copilot proposals replayed live from a workspace's `EventStore` with RBAC metadata and evidence. |

A failed call is a tool error whose first line says what happened and whose second says what to
do, with the nearest names when a name found nothing. An argument a tool does not take, or of
the wrong type, is refused by name before the tool runs.

The text an agent reads when it connects is [`INSTRUCTIONS`](src/lib.rs).

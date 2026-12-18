# AI assistant tools

An AI assistant connected to Bomcad gets 61 tools. 50 of them only read. The other 11, each named
`propose_…`, draft a change and leave it in Pending Review. Nothing reaches the books, the orders or
the stock until a person approves it there.

An assistant connects in one of two ways:

- **`bomcad mcp`**: the assistant starts it and talks to it over standard input and output. It can
  read any project folder or company folder you point it at.
- **Bomcad for Mac**: **Settings › Agents** connects an assistant to the app. It answers only about
  the folders open in the app.

## What each tool reads

Every path is absolute.

- **A CAD project or model.** `project`, `parts`, `part`, `bom`, `link`, `picture`, `measure`,
  `compare`, `fit`, `print`, `checks`, `pick`, `view_3d`, `open_model_file`, `viewer_bytes` and
  `cnc_analyze_part` take one of two places:
  - `project`: the folder holding `bomcad.toml` or the model files.
  - `scene`: one model file (`.mesh`, `.step`, `.stp`, `.glb`, `.gltf`, `.stl`, `.3mf` or `.obj`).

  `cnc_analyze_gcode` takes `path`, an NC program, or the program itself as `gcode`. Every answer
  reads the files as they are now:
  - Paths are given from the project folder.
  - Lengths are in millimetres and volumes in mm³, with +Z up.
  - Every answer about something you can look at carries a `link` that opens it in Bomcad (see
    [Links](../link/LINKS.md)).
- **A company.** The `books_…` tools, `master_search`, `proposals_list`, the `propose_…` tools,
  `remnants_list`, `work_order_costing`, `quality_coc_status`, `eco_blast_radius`, the `mrp_…` and
  `hana_…` tools, and the `erp_…` tools that read a company take `tenant_dir`. That is the
  company's folder on the server, which holds its `workspace.sqlite`. Add `company` when the folder
  holds more than one company. The folder is in one of two places:
  - `<workspace>/.bomcad/tenants/<slug>`, for a server started with
    `bomcad serve --workspace <workspace>`.
  - `$BOMCAD_DATA_DIR/tenants/<slug>`, for a server given `BOMCAD_DATA_DIR`.
- **A Books company of its own.** The `books_…` tools also take `vault_path`, the folder of a Books
  company kept apart from a server.
- **Nothing.** `quote_matrix_evaluate`, `erp_configure` and `reference` need no folder.

## The same answers on the command line

The 13 CAD tools are also `bomcad` commands of the same name: `bomcad part`, `bomcad bom` and the
rest give the same answers. The command line also measures a model directly, with `bomcad gap`,
`bomcad overlap`, `bomcad section` and more (see [Command line](../cli/COMMANDS.md)). The other 48
tools are for assistants only.

## CAD projects and models (13 tools)

| Tool | What it answers |
| --- | --- |
| `project` | What the folder holds: name, id, places, counts, the default scene, every problem with its file and line, and where its checks stood when last measured. |
| `parts` | The parts in the sidebar's sections, or those matching `query`, each with its link. |
| `part` | One part: what it is, its model, what it contains and where it is used, its print, fits and documents, with a link to each view. |
| `bom` | What to make and buy for an assembly, with the link to it in Materials. `quantity` sets the build size and `tree` nests the list. With `plan: true`: what the build costs, the labor it takes, what stock covers, what is short, what to order from each seller, and how many can be built. |
| `link` | The link to any view (`3d`, `print`, `fit`, `check`, `change`, `guide` or `parts`), with the camera and how each solid is drawn. |
| `picture` | A PNG of a `3d`, `print` or `fit` view drawn as the app draws it: toolpaths, clearance colours, or two versions compared. Its link is in the caption. |
| `measure` | `info`, `where`, `around`, `features`, `gap`, `overlap`, `move`, `section` and `ray` on a model (see [Command line](../cli/COMMANDS.md)). `gap` and `overlap` take `*` and `?`: `overlap` of `*` and `*` lists every pair that collides, worst first. |
| `compare` | What changed in a model since a version Bomcad kept (the previous one unless you name another): which solids changed, appeared or went, which were only re-meshed, the volume added and removed, how far surfaces moved, and the bounds before and after. It hands back the compare link, and with `picture: true` draws it as a difference, a wipe or a flip. |
| `fit` | Checks a declared fit against what it should be, or measures two solids `a` and `b` in a `model`, with the link to the same pair in Fit. |
| `print` | A print's layers, time and filament, and whether the slice matches the model. `component` picks an assembly's part by id, or `solid` the part that holds that solid. |
| `checks` | Every check (rules, fits, the catalog, prints, and solids a bill of materials names) as last measured, with the evidence. `measure: true` measures them now and waits. |
| `pick` | What a pasted pick names: the solid, the face, how far away, its measured shape, and what in the CAD file made it. |
| `reference` | The full text of a format, for writing a project's files: `project` ([Project folders](../project/PROJECT.md)), `costs`, `rules`, `links`, `picks` or `requests`. |

## The 3D viewer beside the conversation (3 tools)

| Tool | What it does |
| --- | --- |
| `view_3d` | Opens or updates the 3D viewer beside the conversation for a project's model or a model file. The person can pick faces there, and the viewer links to Bomcad for Mac. |
| `open_model_file` | Opens a `.mesh`, `.glb` or `.stl` file in the 3D viewer, in assistants that open files in viewers (Antigravity, Codex). |
| `viewer_bytes` | Hands the viewer the model's geometry so the model never fills the conversation. The viewer calls it; the assistant does not. |

## Machining, job cost, quality and change impact (7 tools)

| Tool | What it answers |
| --- | --- |
| `cnc_analyze_part` | How a part machines: the bar or billet to cut it from, its holes and pockets, how its material cuts (`6061-T6`, `7075-T6`, `316L`, `17-4PH`, `4140`, `Ti-6Al-4V`, `Inconel 718` and more), and the cycle time of turned parts. |
| `cnc_analyze_gcode` | What a Fanuc, Haas, Mazak or Siemens program does: its tools, spindle speeds, feeds and depths, rapid and cutting distances, its cycle time, and whether it was made from the model as it is now. |
| `remnants_list` | Bar-stock remnants on hand: usable length left, saw kerf, value, heat number, rack, mill test report and DFARS standing. |
| `quote_matrix_evaluate` | A machining job priced at several quantities, each on its own: setup, programming and first-article costs spread over the quantity, attended and unattended spindle rates, tooling, outside-processing minimums, scrap and the margin you aim for. |
| `work_order_costing` | A work order's actual cost against its quote: material less remnant credits, setup and run labor, machine overhead, unattended hours, outside processing, scrap, tooling, the shop rate it came to, and each variance. |
| `quality_coc_status` | Whether a certificate of conformance can be issued: the inspections, calibrated gauges and nonconformances behind it, or what is missing or failed. |
| `eco_blast_radius` | What an engineering change reaches: work in progress at each operation, parts that can no longer be machined to the new design, what is scrapped, the price of the change order to the customer, and what to do with each. |

## Planning and operations (12 tools)

| Tool | What it answers |
| --- | --- |
| `mrp_md04` | A part's stock and requirements at each plant (SAP's MD04): planned orders and the exceptions planning raised. |
| `mrp_md07` | Planning exceptions across parts (SAP's MD07) and how each was handled, by plant and planner. |
| `mrp_pegging` | The sales orders, projects or forecasts a purchase order, work order, transfer or planned order serves, followed up every level. |
| `erp_overview` | A company at a glance: stock value, how many records of each kind, Books figures, planning exceptions, quality counts, open proposals and the SAP sandbox's state. |
| `erp_configure` | A product configured from its options (the samples' `VT-MCR` and `HSM-CFG`): the option rules checked, its bill of materials and routing, its 3D assembly built, and the assembly's clearances checked. |
| `erp_what_if` | Planning run on a copy of the company with a change made: the shortages, late orders, spending and busy work centers it causes. The company itself is untouched. |
| `erp_atp` | When an order can be promised: from stock that is free, receipts on the way and transfers between plants, or from what can be built in time (available- and capable-to-promise). |
| `erp_reconcile_hsm` | Checks a hardware studio's ledger folder without changing it: that no bill of materials contains itself, and that spending adds up to the cent. |
| `erp_copilot_shortage` | For a shortage, the reschedules that would cover it and the substitute parts that fit in 3D, tried on a copy of the company. |
| `erp_copilot_invoice_match` | A supplier's electronic invoice (XRechnung UBL 2.1, CFDI 4.0, X12 `810` or SAP IDoc `INVOIC02`) matched against its purchase order and what was received. |
| `erp_copilot_sap_repair` | Bad records in SAP S/4HANA and Business One extracts, with the repairs drafted for a person to approve. |
| `erp_approval_queue` | Proposals waiting, approved, carried out or rejected, with who may approve each and the evidence behind it. |

## Books and company records (11 tools)

| Tool | What it answers |
| --- | --- |
| `books_summary` | A Books company at a glance: its profile, bank and card balances, what customers owe and what is owed to vendors by age (tied to the ledger), uncategorized bank lines, receipts waiting, and which periods are open. |
| `books_statements` | Profit and loss on a cash or accrual basis, the balance sheet, cash flow for each bank account (tied to the ledger) and the trial balance, for any dates. |
| `books_dimension_pnl` | Profit and loss by `enterprise`, `job_id`, `property_id`, `cost_center`, `class`, `field_tract`, `crew_id` or `wbs`, on a cash or accrual basis. |
| `books_stock` | Stock on hand valued first in, first out, by lot, with work in progress and remnants, tied to the ledger's inventory accounts. |
| `books_invoices` | Customer invoices and estimates (quantity-break quotes included), with what is open and overdue, tied to accounts receivable. |
| `books_bills` | Vendor bills, with what is open and overdue, tied to accounts payable. |
| `books_bank_lines` | Imported bank and card lines, matched or not, with the category each payee rule suggests. |
| `books_1099` | Which vendors cross the 1099-NEC or 1099-MISC threshold in a tax year, leaving out card payments (reported on 1099-K) and exempt corporations. |
| `books_job_profitability` | Profit on each recurring route and job: revenue, crew labor, mileage, materials and margin. |
| `master_search` | A company's records found by name or number, in one kind or all 21: `company`, `plant`, `warehouse_bin`, `customer`, `vendor`, `item`, `service_item`, `bom`, `routing`, `work_center`, `sales_order`, `quote_estimate`, `work_order`, `purchase_order`, `purchase_requisition`, `planned_order`, `fixed_asset`, `loan`, `tax_profile`, `recurring_schedule` and `bank_connection`. |
| `proposals_list` | Proposals in Pending Review, and those approved, rejected or carried out. |

## The SAP sandbox (4 tools)

| Tool | What it answers |
| --- | --- |
| `hana_coverage` | How much of an SAP system the sandbox copy holds, what was left out for privacy or policy, whether its ledgers (`0L`, `2L`) balance and its stock values (`MBEW`) tie out, which other SAP clients (`MANDT`) were left out, and up to 100 rows of each custom `Z*` table. |
| `hana_lineage` | For a record or an SAP table, the SAP column each value came from, custom `ZZ_*` fields included. |
| `hana_search_extensions` | Every custom `ZZ_*` field and `Z*` table row carried over from SAP, searched by their text. |
| `hana_compare_source` | The company's ledger, purchase orders, sales orders and stock compared with the SAP copy they came from. |

## Changes a person approves (11 `propose_…` tools)

Each `propose_…` tool checks its draft first, and drafts nothing when a check fails. A draft that
passes waits in Pending Review with a link that opens it there, and a person approves it with one
click.

| Tool | What it drafts |
| --- | --- |
| `propose_bank_categorizations` | Categories for bank and card lines, whole or split, checked against active accounts, lines not yet matched, and totals to the cent. |
| `propose_vendor_bill` | A vendor bill, for example from a supplier's invoice or receipt, checked for its totals, active accounts, an open period and duplicates. |
| `propose_quote` | A customer quote, standard or priced at several quantities, checked for distinct quantities, rates and revenue accounts. |
| `propose_batch_invoices` | Invoices for a run of recurring service visits, checked for rates, an open period, and visits already billed. |
| `propose_journal` | A journal entry, a CPA's year-end adjustment included. Refused when debits and credits differ, or when it posts to inventory accounts (`1300` to `1390`), an inactive account or a closed period. |
| `propose_po` | A purchase order with unit costs to six decimal places, and estimated freight, duty and handling when given. Approved, it is the same purchase order Purchasing and Money Out show, and its receipt is what the supplier's bill matches. |
| `propose_build` | A build of a manufactured part: approved, it completes the work order, creating one first when there is none, uses up the parts its bill of materials lists, and shelves each unit under its own serial number when serial numbers are given. Checked for the units, one serial per unit, the work order's part, and what stock covers today. |
| `propose_eco` | An engineering change: the new revision, the bill of materials changes, and 3D clearance and shape checks when asked. Refused when parts collide. |
| `propose_mrp_reschedule` | Moving or cancelling a purchase order, or moving a work order, as planning suggests, checked against the orders as they stand. |
| `propose_stock_transfer` | Stock moved between plants, checked against what the sending plant has free (project stock excluded). Refused when it is short. |
| `propose_bom_substitute` | One part swapped for another in a bill of materials, checked by 3D clearance or measured gaps. Refused when they collide. |

## When a tool can't answer

A failed call says what happened on its first line and what to do next on its second, with the
nearest names when a name matched nothing. An argument a tool does not take is refused before it
runs.

When an assistant connects, Bomcad tells it how to use these tools:
- where projects and companies are found;
- to hand the person links rather than describe a view;
- that a `propose_…` draft waits for a person.

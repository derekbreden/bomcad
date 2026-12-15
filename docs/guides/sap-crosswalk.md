# SAP crosswalk

Where the SAP S/4HANA transactions and Business One screens you use are in Bomcad. Bomcad names its screens in plain English, and it can show the SAP codes beside them.

## Show the codes in Bomcad

1. Click your initials at the top right.
2. Turn on **Show SAP transaction codes**. The codes appear beside the screen names, in search, and on the BOM, change, pricing and quality screens.
3. Press **`⌘K`** (**`Ctrl+K`** on Windows) and type a code, such as `MD04` or `VA01`, to go straight to its screen.

## Organization, master data & access

| Business task | SAP S/4HANA | SAP Business One | Where it lives in Bomcad |
| --- | --- | --- | --- |
| Company setup & currencies | `T001` / `OX02` | Company Details (`OADM`) | Top-left workspace switcher & **Books → Overview** |
| Plants, warehouses & locations | `T001W` / `OX10` | Warehouses (`OWHS`) | **Operations → Master Data** & plant selector |
| Material master create / edit / display | `MM01` / `MM02` / `MM03` | Item Master Data (`OITM`) | **Operations → Master Data** (`MM02`) & **Engineering → Parts & 3D** |
| Users, roles & permissions | `SU01` / `PFCG` | Users & Authorizations | **Account & access**, in the menu under your initials (10 roles) |
| Audit log & change history | `CDHDR` / `CDPOS` | History Log (`ADOC`) | The history on each record: an order's audit trail, a customer's credit history in **Customer 360**, and **Parts & Inventory → Stock Movements** |

## Engineering, 3D CAD, BOMs & ECOs

| Business task | SAP S/4HANA | SAP Business One | Where it lives in Bomcad |
| --- | --- | --- | --- |
| CAD viewer, drawings & document vault | `CV01N` / `CV03N` | Attachments | **Engineering → Parts & 3D** (3D model viewer & **Drawings & Vault**) |
| Multi-level bill of materials | `CS01` / `CS03` / `CS12` | Bill of Materials (`OITT`) | **Engineering → Materials & BOM** |
| Where-used & revision impact | `CS15` | Where-Used Report | **Engineering → Materials & BOM** & **Changes & ECO** |
| Engineering change orders & CCB sign-off | `CC01` / `CC02` / `CC03` | Manual revision notes | **Engineering → Changes & ECO** |
| Clearance checks & 3D print estimates | External CAD tool | External CAD tool | **Engineering → Fit & Checks** and **CNC & 3D Print** |

## Planning, purchasing, inventory & shop floor

| Business task | SAP S/4HANA | SAP Business One | Where it lives in Bomcad |
| --- | --- | --- | --- |
| Material requirements planning & shortages | `MD01N` / `MD04` / `MD07` | MRP Wizard (`OMRP`) | **Operations → Planning & MRP** |
| Purchase requisitions & Non-Stock PRs | `ME51N` / `ME53N` | Purchase Request (`OPRQ`) | **Operations → Purchasing** (`Non-Stock PR`) |
| Purchase orders & PO expediting | `ME21N` / `ME23N` | Purchase Order (`OPOR`) | **Operations → Purchasing** |
| Stock overview across plants & quarantine | `MMBE` / `MARD` | Item Warehouse Info (`OITW`) | **Operations → Parts & Inventory** |
| Goods receipt, issue, transfer & scrap | `MIGO` (`101` / `261` / `301` / `322` / `551`) | GRPO / Goods Issue / Transfer | **Operations → Parts & Inventory** & **Work Orders & Shop** |
| Production orders & shop floor travelers | `CO01` / `COHV` / `CM25` | Production Order (`OWOR`) | **Operations → Work Orders & Shop** |
| Quality inspection lots, NCRs, CAPAs & certs | `QA32` / `QM01` / `QC20` | External QMS | **Operations → Quality & Certs** |
| Cross-department holds & approvals | `VKM3` / Workflow inbox | Alerts & Approvals | **Operations → Escalations** & **Approvals** |
| Engineering & shop sprint tasks | External tracker | External tracker | **Operations → Issues** |

## Sales, CRM, pricing & 3D configurator

| Business task | SAP S/4HANA | SAP Business One | Where it lives in Bomcad |
| --- | --- | --- | --- |
| Customer accounts & contacts | `BP` / `XD03` | Business Partner Master (`OCRD`) | **Operations → Sales & Orders → Customer 360** |
| Price lists, volume breaks & margin floors | `VK11` / `VK13` | Price Lists (`OPLN`) | **Operations → Sales & Orders → Price Lists** |
| Variant configuration & 3D CPQ | `CU41` / `CU50` / `AVC` | External CPQ add-on | **Operations → Sales & Orders → Configurator** |
| Quotes, sales orders & blocked orders | `VA21` / `VA01` / `VA05` | Sales Quotation / Order (`OQUT` / `ORDR`) | **Operations → Sales & Orders** |
| Multi-plant availability check (ATP) | `CO09` | Available-to-Promise | **Check availability** inside **Operations → Sales & Orders** |
| Recurring service routes & batch billing | External field tool | Recurring Transactions | **Books → Money In** |

## Accounting, checkbook & tax reporting

| Business task | SAP S/4HANA | SAP Business One | Where it lives in Bomcad |
| --- | --- | --- | --- |
| Daily checkbook, bank CSV & reconciliation | `FF67` / `FEBAN` | Bank Statements & Reconciliation | **Books → Checkbook & Bank** |
| Customer invoices & receivables | `VF01` / `FBL5N` | A/R Invoice (`OINV`) | **Books → Money In** |
| Vendor bills, 3-way match & payables | `MIRO` / `FBL1N` | A/P Invoice (`OPCH`) | **Books → Money Out** |
| General ledger, P&L, Balance Sheet & CPA export | `FB50` / `FBL3N` / `F.01` | Financial Reports | **Books → Reports & CPA** |
| Fixed assets, depreciation & equipment loans | `AS01` / `AFAB` | Fixed Assets | **Books → Assets, Loans & Tax** |
| Moving data in | `LTMC` / Migration Cockpit | Data Transfer Workbench | **Operations → Integrations & Import** (SAP migration templates, parts, BOMs, and stock) |

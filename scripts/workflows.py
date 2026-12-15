"""Examples a visitor can open in a studio, and the records each example follows."""

from typing import NamedTuple


class Studio(NamedTuple):
    name: str
    task: str
    company: str
    route: str
    action: str
    pitch: str
    title: str
    # Each entry names a screen, a tab and the decision shown on that tab.
    scenes: tuple[tuple[str, str, str], ...]
    reading: tuple[tuple[str, str], ...]


STUDIOS = {
    "bom": Studio(
        "BOM", "Cost a build", "Sunpulse Telemetry", "engineering/materials", "Cost a monitor",
        "See what goes into an assembly, what each part costs and how many units your stock will cover.",
        "Bill of materials software for assembly costing and stock checks",
        (
            ("assembly", "One assembly", "A $46.50 core and a $9.75 clamp put the Ranch Water Monitor at $56.25 in materials."),
            ("assembly-run", "A run of 50", "Three mainboards are available for this build. With 15 held as safety stock, Sunpulse needs another 47."),
            ("assembly-uses", "Where used", "Follow the mainboard up through the sealed core to the finished monitor before changing suppliers."),
        ),
        (("samples/#midwest", "Engineering changes at Midwest"), ("reference/sap-crosswalk/#engineering-3d-cad-boms--ecos", "BOMs and change orders in SAP")),
    ),
    "cad": Studio(
        "CAD", "Open a model", "Sunpulse Telemetry", "engineering/parts", "Open a 3D model",
        "Open a STEP file on this device, pick out a part and check its dimensions. Explore a sample assembly and its parts list.",
        "3D CAD viewer for parts, drawings and assemblies",
        (
            ("eng-3d-studio", "Model", "Start with the assembled monitor. Orbit around the mounting plate to see how the pump sits under the cover."),
            ("cad-step", "Your STEP file", "Choose Open model in the browser. The file stays on your device. Try the practice bracket if you don’t have a file handy."),
            ("cad-bracket", "Part", "Pick the bracket in the parts list. Switch to millimeters to compare its size with a supplier’s drawing."),
            ("cad-bom", "Parts list", "Open the BOM beside the design. The sealed core and clamp each appear once in the finished unit."),
        ),
        (("reference/formats/", "Export from SolidWorks"), ("reference/fit/", "Check a fit"), ("reference/print/", "Estimate a 3D print")),
    ),
    "books": Studio(
        "Books", "Balance the books", "Cedar Ridge Orchard", "books/banking", "Open the checkbook",
        "Enter a check or deposit, match it to the bank and follow the money all the way to your year-end reports.",
        "Checkbook software, bank reconciliation and farm bookkeeping",
        (
            ("books-checkbook", "Checkbook", "Open Farm Checking to see the balance after every check, deposit and loan payment."),
            ("books-deposit", "Deposit", "Enter a $425 grain sale and tag it to corn. One deposit can cover several income accounts."),
            ("books-reconcile", "Reconcile", "In the installed app, enter the ending balance from a statement. Mark each matching item and watch the difference change."),
            ("books-reports", "Schedule F", "Review gross income, expenses and net profit. Open an account to see the entries behind a figure."),
        ),
        (("reference/quickbooks-pcmars/", "Bring in QuickBooks or PcMars records"), ("samples/#sparkline", "Invoice a week of service calls")),
    ),
    "work": Studio(
        "Work", "Track jobs & issues", "Sparkline Exterior", "work/jobs", "Open the schedule",
        "Schedule a crew and bill for each visit. For a software team, follow bugs from the first report through review and release.",
        "Job scheduling, project management and issue tracking",
        (
            ("jobs", "Jobs", "Check the next visit, the crew and the price you agreed with the customer."),
            ("work-calendar", "Calendar", "Pick a day and a crew. If the weather turns, move the affected visits together."),
            ("work-issues", "Field issues", "Open the issue holding up a visit. The crew can see the problem and who is following up."),
            ("jobs-ready", "To invoice", "A completed visit appears under To invoice. Check the agreed price before you open the draft."),
            ("work-invoice", "Draft", "Willow Court’s bill carries the $185 price and the visit date from the job. Check the due date before posting it to Books."),
            ("software-board", "Software issues", "Two customers reported the same bug. Check who’s fixing it and which tests depend on the fix before Friday’s release."),
        ),
        (("samples/#redstone", "Inspect a machined part"), ("samples/#sparkline", "Review the week’s invoices")),
    ),
    "inventory": Studio(
        "Inventory", "Check stock", "Midwest Hydraulic Controls", "operations/inventory", "Look up stock",
        "Check a shelf, find parts at another location and decide whether to transfer, buy or make more.",
        "Parts inventory, purchasing and material requirements planning",
        (
            ("ops-inventory", "Stock", "Find the spool cores at both plants. Compare what’s on hand with what the other plant can spare."),
            ("ops-planning", "Shortages", "See which builds need parts and the quantities planning suggests buying or making."),
            ("ops-purchasing", "Purchasing", "In the installed app, check an open purchase order for the supplier, delivery date and quantity still due."),
        ),
        (("reference/sap-crosswalk/#planning-purchasing-inventory--shop-floor", "Find a planning or purchasing transaction from SAP"), ("samples/#midwest", "See both of Midwest’s plants")),
    ),
    "orders": Studio(
        "Orders", "Take an order", "Midwest Hydraulic Controls", "operations/orders", "Open sales orders",
        "Take an order, check what can ship and agree on delivery dates while the customer is still on the phone.",
        "Sales order management and delivery scheduling",
        (
            ("sales-list", "Orders", "Northstar’s order for 30 valves is worth $17,700. Open the row to see what’s holding it up."),
            ("sales-orders", "Availability", "Milwaukee has 14 valves on hand and 12 more in production. Four still need a plan."),
            ("sales-split", "Split delivery", "In the installed app, separate what can ship first from the balance. Keep each quantity beside its promised date."),
        ),
        (("reference/sap-crosswalk/#sales-crm-pricing--3d-configurator", "Find sales screens from SAP"), ("samples/#midwest", "Follow the order into the shop")),
    ),
    "quotes": Studio(
        "Quotes", "Price a job", "Midwest Hydraulic Controls", "operations/quotes", "Start a quote",
        "Price a customer’s request, compare quantities and keep the quote with the order it becomes.",
        "Quoting software for sales and manufacturing",
        (
            ("quotes", "Quotes", "Start a quote from scratch, a customer inquiry, a spreadsheet or a design."),
            ("quote-draft", "Line items", "Choose a customer, add the valve and compare the unit price with the total for the order."),
            ("quote-review", "Review", "Check the quote as Northstar will see it. Your internal cost and margin stay off the customer’s copy."),
            ("sales-configurator", "Design", "In the installed app, choose the options for a product and review the design before quoting it."),
        ),
        (("samples/#redstone", "Inside a machine shop"), ("reference/sap-crosswalk/#sales-crm-pricing--3d-configurator", "Find pricing screens from SAP")),
    ),
}


class Workflow(NamedTuple):
    studio: str
    title: str
    heading: str
    summary: str
    keywords: str
    steps: tuple[tuple[str, str, str], ...]
    route: str = ""
    action: str = ""
    start: str = ""


WORKFLOWS = {
    "assembly-costing": Workflow(
        "bom", "Assembly costing", "How much for one? How much for 50?",
        "Price a monitor from its bill of materials and find the parts that would hold up a production run.",
        "multi-level cost rollup bom costing parts list kit where used CS12 CS15",
        (
            ("assembly", "Start with the finished unit", "Choose the Ranch Water Monitor, SP-UNIT-01, and enter 1 under Build. The $46.50 sealed core and the $9.75 clamp come to $56.25. The board and enclosure are already part of the core."),
            ("assembly-run", "Change the build to 50", "The materials total is $2,812.50. Look at the mainboard line. Sunpulse has 18, keeps 15 as safety stock and can use three. That leaves 47 to buy."),
            ("assembly-uses", "Trace a replacement", "Choose Where used on the mainboard. A replacement affects the sealed core and the finished monitor. Check the revision and open orders before proposing the change."),
        ),
    ),
    "engineering-change-orders": Workflow(
        "bom", "Engineering change orders", "What does a $2.50 change really cost?",
        "Follow Northstar’s request for port protection from the sales order to the shop. This example uses the change tools in the installed app.",
        "eco ecm revision release approval engineering special request change order drawing parts impact PDM",
        (
            ("sales-orders", "Check the request", "Northstar wants one protective kit for each of its 30 valves. Open the order at Midwest. Check the quantity and delivery date before proposing a revision."),
            ("engineering-change", "Review the revised bill", "In BOM, open Changes & ECO. This example adds one $2.50 kit per valve. Keeping the selling price puts $75 of margin at stake. Check the supplier’s lead time alongside the new date."),
            ("ops-shop", "Find work already under way", "The order already has 12 units in production. Follow the work order to the shop and settle how to handle those units before releasing a new revision."),
        ),
        action="Open Northstar’s order", start="orders",
    ),
    "step-viewer": Workflow(
        "cad", "STEP viewer", "Open a STEP file in your browser",
        "Turn the assembly, isolate a part and read its size in inches or millimeters. Your file stays on this device.",
        "3d cad viewer stp solidworks 3mf gltf obj stl dimensions measurement files AP214 AP242",
        (
            ("cad-step", "Check the whole assembly", "Choose Open model and select a .step or .stp file. The practice bracket has ten solids. Together they measure 120.0 × 80.0 × 59.8 mm."),
            ("cad-step-cover", "Pick the orange cover", "Select the cover to measure it on its own. It’s 50 × 70 mm and 3 mm thick. Switch to inches to check it against a supplier’s drawing. Choose Show all to return to the assembly."),
        ),
        action="Open the STEP viewer",
    ),
    "checkbook": Workflow(
        "books", "Checkbook register", "An ordinary day in the checkbook",
        "Enter a deposit against an income account, check the running balance and reconcile the bank statement.",
        "write checks cheque bookkeeping cash transaction journal reconcile reconciliation bank statement checkbook quickbooks deposit",
        (
            ("books-checkbook", "Find the last transaction", "Open Farm Checking. Each row shows what changed and the balance that followed. Select a payment to see how it was split between accounts."),
            ("books-deposit", "Record a $425 deposit", "Choose Deposit and enter Oak Valley Grain as the payer. Use Grain & Crop Sales, enter $425 and tag the sale to corn. Record the deposit and check that the balance reaches $59,179.05."),
            ("books-reconcile", "Work down the statement", "In the installed app, open Reconcile. Enter the statement date and ending balance, then check off the transactions on the statement. Review any difference before finishing."),
        ),
    ),
    "farm-bookkeeping": Workflow(
        "books", "Farm bookkeeping", "From a tractor payment to Schedule F",
        "Follow the principal and interest on a machinery loan through Cedar Ridge Orchard’s books.",
        "pcmars quickbooks farm accounting tax return interest agriculture loans crop livestock schedule f accountant cpa",
        (
            ("books-checkbook", "Find the machinery payment", "The checking account shows a single $1,322.55 payment. Select the row to see why the loan balance fell by a different amount."),
            ("books-loan", "Read both sides of the split", "Of the $1,322.55 that left checking, $968.38 went to principal and $354.17 to interest. Both entries belong to the same payment."),
            ("books-reports", "Find the interest on the report", "Open Schedule F under Reports. Find the $354.17 on line 21b and select the interest account beside it."),
            ("books-interest", "Trace it back to the checkbook", "The entry shows the full payment and the two amounts it covered. Close it to review the other expenses, then print or export the report for your accountant."),
        ),
    ),
    "job-scheduling": Workflow(
        "work", "Job scheduling", "Who’s due on site today?",
        "Schedule a service call, follow a crew’s progress and find completed visits ready to invoice.",
        "jobs scheduling calendar dispatch schedule field service visit appointments customer work order crew time",
        (
            ("work-calendar", "Check the week", "Open Calendar and choose a crew to see its visits. If rain cancels the morning, select the affected visits and move them to another day."),
            ("jobs", "Check the morning visit", "Willow Court Apartments expects Elena at 9 a.m. The weekly lawn care visit is worth $185. Open it to see why the crew is waiting."),
            ("work-ticket", "Get the crew back in", "Follow the issue from the visit. The customer has replied about the locked gate. Confirm access before resolving the issue, then return to the job."),
            ("jobs-ready", "Review completed work", "When the crew finishes, complete the visit. Open To invoice and check the customer, visit and price before reviewing the draft."),
        ),
    ),
    "software-issues": Workflow(
        "work", "Software issue tracking", "Two customer reports. One bug?",
        "Follow duplicate photos from a support ticket to the team working on Friday’s mobile app release.",
        "jira issues kanban scrum sprint board bug tracker software developer github linear tasks backlog release duplicate ticket project manager",
        (
            ("software-board", "Start with Friday’s release", "The mobile team is fixing photo uploads and offline check-ins. Find the Oakridge report in To do. Another photo bug is already in progress."),
            ("software-duplicate", "Compare the reports", "Oakridge saw two copies of the same photo after a crew lost signal. Leo linked this report to an earlier one. Follow APP-1 under Links."),
            ("software-investigation", "Find the owner", "Maya reproduced the problem on Android. Check what she’s testing and which verification task needs her fix."),
            ("software-backlog", "Decide what can wait", "Open Backlog. Compare Friday’s release with next week’s work. Street search is already planned for next week, while a larger check-in button has no sprint yet."),
        ),
        "work/issues?project=APP", "Open the software board",
    ),
    "issue-tracking": Workflow(
        "work", "Field service issues", "What’s holding up the crew?",
        "Follow a problem from the project board to the customer’s reply and the job that depends on it.",
        "tickets project task kanban board issues service crew visit blocker status tracking work management",
        (
            ("work-issues", "Scan the board", "Open Grounds maintenance. A locked gate, sprinkler heads and a parking question are at different stages. Choose the locked gate."),
            ("work-ticket", "Read the reply", "June Kim says the side gate is unlocked. Check the conversation before marking the issue resolved and leaving a note for the crew."),
            ("work-project", "Look at the whole project", "Open Projects. Check which visits belong to this project and which issues still need attention."),
        ),
        "work/issues?project=SITE", "Open the crew board",
    ),
    "service-invoices": Workflow(
        "work", "Service invoices", "Which visits still need a bill?",
        "Take a $185 visit from the crew schedule to the customer’s bill at Sparkline Exterior.",
        "jobber lawn care route recurring batch billing service jobs invoice field service payment visits",
        (
            ("jobs", "Start with the crew schedule", "Willow Court is on hold. Open the issue to read the customer’s reply. Choose Resolve issue and return to the job."),
            ("work-invoice", "Review the draft", "When the crew finishes, choose Complete visit, then Review draft. Check the date, address and $185 total against the visit, then print the draft."),
            ("example-sparkline", "Bill the week together", "In the installed app, open Money In in Books. Sparkline has four visits totaling $720 ready for Friday billing. Check those visits before creating invoices."),
        ),
    ),
    "parts-inventory": Workflow(
        "inventory", "Parts inventory", "Which shelf has the parts?",
        "Compare stock across two plants and decide whether an existing order or a transfer will cover the gap.",
        "warehouse inventory management available stock check bin receipt parts movement material shelf transfer stock MMBE",
        (
            ("ops-inventory", "Find the spool cores", "Midwest has 46 spool cores across two plants. Milwaukee holds 18 and Stuttgart holds 28. Look at what Stuttgart can spare after its own commitments."),
            ("ops-purchasing", "Check what’s coming in", "The stock list also shows 40 valve body castings on order. In the installed app, open Purchasing to check the order with Great Lakes Forgings before buying more."),
            ("ops-supply", "Look at the dates", "Open Supply & Demand in Planning. Follow each receipt and requirement in date order to see when a part will actually be available."),
        ),
    ),
    "production-planning": Workflow(
        "inventory", "Production planning", "What will hold up the next build?",
        "Use material requirements planning to trace a shortage to its order, then check supply and timing.",
        "MRP production planning controller shortage exception suggested planned orders capacity availability SAP MD04 MD07 safety stock supply demand",
        (
            ("ops-planning", "Find the part at risk", "Look for the finished valve at Milwaukee. The customer needs four more valves. Planning also allows for ten in safety stock, so the suggested build is 14."),
            ("ops-supply", "Trace the demand", "In Supply & Demand, find the sales order and read across to the balance. Compare the requested date with the incoming work order."),
            ("ops-shop", "Check the job in the shop", "Before releasing more work, check the existing build. In the installed app, open Work and find the work order for 12 valves at Milwaukee."),
        ),
        "operations/planning", "Check shortages",
    ),
    "sales-orders": Workflow(
        "orders", "Sales orders", "Can you promise all 30 valves?",
        "Check a customer order against stock and production, then plan a split delivery for the balance.",
        "customer sales orders crm VA01 VA05 ATP shipping split line partial delivery date shortage fulfillment sap",
        (
            ("sales-list", "Find the order", "Northstar Heavy Equipment ordered 30 valves for $17,700. Open the order to see which line is short."),
            ("sales-orders", "Check availability", "Milwaukee has 14 valves on hand. The shop is making another 12 in time for this delivery. Four more valves still need a plan."),
            ("sales-split", "Agree on two dates", "In the installed app, choose Split line. Keep 26 on the first line and put the remaining four on a second line. Give the balance its own requested date after checking the schedule."),
        ),
    ),
    "quoting-software": Workflow(
        "quotes", "Quoting software", "A price for the customer on the phone",
        "Turn a request into a line-by-line quote, check your margin and download the customer’s copy.",
        "make create estimate quote sales proposal price list volume discount quantity break spreadsheet inquiry manufacturing CPQ configure pricing",
        (
            ("quotes", "Choose a starting point", "Start with a blank quote or use a message you’ve received. To follow this example, choose Customer inquiry, then Use example and Review items."),
            ("quote-draft", "Price the line", "Northstar Heavy Equipment wants 30 hydraulic control valves. At $487.60 each, the quote comes to $14,628. Check your margin before reviewing the total."),
            ("quote-review", "Read the customer’s copy", "Download the printable quote. The customer sees quantities and prices. Your margin stays private. In the installed app, save an email draft with the PDF attached."),
        ),
    ),
}

"""Examples a visitor can open in a studio, and the records each example follows."""

from typing import NamedTuple
import json
from pathlib import Path


STARTS = {row["id"]: row for row in json.loads(
    (Path(__file__).resolve().parents[1] / "web/app/src/lib/starts.json").read_text()
)}

COMPANIES = {
    "smb_general": "Willow Spoke Bikes",
    "hardware_d2c": "Sunpulse Telemetry",
    "enterprise_mfg": "Midwest Hydraulic Controls",
    "ag_farm": "Cedar Ridge Orchard",
    "local_service": "Sparkline Exterior",
    "cnc_job_shop": "Redstone Precision",
}


def company(start):
    return COMPANIES[STARTS[start]["sample"]]


def invitation(start):
    studio = STARTS[start]["studio"].lower()
    return "?studio=" + studio + ("&amp;start=" + start if studio != start else "")


def trial(start):
    return "try/" + invitation(start) + "#" + STARTS[start]["route"]


class Studio(NamedTuple):
    name: str
    pitch: str
    title: str
    # Each entry names a screen, a tab and the decision shown on that tab.
    scenes: tuple[tuple[str, str, str], ...]
    reading: tuple[tuple[str, str], ...]


STUDIOS = {
    "bom": Studio(
        "BOM",
        "See what goes into an assembly, what each part costs and how many units your stock will cover.",
        "Bill of materials software for assembly costing and stock checks",
        (
            ("assembly", "One assembly", "A $46.50 core and a $9.75 clamp put the Ranch Water Monitor at $56.25 in materials."),
            ("assembly-run", "A run of 50", "Three mainboards are available for this build. With 15 held as safety stock, Sunpulse needs another 47."),
            ("assembly-uses", "Where used", "Follow the mainboard up through the sealed core to the finished monitor before changing suppliers."),
            ("change", "Change preview", "Try a second sealed core in each monitor. Check the extra cost, shortages and open orders before proposing a revision."),
            ("shop-counter", "Counter sales", "Sell a rear light at a bicycle shop. Cash received, the receipt and the new shelf count all come from the same sale."),
            ("ops-inventory", "Inventory", "Find the spool cores at both plants. Compare what’s on hand with what the other plant can spare."),
            ("ops-planning", "Shortages", "See which builds need parts and the quantities planning suggests buying or making."),
            ("ops-purchasing", "Purchasing", "In the installed app, check an open purchase order for the supplier, delivery date and quantity still due."),
        ),
        (("samples/#midwest", "Engineering changes at Midwest"), ("reference/sap-crosswalk/#engineering-3d-cad-boms--ecos", "BOMs and change orders in SAP")),
    ),
    "cad": Studio(
        "CAD",
        "Design a mounting plate or open an existing 3D model. Move holes, compare revisions and check fit. Try it in your browser with files on this device.",
        "CAD for mounting plates, 3D models, revision comparisons and fit checks",
        (
            ("eng-3d-studio", "Model", "Turn the Ranch Water Monitor over to see the clamp below the sealed core. Its outer mounting holes are 80 mm apart."),
            ("cad-plate", "Design a plate", "Move a hole on the drawing or type its new center. Check the mating pins before handing the shop a STEP solid, a DXF profile and the hole coordinates."),
            ("cad-step", "Your STEP file", "Choose Open model in the browser. The file stays on your device. Try the practice bracket if you don’t have a file handy."),
            ("cad-compare", "Compare revisions", "Choose Compare motor bracket. The carriage moved 14 mm along X and 1.5 mm down. Isolate it with the base plate to see why the new position won’t fit."),
            ("cad-housing", "Part", "Pick the housing in the parts list. Switch to millimeters and check the 110 × 76 mm footprint."),
            ("clearance", "Clearance", "Preview a second core. The two housings sit 4 mm apart at the clamp centers. Try 74 mm between centers to see where they overlap. Save the layout or send the measurement for review."),
            ("cad-bom", "Parts list", "Open the BOM beside the design. The sealed core and clamp each appear once in the finished unit."),
        ),
        (("3d-printing-cost-calculator/", "3D printing cost calculator"), ("reference/formats/", "Export from SolidWorks"), ("reference/fit/", "Check a fit"), ("reference/print/", "3D print file reference")),
    ),
    "shop": Studio(
        "Shop",
        "Run today’s bench, release partial batches to the next op, log downtime reasons, and see live OEE and job margin.",
        "Shop floor MES, job routing, transfer-batch overlap, QA gates and OEE",
        (
            ("ops-shop", "Today’s bench", "See every ready operation on the floor, clock setup or run, pause with structured reasons, and pass completed pieces to the next op."),
            ("cad-adapter-time", "Cycle times & cost", "Compare quoted setup and run time against actual shop floor minutes before the job ships."),
            ("ops-planning", "Shortages & OEE", "Check Availability, Performance, Quality and the Six Big Losses alongside open builds."),
        ),
        (("3d-printing-cost-calculator/", "3D printing cost calculator"), ("batch-traveler/", "Job routing & transfer-batch traveler"), ("oee-calculator/", "OEE & shift loss calculator"), ("samples/#redstone", "Inside a machine shop")),
    ),
    "books": Studio(
        "Books",
        "Enter a check or deposit, match it to the bank and follow the money all the way to your year-end reports.",
        "Checkbook software, bank reconciliation and farm bookkeeping",
        (
            ("books-checkbook", "Checkbook", "Open Farm Checking to see the balance after every check, deposit and loan payment."),
            ("cash-late", "Cash plan", "Try a customer payment arriving two weeks late. Find the first day the farm runs short and see which bills land that week."),
            ("books-deposit", "Deposit", "Enter a $425 grain sale and tag it to corn. One deposit can cover several income accounts."),
            ("books-reconcile", "Match a bank line", "In the desktop app, open Bank feed. If two checks share an amount, use the check numbers to choose which one cleared."),
            ("books-reports", "Schedule F", "Review gross income, expenses and net profit. Open an account to see the entries behind a figure."),
            ("example-sparkline", "Service invoices", "Sparkline’s crew finished four visits worth $720. Open a draft to check the address, work and payment terms."),
        ),
        (("reference/quickbooks-pcmars/", "Bring in QuickBooks or PcMars records"), ("samples/#sparkline", "Invoice a week of service calls")),
    ),
    "tickets": Studio(
        "Tickets",
        "Dispatch a crew, follow a software fix, decide on a purchase or help a customer. See who can act next and what’s waiting on them.",
        "Tickets for service calls, software releases, purchase approvals and support",
        (
            ("jobs", "Crew schedule", "Check the next visit, who’s going and the price the customer agreed to."),
            ("season", "Recurring visits", "The Hendersons need twelve weekly visits. Skip a week, move a rain day and print a fresh schedule for the family."),
            ("work-issues", "Field issues", "Find the locked gate holding up a visit and see who’s following up."),
            ("software-board", "Software bugs", "Two customers reported the same bug. Check who owns the fix and which tests depend on it."),
            ("capital-decision", "Capital requests", "Decide whether to spend $4,800 on a truck lift. After approval, see what the supplier’s new warranty would cost."),
            ("support", "Customer support", "An invoice printed with half an address. Check which release includes the fix and who’s waiting for confirmation."),
        ),
        (("samples/#redstone", "Inspect a machined part"), ("samples/#sparkline", "Review the week’s invoices")),
    ),
    "sales": Studio(
        "Sales",
        "Price a customer’s request, send a quote and check what you can deliver before promising a date.",
        "Sales quotes, orders, stock availability and delivery dates",
        (
            ("sales-list", "Orders", "Northstar’s order for 30 valves is worth $17,700. Open the row to see what’s holding it up."),
            ("sales-orders", "Availability", "Milwaukee has 14 valves on hand and 12 more in production. Four still need a plan."),
            ("sales-split", "Split delivery", "In the installed app, separate what can ship first from the balance. Keep each quantity beside its promised date."),
            ("quotes", "Quotes", "Start a quote from scratch, a customer inquiry, a spreadsheet or a design."),
            ("quote-draft", "Line items", "Choose a customer, add the valve and compare the unit price with the total for the order."),
            ("quote-review", "Review", "Check the quote as Northstar will see it. Your internal cost and margin stay off the customer’s copy."),
            ("sales-configurator", "Design", "In the installed app, choose the options for a product and review the design before quoting it."),
        ),
        (("machining-quote/", "From a flange drawing to a quote"), ("samples/#redstone", "Inside a machine shop"), ("reference/sap-crosswalk/#sales-crm-pricing--3d-configurator", "Pricing and configuration in SAP")),
    ),
}


class Workflow(NamedTuple):
    studio: str
    title: str
    heading: str
    summary: str
    keywords: str
    steps: tuple[tuple[str, str, str], ...]
    start: str = ""
    tool: str = ""
    image: str = ""
    workspace: str = ""


WORKFLOWS = {
    "delivery-check": Workflow(
        "bom", "Check a delivery against a packing slip", "What arrived?",
        "Open a CSV or Excel inventory sheet on your phone or computer. Check for shortages and get updated shelf counts from the quantities in the box.",
        "stock delivery receiving shipment slip shortage on hand inventory count quantities SKU",
        (), start="inventory", tool="delivery-check", image="ops-inventory",
    ),
    "change-preview": Workflow(
        "bom", "Design change", "Check the bracket before building twenty",
        "Move the mounting bracket on a sample Ranch Water Monitor. Check for overlap with the housing and save the change with the material cost for twenty units.",
        "ECO engineering change order clearance test interference check design CAD assembly BOM cost revision quote estimate build shipment margin profit compare",
        (
            ("change", "Add a second core", "Set the batch to 20. Choose the sealed telemetry core and change its quantity to 2. Materials rise by $930. See which parts are short and which orders need review."),
            ("clearance", "Check the two housings", "Choose Check clearance. The clamp holds the cores 80 mm apart, leaving a 4 mm gap between the walls. Try 76 mm to make them touch, then 74 mm to see the overlap. Choose Clamp centers to restore the fit."),
            ("change-price", "Quote $150 each", "Close the model. Set the unit price to $150 and enter a reason for the change. Draft a quote for High Plains Ranch Supply. The customer sees $3,000. Your estimate shows $2,055 for materials, leaving $945 before labor, freight and other costs."),
            ("change-review", "Get approval for revision B", "Review the sample quote. Record it as sent, then record acceptance with PO HPR-834. Send the change for verification. Check the 4 mm gap on the ticket, record verification and approve the revision. Each decision keeps its own note."),
            ("change-build", "Build 20 and keep 15 boards in reserve", "Return to the quote and create the order. You need 40 boards and have 18. Keep the safety stock, set the unit cost to $30 and receive 37 boards. Build the 20 monitors. The original 12 monitors stay on the shelf."),
            ("change-cost", "Where did the $117 saving come from?", "Choose Trace material costs. The quote allowed $1,860 for 40 cores. Their housings and boards cost $150 less at standard rates. Only 22 of the new boards went into this batch, at $1.50 extra each. That used $33 of the saving."),
            ("change-margin", "See what the order earned", "Choose Ship order and confirm the shipment. Open Order margin. Materials cost $1,938, leaving $1,062 of the $3,000 sale before labor and delivery. Record freight to see how much of the $117 saving you keep."),
        ),
        start="change", image="change-mount",
    ),
    "build-priorities": Workflow(
        "bom", "Build priorities", "Who gets the last three boards?",
        "Two jobs need the same part. Try the emergency repair first and see how many monitors you can still build for Oak Valley.",
        "allocate components multiple orders shared inventory assembly shortages parts picking stock safety reserve production schedule",
        (
            ("builds-stock", "Check the morning plan", "Sunpulse has 18 boards and keeps 15 in reserve. The other three go into Oak Valley’s monitors. That leaves none for the two repairs."),
            ("builds-rush", "Move the repair up", "Use the up arrow beside Emergency repair. The shop can start both repairs and one monitor. Two more boards would cover the full list, at an estimated $57."),
            ("builds-whole", "Keep a job together", "Turn off Allow partial builds. The repair can start. Oak Valley waits for all three kits. Print the pick list to see only the parts the shop can use now."),
            ("builds-delivery", "Try the delivery", "Choose Try receipt for the mainboard. Both jobs fit. Return to stock and download the supplier CSV to ask for a price and delivery date. Your costs and customer names stay private."),
        ),
        "builds",
    ),
    "assembly-costing": Workflow(
        "bom", "Bill of materials & shortage calculator", "Check what to buy for any batch",
        "Adjust batch size and reserved stock below, or open your own Excel or CSV parts list — with or without unit prices.",
        "multi-level cost rollup bom costing shortage calculator bill of materials parts list kit reserved stock csv excel quantities where used CS12 CS15",
        (
            ("assembly", "Start with the finished unit", "Choose the Ranch Water Monitor, SP-UNIT-01, and enter 1 under Build. The $46.50 sealed core and the $9.75 clamp come to $56.25. The board and enclosure are already part of the core."),
            ("assembly-run", "Change the build to 50", "The materials total is $2,812.50. Look at the mainboard line. Sunpulse has 18, keeps 15 as safety stock and can use three. That leaves 47 to buy."),
            ("assembly-uses", "Trace a replacement", "Choose Where used on the mainboard. A replacement affects the sealed core and the finished monitor. Check the revision and open orders before proposing the change."),
        ),
        tool="assembly-costing",
    ),
    "oee-calculator": Workflow(
        "shop", "OEE calculator", "OEE & shift loss calculator",
        "Enter planned shift time, downtime, ideal cycle time, output and scrap to see Availability, Performance, Quality and the Six Big Losses.",
        "oee calculator overall equipment effectiveness availability performance quality six big losses downtime scrap shift production",
        (), start="shop-oee", tool="oee-calculator", image="ops-shop",
    ),
    "batch-traveler": Workflow(
        "shop", "Job routing & shop traveler", "Job routing, transfer-batch & shop traveler",
        "Lay out operations, slide the transfer batch to compare sequential vs. overlapped lead time, check quoted job cost, and print a QR shop traveler.",
        "job traveler routing transfer batch send ahead overlap lead time shop floor manufacturing calculator bottleneck pdf qr",
        (), start="shop", tool="batch-traveler", image="ops-shop",
    ),
    "3d-printing-cost-calculator": Workflow(
        "shop", "3D printing cost calculator", "3D printing cost calculator",
        "Price a single 3D print from a .gcode.3mf, .stl, or slicer numbers, or drop a Bambu spools.json or print log folder to track printer hours, filament spend, and part costs locally.",
        "3d printing cost calculator filament spool price bambu lab spools.json 3mf gcode stl printer hours petg pla spend routing manufacturing",
        (), start="shop", tool="3d-printing-cost-calculator", image="ops-shop",
    ),
    "engineering-change-orders": Workflow(
        "bom", "Engineering change order tracker for review", "Check open ECOs before review",
        "See who owes the next review and when. Keep the Jira issue, part, drawing revision, reviewer and review due date in one Excel-ready CSV.",
        "eco ecm tracker spreadsheet revision release approval engineering change order drawing parts Jira SAP PDM",
        (
            ("sales-orders", "Check the request", "Northstar wants one protective kit for each of its 30 valves. Open the order at Midwest. Check the quantity and delivery date before proposing a revision."),
            ("engineering-change", "Review the revised bill", "In BOM, open Changes & ECO. This example adds one $2.50 kit per valve. Keeping the selling price puts $75 of margin at stake. Check the supplier’s lead time alongside the new date."),
            ("ops-shop", "Find work already under way", "The order already has 12 units in production. Follow the work order to the shop and settle how to handle those units before releasing a new revision."),
        ),
        start="sales",
        workspace="engineering/ecos",
    ),
    "step-viewer": Workflow(
        "cad", "Online STEP viewer", "STEP viewer",
        "Turn parts and assemblies in 3D, measure them in inches or millimeters, or export an STL.",
        "3d cad viewer stp step to stl converter export solidworks 3mf gltf obj stl dimensions measurement files AP214 AP242",
        (), tool="step-viewer", image="cad-step",
    ),
    "mounting-plate": Workflow(
        "cad", "Mounting plate designer", "Mounting plate designer",
        "Lay out the holes and download a DXF cut profile, STEP solid, or shop drawing.",
        "mounting plate CAD design maker generator DXF STEP plate hole pattern spacing edge distance bolt circle PCD adapter mating flange pins machine shop dimensions coordinate drilling",
        (), start="plate", tool="mounting-plate", image="cad-plate",
    ),
    "machining-quote": Workflow(
        "cad", "Machine shop quotes", "Price a pump adapter by quantity",
        "Start with the fitted pump adapter. Check the stock blank and price one part, a dozen or fifty. See what the customer gets before recording a purchase order.",
        "machining price estimator machine time shop quote setup run rate cycle time CNC cost per unit BOM order break quantity discount margin tier bulk pump adapter flange bolt pattern",
        (
            ("cad-adapter-stock", "Find the right blank", "The sample opens with Pump adapter Rev B and a matching 160 × 100 × 8 mm blank in 6061-T6. Confirm the stock and choose Preview change."),
            ("cad-adapter-time", "Count setup once", "Give a reason for the change and choose Add machine time. Enter 24 minutes of setup, two minutes per unit and $60 an hour. Twelve blanks cost $120. Machining adds $48. Set the target margin to 30% to quote $240."),
            ("cad-adapter-price", "Compare three quantities", "Choose Compare batches and enter 1, 12 and 50. One adapter carries the whole setup and needs a $51.43 price. At fifty, $17.83 each covers the same margin. The shop will need 38 more blanks before it can build fifty."),
            ("cad-adapter-quote", "Give the customer a choice", "Choose Offer these quantities, select High Plains Ranch Supply and review the quote. The customer sees one price per quantity. Your setup, rate, costs and margin stay private. Mark the sample sent and record acceptance for twelve."),
            ("cad-adapter-sheet", "Make the approved twelve", "Send for verification. Check the pattern, record verification and approve the revision. Return to the quote and create the order. Choose Open approved plate for the hole coordinates, STEP solid and DXF profile tied to this batch."),
            ("cad-adapter-repeat", "What if they want eight more?", "Build the twelve, confirm shipment and choose Quote again. Change the quantity to eight. Setup still takes 24 minutes. The run now takes 16, giving a $21.43 unit price. The original dozen used the last blanks, so check replenishment before promising a date."),
            ("cad-plate-pattern", "Check how the flange fits", "Open the original motor mount. Choose Bolt pattern, then Try a pump flange. The flange turns 90° about its center. Its four 5 mm pins need four new holes, each with 0.25 mm of radial clearance. Choose Use pattern to keep all nine holes, including the center bore."),
        ),
        start="plate",
    ),
    "compare-revisions": Workflow(
        "cad", "Compare CAD revisions", "Will the new position still fit?",
        "Compare STEP, STL or GLB files in their original coordinates. Try the motor bracket below or choose two files of your own. Your files stay on this device.",
        "3d cad compare comparison changes design review diff STEP STP STL GLB solidworks interference collision overlap clearance fit geometry measurements ticket verification correction",
        (
            ("cad-compare", "What moved?", "Choose Compare motor bracket. The ten solids pair by name. The carriage moved 14 mm along X and 1.5 mm down, from orange to blue. With your own files, check the matches and pair any renamed solids you recognize."),
            ("cad-overlap", "Where did the gap go?", "Select the carriage and choose Isolate pair. In revision A the carriage cleared the base plate by 1 mm. Dropping it 1.5 mm puts it 0.5 mm into the plate. The two parts now overlap by 150 mm³."),
            ("cad-thickness", "What changed shape?", "Select the cover. Its footprint stayed at 50 × 70 mm, but it grew from 3 to 3.75 mm thick. That adds 2,625 mm³ of material. Check the drawing for tight tolerances and choose Save report to keep these measurements."),
            ("cad-fit-ticket", "Send the clash to Tickets", "Select the carriage again and choose Request fit review. Keep 1 mm as the minimum, ask the reviewer to keep the thicker cover and choose Create review ticket. The ticket records the two solids, model fingerprints and measurements. The files stay on your device."),
            ("cad-correction", "Does revision C fit?", "Choose Check a correction, then Compare corrected bracket. Revision C keeps the thicker cover and the 14 mm shift. It lifts the carriage 2 mm, leaving a 1.5 mm gap. Enter a note and choose Record verification."),
            ("cad-verified", "Approve the correction", "In the sample you’re also the project lead. Choose Approve revision and record your decision. The ticket keeps all three measurements, the verification and the approval."),
        ),
        start="compare",
    ),
    "cash-plan": Workflow(
        "books", "13-week cash plan", "Will there be enough for payroll?",
        "The farm has $58,754 in checking. A grain buyer needs two more weeks to pay. See what that means for the crew, the seed bill and a parts order.",
        "cash flow cashflow forecast 13 week planning reserve runway payroll budget delayed invoice checkbook money in out bills receivables payables",
        (
            ("cash-dates", "Start with the checkbook", "Oak Valley Grain owes $28,000 on December 21. The farm has three payments to make in six days. Open Cash plan to see each day’s closing balance."),
            ("cash-late", "Give the buyer two more weeks", "Choose Move beside Oak Valley Grain, then Two weeks late. The farm runs short on December 23. By December 29 the gap has grown to $5,895.95."),
            ("cash-parts", "Try another delivery date", "What if the supplier agrees to wait? Move Combine parts to January 7 and choose Update plan. The balance stays positive. The original bill is still due December 23."),
            ("cash-weeks", "Plan the next paydays", "Choose By week to check the low point within each week. Add a payment every week or every two weeks and set a minimum balance. Print the plan to take to a meeting."),
        ),
        "cash",
    ),
    "checkbook": Workflow(
        "books", "Checkbook register and bank CSV matching", "Check your register against the bank",
        "Compare a bank CSV on your computer with the entries you already keep in Bomcad. Review suggested matches and see which lines still need attention.",
        "write checks cheque bookkeeping cash transaction journal reconcile reconciliation bank statement checkbook quickbooks deposit",
        (
            ("books-reconcile", "Two checks for the same amount", "The statement shows check 1425. Both entries are for $127.40. Use the check number to choose the entry before confirming. In the desktop app, open Bank feed and choose Upload OFX / CSV to review your own statement."),
            ("books-matched-check", "Which check still needs to clear?", "After you confirm the match, the register marks check 1425 cleared. Check 1426 stays uncleared until its own bank line arrives."),
            ("books-deposit", "Record a $425 deposit", "Choose Deposit and enter Oak Valley Grain as the payer. Use Grain & Crop Sales, enter $425 and tag the sale to corn. Record the deposit and check that the balance reaches $59,179.05."),
        ),
    ),
    "bank-file-check": Workflow(
        "books", "Compare bank and register files in Excel or CSV", "Which bank and register rows need a look?",
        "Check a bank statement against a register on this device. Match check numbers and amounts, then download the rows to review.",
        "compare bank statement check register csv excel unmatched transactions check number reconciliation two files",
        (), tool="bank-file-check", image="books-reconcile",
    ),
    "supplier-bills": Workflow(
        "books", "Record a supplier bill", "Keep the supplier’s invoice with the bill",
        "Open New bill in your company. Record the supplier’s invoice number, due date and amount. Attach the PDF or photo so you can open it from the saved bill.",
        "supplier invoice vendor bill bill pdf original scan accounts payable expense due date original document",
        (), image="books-checkbook", workspace="books/money-out?tab=bills&new=bill",
    ),
    "farm-bookkeeping": Workflow(
        "books", "Free farm bookkeeping with Schedule F", "From the farm checkbook to Schedule F",
        "Free on your Mac or Windows PC, with no subscription. Try a check for farm and household purchases and see what reaches Schedule F.",
        "pcmars quickbooks farm accounting tax return diesel feed fuel interest agriculture loans crop livestock schedule f accountant cpa",
        (
            ("books-interest", "Check the interest on the report", "Open the interest account on line 21b. See the full tractor payment under Journal lines. Print or export the report for your accountant."),
            ("books-loan", "Read both sides of the split", "Of the $1,322.55 that left checking, $968.38 went to principal and $354.17 to interest. Both entries belong to the same payment."),
            ("farm-mixed-check", "Write a farm-store check", "In Farm Checking, write a $150 check. Split $125 into Feed Purchased and $25 into Owner’s Draw for the household item. Farm Checking drops by the full $150."),
            ("farm-mixed-report", "Find the feed expense on Schedule F", "After you record the sample check, open Schedule F. The feed line shows $125. Open Feed Purchased to see your check."),
        ),
        start="reports",
    ),
    "job-scheduling": Workflow(
        "tickets", "Job scheduling", "Who’s due on site today?",
        "Schedule a service call, follow a crew’s progress and find completed visits ready to invoice.",
        "jobs scheduling calendar dispatch schedule field service visit appointments customer work order crew time",
        (
            ("work-calendar", "Check the week", "Open Calendar and choose a crew to see its visits. If rain cancels the morning, select the affected visits and move them to another day."),
            ("jobs", "Check the morning visit", "Willow Court Apartments expects Elena at 9 a.m. The weekly lawn care visit is worth $185. Open it to see why the crew is waiting."),
            ("work-ticket", "Get the crew back in", "Follow the ticket from the visit. The customer has replied about the locked gate. Confirm access before resolving the ticket, then return to the job."),
            ("jobs-ready", "Review completed work", "When the crew finishes, complete the visit. Open To invoice and check the customer, visit and price before reviewing the draft."),
        ),
    ),
    "recurring-service": Workflow(
        "tickets", "Recurring visits", "Can the crew come a day later?",
        "Plan a season of work. Move a rain day, skip a family vacation and give the customer and crew their own schedules.",
        "recurring visits service agreements contracts recurring jobs route planning dispatch crew lawn care landscaping mowing window cleaning maintenance appointments seasonal scheduling weather rain",
        (
            ("season", "Start with the Hendersons", "Open their weekly mowing agreement. Each visit is $75. Site history shows the work already done at this address. Next week opens the calendar with the upcoming stops."),
            ("season-pause", "Take a week off", "Choose Change visits, then Skip visits. Enter a private reason and select the third visit. It stays in the agreement without putting the crew on the road. If plans change, choose Restore visits."),
            ("season-week", "Who’s going where?", "Open the first visit and choose Calendar, then Week list. Check each day’s addresses and crew. A stop without a crew appears under Unassigned until someone takes it."),
            ("season-move", "Move the first stop out of the rain", "Return to the calendar and filter by North crew. Choose Select scheduled visits and move the stop to the following day. The rest of the season keeps its dates."),
            ("season-route", "Take the route to work", "Choose Weekly route. Check the new day, time and address. The original date travels with the moved stop. Print the route or copy it for the crew."),
            ("season-customer", "Give the family their dates", "Return to Recurring visits and open the Hendersons’ Customer copy. They can see the move and the skipped week. The private reason stays in the office. To continue next season, choose Renew agreement and set the new rate and end date."),
        ),
        start="recurring",
    ),
    "software-issues": Workflow(
        "tickets", "Software issue tracking", "Can QA start yet?",
        "An upload bug cropped up before Friday’s mobile release. Open a waiting QA task and check the status of the fix it depends on.",
        "jira issues kanban scrum sprint board bug tracker software developer github linear tasks backlog release duplicate ticket project manager",
        (
            ("software-board", "Start with Friday’s release", "The mobile team is fixing photo uploads and offline check-ins. Find the Oakridge report in To do. Another photo bug is already in progress."),
            ("software-duplicate", "Compare the reports", "Oakridge saw two copies of the same photo after a crew lost signal. Leo linked this report to an earlier one. Follow APP-1 under Links."),
            ("software-investigation", "Find the owner", "Maya reproduced the problem on Android. Check what she’s testing and which verification task needs her fix."),
            ("software-backlog", "Decide what can wait", "Open Backlog. Compare Friday’s release with next week’s work. Street search is already planned for next week, while a larger check-in button has no sprint yet."),
        ),
        start="software",
    ),
    "issue-tracking": Workflow(
        "tickets", "Field service issues", "What’s holding up the crew?",
        "Follow a problem from the project board to the customer’s reply and the job that depends on it.",
        "tickets project task kanban board issues service crew visit blocker status tracking work management",
        (
            ("work-issues", "Scan the board", "Open Grounds maintenance. A locked gate, sprinkler heads and a parking question are at different stages. Choose the locked gate."),
            ("work-ticket", "Read the reply", "June Kim says the side gate is unlocked. Check the conversation before marking the ticket resolved and leaving a note for the crew."),
            ("work-project", "Look at the whole project", "Open Projects. Check which visits belong to this project and which tickets still need attention."),
        ),
        start="field",
    ),
    "service-invoices": Workflow(
        "books", "Service invoices and unpaid balances", "Invoice the visits your crew finished",
        "Start from completed work, check the amount and payment terms, and review the invoice. Find unpaid balances when you follow up.",
        "jobber lawn care electrician contractor unpaid invoice outstanding balance billing service jobs field service payment visits",
        (
            ("open-service-invoice", "Find the balance for one job", "Open Priya Patel’s visit in the sample and post its $85 invoice. Under Posted invoices you can find it by customer and see the balance and due date."),
            ("example-sparkline", "Bill several visits together", "In the installed app, Friday billing gathers the visits that are ready to bill. Select the work you want to invoice and check the addresses and prices before posting."),
        ),
        start="billing",
    ),
    "invoice-maker": Workflow(
        "books", "Free printable invoice maker", "Invoice maker",
        "Start fresh or turn a saved Bomcad estimate PDF into an invoice. Add any extra work and download the customer PDF without an account.",
        "free invoice maker no sign up printable PDF invoice template electrical electrician contractor labor materials billing finished job phone browser",
        (), start="billing", tool="invoice", image="open-service-invoice",
    ),
    "counter-sales": Workflow(
        "bom", "Counter sales", "Can I ring up a part right from the shelf?",
        "A rider wants a rear light. Take a cash payment, print a gift receipt and find the sale again in Books.",
        "counter sale cash register retail point of sale POS inventory bike shop receipt reprint gift shelf",
        (
            ("shop-shelf", "Find the right light", "Search for Firefly. The front and rear lights sit together. Choose Sell on the $24 rear light. There are four on the shelf."),
            ("shop-counter", "Take $24 in cash", "Keep the quantity at one. Enter 0 for the tax rate in this example, then choose Record cash sale. Three rear lights remain."),
            ("shop-paid", "Leave the price off the gift", "Print a gift receipt for the rider. The receipt number identifies the sale if the light comes back. The buyer’s copy includes the amount paid."),
            ("shop-books", "Find the same sale in Books", "Choose Open in Books. Check the payment, the shelf it came from and the zero balance. Return to Inventory to check the remaining count."),
        ),
        start="counter",
    ),
    "opening-stock": Workflow(
        "bom", "Import opening stock", "Can I start with my inventory spreadsheet?",
        "Turn your stock list into a shelf you can sell from. Try two items from a bike shop or paste your own rows. The browser sample clears on reload.",
        "import inventory spreadsheet parts stock opening balance CSV Excel paste SKU starting quantity unit cost retail prices bins shop register",
        (
            ("opening-sheet", "Start with two rows", "Choose Review example to try four lights and two tubes. For your own list, paste cells with headings or choose a CSV or TSV file. Use one row per new item."),
            ("opening-review", "Check what the shop owns", "Four lights at $13.50 and two tubes at $4.25 put $62.50 on the shelf. In your company, that goes to inventory and opening equity. Use Match columns if a heading needs a different meaning."),
            ("opening-stock", "Find item 0012", "Choose Add 2 items. Search for 0012, including both zeroes. The four amber lights are on the wall, priced at $24 each."),
            ("opening-checkout", "Ring up a light", "Choose Sell. The counter picks up the $24 selling price. The $13.50 cost stays with the stock. In your own company, import your sheet again to keep the items."),
        ),
        start="opening",
    ),
    "parts-inventory": Workflow(
        "bom", "Parts inventory", "See how many parts you can sell",
        "Count what’s on the shelf. See how many you can still promise after you set some aside.",
        "parts inventory spreadsheet replacement count reserve available stock bin receipt material shelf transfer stock MMBE",
        (
            ("ops-inventory", "Find the spool cores", "Midwest has 46 spool cores across two plants. Milwaukee holds 18 and Stuttgart holds 28. Look at what Stuttgart can spare after its own commitments."),
            ("ops-purchasing", "Check what’s coming in", "The stock list also shows 40 valve body castings on order. In the installed app, open Purchasing to check the order with Great Lakes Forgings before buying more."),
            ("ops-supply", "Look at the dates", "Open Supply & Demand in Planning. Follow each receipt and requirement in date order to see when a part will actually be available."),
        ),
        start="inventory",
    ),
    "production-planning": Workflow(
        "bom", "Production planning", "What will hold up the next build?",
        "Use material requirements planning to trace a shortage to its order, then check supply and timing.",
        "MRP production planning controller shortage exception suggested planned orders capacity availability SAP MD04 MD07 safety stock supply demand",
        (
            ("ops-planning", "Find the part at risk", "Look for the finished valve at Milwaukee. The customer needs four more valves. Planning also allows for ten in safety stock, so the suggested build is 14."),
            ("ops-supply", "Trace the demand", "In Supply & Demand, find the sales order and read across to the balance. Compare the requested date with the incoming work order."),
            ("ops-shop", "Check the job in the shop", "Before releasing more work, check the existing build. In the installed app, open Tickets and find the work order for 12 valves at Milwaukee."),
        ),
        start="planning",
    ),
    "sales-orders": Workflow(
        "sales", "Sales orders", "Can you promise all 30 valves?",
        "Check a customer order against stock and production, then plan a split delivery for the balance.",
        "customer sales orders crm VA01 VA05 ATP shipping split line partial delivery date shortage fulfillment sap",
        (
            ("sales-list", "Find the order", "Northstar Heavy Equipment ordered 30 valves for $17,700. Open the order to see which line is short."),
            ("sales-orders", "Check availability", "Milwaukee has 14 valves on hand. The shop is making another 12 in time for this delivery. Four more valves still need a plan."),
            ("sales-split", "Agree on two dates", "In the installed app, choose Split line. Keep 26 on the first line and put the remaining four on a second line. Give the balance its own requested date after checking the schedule."),
        ),
    ),
    "service-calls": Workflow(
        "sales", "Find customers due for service from a spreadsheet", "Who’s due for service?",
        "Use an Excel or CSV list or the customers you’ve already quoted. Choose a job, town and last visit date to make a call list.",
        "annual service reminders repeat customers visits overdue phone list",
        (), start="estimate-billing", tool="service-calls", image="service-quote",
    ),
    "quoting-software": Workflow(
        "sales", "Free printable electrical estimate template", "Electrical estimate",
        "Price labor and materials. Print or download a customer PDF and keep the estimate to revise later.",
        "electrical electrician contractor printable estimate template quote labor materials price request follow up",
        (), start="estimate-billing", tool="estimate", image="service-quote",
    ),
    "capital-requests": Workflow(
        "tickets", "Capital requests", "Check a purchase against your budget",
        "Enter a quote and the money you have available. Save your decision and reason in a file you can reopen.",
        "capex capital expenditure request purchase approvals budget workflow sign off equipment supplier quote",
        (
            ("capital", "Choose what gets funded", "The $4,800 lift and a $2,300 trailer share a $5,000 budget. Buying both would put the team $2,100 over."),
            ("capital-decision", "Decide on the lift", "A rental costs $240 a day. Check Lena’s request and Sam’s budget review. Choose Approve purchase and record why the lift comes first."),
            ("capital-comparison", "Compare Cedar’s new offer", "Onsite installation and a two-year warranty add $125.50. Keep the first approval or withdraw it to review the new terms. The signed original stays in the ticket."),
            ("capital-budget", "Check the budget again", "Save the revised draft and submit it. With $5,000 available, the new $4,925.50 quote would leave $74.50. A fresh budget check is required before a manager can approve it."),
            ("capital-signed", "Keep the signed decision", "Sign off on the new price. Save an internal decision with the budget and reason, or download the signed terms for the supplier."),
        ),
        start="capex", tool="purchase-decision",
    ),
    "customer-support": Workflow(
        "tickets", "Customer support", "Did the customer get the fix?",
        "Got a new reply on an existing ticket? Keep what the customer checked, what they see now, and what to do next.",
        "customer service help desk support ticket incident release delivery response follow up",
        (
            ("support", "Pick up a report", "Find the invoice with the clipped address. Compare it with the scheduling question, which may only need an answer."),
            ("support-delivery", "Check the result", "Record the version the customer has received. Keep the ticket open for follow-up until the customer confirms the printout looks right."),
        ),
        start="support", tool="support-follow-up",
    ),
}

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
        (("reference/formats/", "Export from SolidWorks"), ("reference/fit/", "Check a fit"), ("reference/print/", "Estimate a 3D print")),
    ),
    "books": Studio(
        "Books",
        "Enter a check or deposit, match it to the bank and follow the money all the way to your year-end reports.",
        "Checkbook software, bank reconciliation and farm bookkeeping",
        (
            ("books-checkbook", "Checkbook", "Open Farm Checking to see the balance after every check, deposit and loan payment."),
            ("cash-late", "Cash plan", "Try a customer payment arriving two weeks late. Find the first day the farm runs short and see which bills land that week."),
            ("books-deposit", "Deposit", "Enter a $425 grain sale and tag it to corn. One deposit can cover several income accounts."),
            ("books-reconcile", "Reconcile", "In the installed app, enter the ending balance from a statement. Mark each matching item and watch the difference change."),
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


WORKFLOWS = {
    "change-preview": Workflow(
        "bom", "Design change", "Can we fit a second core and still make money?",
        "High Plains wants 20 Ranch Water Monitors with twice the telemetry hardware. Try the new layout, quote the batch and see what’s left after the goods ship.",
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
        start="change",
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
        start="sales",
    ),
    "step-viewer": Workflow(
        "cad", "STEP viewer", "Open a STEP file in your browser",
        "Turn the assembly, isolate a part and read its size in inches or millimeters. Your file stays on this device.",
        "3d cad viewer stp solidworks 3mf gltf obj stl dimensions measurement files AP214 AP242",
        (
            ("cad-step", "Check the whole assembly", "Choose Open model and select a .step or .stp file. The practice bracket has ten solids. Together they measure 120.0 × 80.0 × 59.8 mm."),
            ("cad-step-cover", "Pick the orange cover", "Select the cover to measure it on its own. It’s 50 × 70 mm and 3 mm thick. Switch to inches to check it against a supplier’s drawing. Choose Show all to return to the assembly."),
        ),
    ),
    "mounting-plate": Workflow(
        "cad", "Mounting plates", "Will the new mounting plate fit?",
        "Design a rectangular plate in your browser. Start with a DXF or use the motor mount below. Check the hole pattern and download the solid, cut profile and shop drawing for free.",
        "mounting plate CAD design maker generator DXF STEP plate hole pattern spacing edge distance bolt circle PCD adapter mating flange pins machine shop dimensions coordinate drilling",
        (
            ("cad-plate", "Start with the bolt pattern", "The 160 × 100 mm plate has four 6.6 mm holes over 6 mm pins. Choose Mating pins to see their positions. For your own DXF, use Open drawing and choose a rectangle with circles. Enter the thickness and check the material."),
            ("cad-plate-pin", "Try moving H1", "Set X to 16.2. The bolt still enters, but the radial gap falls to 0.1 mm. The drawing calls for 0.15 mm, so the plate needs another adjustment. Set X back to 16."),
            ("cad-plate-pattern", "Adapt the plate to a pump flange", "Choose Bolt pattern. Enter a pitch circle or open the pump flange DXF under Mating drawing. Rotate it 90° and set the pin diameter to 5 mm. Four holes line up with 0.25 mm of radial clearance. Choose Use pattern to keep them, or Back to plate to try the cable hole instead."),
            ("cad-plate-revise", "Add a cable hole", "Choose Add hole, click the plate and set H6 to X 42, Y 40, diameter 9. Change Rev to B. Or open the revision B design file above. A teammate or agent can edit that same file, and you can check the changes before using it."),
            ("cad-plate-solid", "Hand over the solid", "Choose 3D solid to turn the part over. STEP carries the plate and cylindrical through holes. DXF carries the flat cut profile in millimetres. Save design keeps the editable dimensions, pins and clearance rules."),
            ("cad-plate-sheet", "Give the shop the coordinates", "Set the quantity to 12 and choose Shop drawing. Each center is measured from the lower left. Print the sheet or save it as a PDF. For production, choose Use with BOM, select the matching stock and submit your revision for review."),
        ),
        start="plate",
    ),
    "machining-quote": Workflow(
        "cad", "Machine shop quotes", "How much for one adapter, a dozen or fifty?",
        "A customer needs a pump to fit an existing motor mount. Match the holes, price three quantities and put the chosen drawing on the shop floor. Try the whole job in your browser.",
        "machining price estimator machine time shop quote setup run rate cycle time CNC cost per unit BOM order break quantity discount margin tier bulk pump adapter flange bolt pattern",
        (
            ("cad-plate-pattern", "Keep the original mounting holes", "Choose Bolt pattern, then Try a pump flange. The flange turns 90° about its center. Its four 5 mm pins need four new holes, each with 0.25 mm of radial clearance. Choose Use pattern to keep all nine holes, including the center bore."),
            ("cad-adapter-stock", "Find the right blank", "Name the drawing Pump adapter. Set Rev to B and Quantity to 12. Choose Use with BOM. The suggested blank matches the drawing’s 6061-T6 grade and 160 × 100 × 8 mm size. Confirm the stock and choose Preview change."),
            ("cad-adapter-time", "Count setup once", "Give a reason for the change and choose Add machine time. Enter 24 minutes of setup, two minutes per unit and $60 an hour. Twelve blanks cost $120. Machining adds $48. Set the target margin to 30% to quote $240."),
            ("cad-adapter-price", "Compare three quantities", "Choose Compare batches and enter 1, 12 and 50. One adapter carries the whole setup and needs a $51.43 price. At fifty, $17.83 each covers the same margin. The shop will need 38 more blanks before it can build fifty."),
            ("cad-adapter-quote", "Give the customer a choice", "Choose Offer these quantities, select High Plains Ranch Supply and review the quote. The customer sees one price per quantity. Your setup, rate, costs and margin stay private. Mark the sample sent and record acceptance for twelve."),
            ("cad-adapter-sheet", "Make the approved twelve", "Send for verification. Check the pattern, record verification and approve the revision. Return to the quote and create the order. Choose Open approved plate for the hole coordinates, STEP solid and DXF profile tied to this batch."),
            ("cad-adapter-repeat", "What if they want eight more?", "Build the twelve, confirm shipment and choose Quote again. Change the quantity to eight. Setup still takes 24 minutes. The run now takes 16, giving a $21.43 unit price. The original dozen used the last blanks, so check replenishment before promising a date."),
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
        "books", "Farm bookkeeping and Schedule F", "From the farm checkbook to Schedule F",
        "Track farm income and expenses on your Mac or Windows PC. Try a farm checkbook and see where fuel, supplies and interest land on Schedule F.",
        "pcmars quickbooks farm accounting tax return diesel feed fuel interest agriculture loans crop livestock schedule f accountant cpa",
        (
            ("books-checkbook", "Start with a payment you recognize", "Open Farm Checking. Find check 1419 for supplies or the $1,596 diesel payment. Select the row to see which expense account it went to."),
            ("books-reports", "Find that expense at tax time", "Open Schedule F under Reports. Gasoline, Diesel & Oil goes on line 19 and Supplies on line 28. Select either expense to get back to its transactions."),
            ("books-loan", "Read both sides of the split", "Of the $1,322.55 that left checking, $968.38 went to principal and $354.17 to interest. Both entries belong to the same payment."),
            ("books-interest", "Check the interest on the report", "Open the interest account on line 21b. The entry shows the full payment and the two amounts it covered. Print or export the report for your accountant."),
        ),
        start="books",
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
        "tickets", "Software issue tracking", "Two customer reports. One bug?",
        "Follow duplicate photos from a support ticket to the team working on Friday’s mobile app release.",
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
        "books", "Service invoices", "Which visits still need a bill?",
        "Sparkline Exterior has four completed visits worth $720. Check a bill, record a payment and see what’s still due.",
        "jobber lawn care route recurring batch billing service jobs invoice field service payment visits",
        (
            ("example-sparkline", "Bill the work that’s done", "Open the $85 visit at Priya Patel’s house. Check the service address and the due date before posting. The other three visits stay ready to bill."),
            ("jobs", "Check what’s still out", "Willow Court’s $185 visit is on hold. Open the ticket to read the customer’s reply. Choose Resolve ticket and return to the job."),
            ("work-invoice", "Review the next draft", "When the crew finishes at Willow Court, choose Complete visit, then Review draft. Check the address and $185 total before printing the draft."),
        ),
        start="billing",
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
        "bom", "Parts inventory", "Which shelf has the parts?",
        "Compare stock across two plants and decide whether an existing order or a transfer will cover the gap.",
        "warehouse inventory management available stock check bin receipt parts movement material shelf transfer stock MMBE",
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
    "quoting-software": Workflow(
        "sales", "Quotes and estimates for Mac and Windows", "Keep track of the estimates you owe",
        "Draft a quote, find it again by customer and print a copy. Try it in your browser or keep your own quote list on your Mac or Windows PC.",
        "make create estimate tracker electrician contractor quote sales proposal price list volume discount quantity break spreadsheet inquiry manufacturing CPQ configure pricing",
        (
            ("quotes", "Choose a starting point", "Start with a blank quote or use a message you’ve received. To follow this example, choose Customer inquiry, then Use example and Review items."),
            ("quote-draft", "Price the line", "Northstar Heavy Equipment wants 30 hydraulic control valves. At $487.60 each, the quote comes to $14,628. Check your margin before reviewing the total."),
            ("quote-review", "Read the customer’s copy", "Download the printable quote. The customer sees quantities and prices. Your margin stays private. In the installed app, save an email draft with the PDF attached."),
        ),
        start="quotes",
    ),
    "capital-requests": Workflow(
        "tickets", "Capital requests", "Would you still approve the lift?",
        "Truck 6 needs a new lift by Monday. Compare two bids from the same supplier, check the fleet budget and keep a record of who approved each price.",
        "capex capital expenditure request purchase approvals budget workflow sign off equipment supplier quote",
        (
            ("capital", "Choose what gets funded", "The $4,800 lift and a $2,300 trailer share a $5,000 budget. Buying both would put the team $2,100 over."),
            ("capital-decision", "Decide on the lift", "A rental costs $240 a day. Check Lena’s request and Sam’s budget review. Choose Approve purchase and record why the lift comes first."),
            ("capital-comparison", "Compare Cedar’s new offer", "Onsite installation and a two-year warranty add $125.50. Keep the first approval or withdraw it to review the new terms. The signed original stays in the ticket."),
            ("capital-budget", "Check the budget again", "Save the revised draft and submit it. With $5,000 available, the new $4,925.50 quote would leave $74.50. A fresh budget check is required before a manager can approve it."),
            ("capital-signed", "Take the approved terms with you", "Sign off on the new price. Download approval for the supplier and leave your budget, business case and internal notes in the ticket."),
        ),
        start="capex",
    ),
    "customer-support": Workflow(
        "tickets", "Customer support", "Did the customer get the fix?",
        "Trace a printing problem from the first report to the release that addressed it, then check back with the customer.",
        "customer service help desk support ticket incident release delivery response follow up",
        (
            ("support", "Pick up a report", "Find the invoice with the clipped address. Compare it with the scheduling question, which may only need an answer."),
            ("support-delivery", "Check the result", "Record the version the customer has received. Keep the ticket open for follow-up until the customer confirms the printout looks right."),
        ),
        start="support",
    ),
}

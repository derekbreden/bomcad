"""Prepare private, unpurchased acquisition experiments for the operator."""
import json
from pathlib import Path
from workspace import STARTS, start_name, start_query

# Job, landing page, search phrase, two candidate invitations, observed result, return visit.
EXPERIMENTS = [
    ("estimate-billing", "quoting-software", "free electrician estimate template printable",
     "Free printable electrical estimate", "Fill in labor and materials and save a PDF",
     "On the phone, fill in the job and find the named customer PDF in Files.",
     "Find the editable job at the next call, change the hours and reopen the revised PDF. "
     "If the owner chooses hosting, bring the job into that company and make the invoice."),
    ("inventory", "parts-inventory", "parts inventory spreadsheet replacement",
     "How many can you sell today?", "Count parts without a production setup",
     "Add an item, count twelve and reserve seven on a sales order. Check what remains.",
     "Receive the next box and check the same shelf."),
    ("tickets", "job-scheduling", "recurring lawn care scheduling",
     "Rain tomorrow? Move the route", "Keep next week’s visits in place",
     "Move one visit to another crew. Find it on the calendar and verify the rest of the series.",
     "Record the work on a phone and invoice only completed visits."),
    ("software", "software-issues", "bug tracking with dependencies",
     "Can QA start yet?", "See what’s blocking this release",
     "Open the waiting QA task, follow the blocker and see which decision is allowed.",
     "Bring a disputed fix back to the team for another review."),
    ("reports", "farm-bookkeeping", "farm checkbook schedule f",
     "Trace farm income to the checkbook", "Find what made up that interest figure",
     "Trace a report amount back to the entries in the orchard’s register.",
     "Check the next statement with a bank match already recorded."),
    ("bom", "assembly-costing", "bill of materials cost calculator",
     "What would fifty units cost?", "Which parts are you short?",
     "Change the run size to fifty. Identify the cost and the quantity to buy.",
     "Try the next batch using a different part."),
    ("quotes", "machining-quote", "price a machining job by quantity",
     "Quote one part or a batch", "Keep your margin off the customer copy",
     "Prepare a quote for the flange. Check the customer copy and convert it with a PO number.",
     "Check what can ship against the same order."),
    ("cad", "step-viewer", "open step file locally",
     "Measure a STEP part in your browser", "Check a supplier’s drawing in inches",
     "Open the practice model, isolate the cover and measure it on the device.",
     "Open a second model and measure a gap between two solids."),
    ("change", "change-preview", "engineering change cost impact",
     "Will the new bracket fit?", "Cost a revision before you release it",
     "Move the bracket, check for overlap and save a brief for the proposed twenty-unit build.",
     "Review a revision with another person and start a change order in the company."),
    ("capex", "capital-requests", "equipment approval workflow",
     "Can the fleet afford a new lift?", "Keep the reason with the purchase decision",
     "Check the lift quote against the budget and record a decision with a reason.",
     "Find the evidence for the decision and review the next request."),
    ("support", "customer-support", "customer support ticket follow up",
     "Which fixes reached the customer?", "Follow an invoice problem past release day",
     "Open the address problem, read the release note and identify what still needs verification.",
     "Record the customer’s response and choose whether to reopen the ticket."),
    ("billing", "service-invoices", "invoice recurring service visits",
     "Bill the jobs the crew finished", "Leave next week’s work off this invoice",
     "Find a completed visit, check the terms and review what the customer will see.",
     "Record the payment and check the outstanding balance."),
    ("sales", "sales-orders", "sales order stock availability",
     "Can we promise Friday?", "Check the shortfall before you promise a date",
     "Compare on-hand, scheduled and committed quantities for Northstar’s order.",
     "Check the delivery after a receipt changes the available quantity."),
]


def render(root):
    entries = []
    for key, page, phrase, a, b, outcome, follow in EXPERIMENTS:
        task = STARTS[key]
        entries.append(dict(key=key, name=task["label"], studio=task["studio"], phrase=phrase,
                            ads=[a, b], result=outcome, follow=follow, subject=start_name(key),
                            landing=f"https://bomcad.com/{page}/",
                            trial="https://bomcad.com/try/" + start_query(key) + "#" + task["route"],
                            own="https://bomcad.com/" + start_query(key) + "#get"))
    html = Path(__file__).with_name("experiments.html").read_text()
    page = root / "experiments.html"
    page.write_text(html.replace("/*campaigns*/[]", json.dumps(entries).replace("<", r"\u003c")))
    return page

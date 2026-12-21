"""The public introductions to Bomcad and its studios."""

import csv
import json
import shutil
from html import escape
from pathlib import Path

from workflows import STARTS, STUDIOS, WORKFLOWS, company, invitation, trial


ECO_REVIEW_COLUMNS = ("Jira issue", "Affected part", "Drawing revision", "Review owner", "Review due")


def icon(key, prefix=""):
    return f'<svg class="mini" aria-hidden="true" viewBox="0 0 112 112"><use href="{prefix}brand/studios.svg#{key}"/></svg>'


def entrances(prefix=""):
    groups = {
        "bom": [("inventory", "Inventory"), ("bom", "Assembly cost")],
        "cad": [("cad", "3D viewer"), ("change", "Change study")],
        "shop": [("shop", "Today’s bench"), ("shop-oee", "OEE & downtime")],
        "books": [("books", "Checkbook"), ("billing", "Unpaid invoices"), ("reports", "Farm reports")],
        "tickets": [("tickets", "Crew schedule"), ("software", "Software bugs")],
        "sales": [("estimate-billing", "Estimates"), ("sales", "Orders"), ("counter", "Counter sales")],
    }
    tools = {"cad": "step-viewer", "estimate-billing": "quoting-software"}
    rows = []
    for key, tasks in groups.items():
        name = STUDIOS[key].name
        heading = f'<span>{icon(key, prefix)}<strong>{name}</strong></span>'
        options = ''.join(f'<a href="{prefix}{tools[start]}/">{label}</a>' if start in tools else
                          f'<a href="{prefix}{trial(start)}" data-trial="{start}">{label} sample</a>' for start, label in tasks)
        rows.append(f'<div>{heading}<div>{options}</div></div>')
    links = ''.join(rows)
    return f'<div class="trial-menu">{links}<a href="{prefix}erp/">All workflows →</a></div>'


def first_jobs():
    jobs = [
        ("quoting-software", "Write an electrical estimate", "Price labor and materials. Keep the PDF and reopen the estimate when the job changes."),
        ("invoice-maker", "Make an invoice", "Bill a finished job by labor and materials. Download a customer PDF."),
        ("step-viewer", "Open a STEP file", "Turn the part over and check dimensions with your own file."),
        ("mounting-plate", "Design a mounting plate", "Lay out the holes, take the DXF to the shop and keep the editable drawing."),
        ("service-calls", "Find customers due for service", "Make a call list from your spreadsheet or the customers you’ve already quoted."),
        ("delivery-check", "Check a delivery", "Compare the box with the packing slip and get the new shelf counts."),
    ]
    cards = []
    for slug, title, detail in jobs:
        studio = WORKFLOWS[slug].studio
        cards.append(f"""<li class="first-job tone-{studio}">
          <a href="{slug}/">
            {icon(studio)}<span><strong>{title}</strong><span>{detail}</span></span>
            <span aria-hidden="true">↗</span>
          </a>
        </li>""")
    return f'<ul class="first-jobs" aria-label="Tools you can open in your browser">{"".join(cards)}</ul>'


def model(prefix=""):
    return f"""<figure class="model">
  <div class="model-stage" id="model">
    <picture class="model-poster">
      <source media="(max-width:40rem)" srcset="{prefix}images/ranch-water-monitor-square.webp">
      <img src="{prefix}images/ranch-water-monitor.webp" width="2000" height="1600" fetchpriority="high"
           alt="Ranch Water Monitor with a solar panel, a teal housing and two cable fittings.">
    </picture>
    <button type="button" class="model-button" id="model-turn">Turn it in 3D</button>
  </div>
  <figcaption id="model-hint" hidden>Drag to rotate. Pinch or scroll to zoom.</figcaption>
  <p class="model-error" id="model-error" role="status"></p>
</figure>
<script type="module" src="{prefix}model.js"></script>"""


def home():
    names = {key: { "name": item["label"] if key != item["studio"].lower() else item["studio"],
                    "studio": item["studio"].lower(), "route": item["route"],
                    "label": item["label"], "company": company(key)}
             for key, item in STARTS.items()}
    return f"""<main id="content">
  <script id="starts" type="application/json">{json.dumps(names)}</script>
  <section class="wrap welcome" aria-labelledby="studios">
    <div class="welcome-intro">
      <h1 id="studios">Quotes, drawings, stock and books</h1>
      <p class="lead">Use your own files and job details in the browser. These tools open without an account.</p>
      <nav id="saved-work" class="actions" aria-label="Saved work" hidden>
        <strong>On this device</strong>
        <a class="text-link" data-kept="estimate" href="quoting-software/">Estimates</a>
        <a class="text-link" data-kept="invoice" href="invoice-maker/">Invoices</a>
        <a class="text-link" data-kept="customer-list" href="service-calls/">Customer call list</a>
        <a class="text-link" data-kept="bank-check" href="bank-file-check/">Bank checks</a>
        <a class="text-link" data-kept="stock-count" href="parts-inventory/">Stock counts</a>
        <a class="text-link" data-kept="oee-shift" href="oee-calculator/">OEE shifts</a>
        <a class="text-link" data-kept="batch-traveler" href="batch-traveler/">Job travelers</a>
        <a class="text-link" data-kept="print-cost-shop" href="3d-printing-cost-calculator/">3D print cost</a>
        <a class="text-link" data-kept="machining-quote" href="machining-quote/">Machining quotes</a>
        <a class="text-link" data-kept="fit-check" href="step-viewer/">Fit checks</a>
        <a class="text-link" data-kept="plate" href="mounting-plate/">Mounting plates</a>
        <a class="text-link" data-kept="purchase-decision" href="capital-requests/">Purchase decisions</a>
        <a class="text-link" data-kept="follow-up" href="customer-support/">Support notes</a>
      </nav>
    </div>
    {first_jobs()}
    <p class="actions workspace-links"><a href="erp/" class="text-link">Find more jobs</a><a href="#get" class="text-link">Get Bomcad for your company</a><a href="samples/" class="text-link">Explore a sample company</a></p>
  </section>
  <section class="wrap band" aria-labelledby="home-tasks">
    <div class="section-row"><h2 id="home-tasks">Find a task</h2><a href="erp/" class="text-link">All workflows →</a></div>
    {directory("")}
  </section>
  <section class="wrap with-agents" aria-labelledby="agent-heading">
    <div>
      <h2 id="agent-heading">Bring your own AI assistant</h2>
      <p>Ask about a part, an order or last month’s spending. Connect Claude Code, Codex, Antigravity or another assistant through MCP. You review a proposed change in Bomcad before it goes through.</p>
      <p class="links"><a href="reference/plugin/">Connect an assistant</a><a href="reference/agent-tools/">What it can do</a><a href="privacy/#ai-assistants">What you share</a></p>
    </div>
    <blockquote>“Which orders would we hold up if we changed this valve?”</blockquote>
  </section>
{Path(__file__).with_name("get-bomcad.html").read_text()}</main>"""


def directory(prefix, expanded=False):
    entries = []
    def add(key, href, title, terms, summary=""):
        extra = f'<small>{escape(summary)}</small>' if expanded and summary else ""
        search_only = "" if summary else " data-search-only hidden"
        entries.append(f'<li data-terms="{escape(terms)}"{search_only}><a href="{prefix}{href}">{icon(key, prefix)}'
                       f'<span>{escape(title)}{extra}</span><span aria-hidden="true">↗</span></a></li>')

    for slug, tour in WORKFLOWS.items():
        studio = STUDIOS[tour.studio]
        terms = f"{tour.keywords} {studio.name} {tour.title} {tour.heading}"
        add(tour.studio, f"{slug}/", tour.title, terms, tour.summary)
    add("tickets", "samples/#redstone", "Quality inspections at Redstone", "quality inspection certificates calibration gauges machinist FAI drawing")
    add("bom", "bom/#view-ops-purchasing", "Purchasing and open orders", "purchase orders purchasing requisitions buyer suppliers vendors receiving")
    add("books", "reference/quickbooks-pcmars/#at-tax-time", "Equipment and depreciation", "assets fixed equipment depreciation loans tax")
    add("books", "reference/quickbooks-pcmars/#bringing-your-prior-books-in", "Bring in prior books", "import migrate QuickBooks PcMars CSV")
    add("sales", "reference/sap-crosswalk/#sales-crm-pricing--3d-configurator", "Find customer accounts and contacts", "customers contacts accounts CRM SAP")
    add("cad", "reference/print/", "3D print CLI & file reference", "print printing 3d slicing filament 3mf gcode cli reference")
    add("cad", "reference/fit/", "Check a fit", "clearance interference fits tolerances")
    return f"""<div class="directory">
    <label class="task-search" hidden>
      <svg width="21" height="21" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true">
        <circle cx="10.5" cy="10.5" r="7.5"/><path d="M16 16l5 5" stroke-linecap="round"/>
      </svg>
      <input type="search" aria-label="Find a task" placeholder="Search jobs, issues, farm books…" autocomplete="off">
    </label>
    <ul class="task-links">{''.join(entries)}</ul>
    <p role="status" class="none" hidden>No matching tasks. Try a shorter search or <a href="{prefix}support/">ask Derek</a>.</p>
  </div>"""


def workflows_page():
    return f"""<main id="content" class="page-head">
  <div class="wrap">
    <h1>Workflows</h1>
    <p class="lead">Start with your own files, open the job in your company workspace, or explore it with sample records.</p>
    {directory("../", expanded=True)}
  </div>
  <div class="wrap band">
    <h2>Coming from another app?</h2>
    <p class="links pathways"><a href="../reference/quickbooks-pcmars/">QuickBooks and PcMars</a><a href="../reference/formats/">SolidWorks</a><a href="../reference/sap-crosswalk/">SAP</a></p>
  </div>
</main>"""


def bracket_link(revision=""):
    file = "bracket.step" if revision in ("", "A") else f"bracket-{revision.lower()}.step"
    label = f"Download {revision} (.step)" if revision else "Download the practice bracket"
    return f'<a class="text-link" href="../try/step/{file}" download="{file}">{label}</a>'


def record_options(paths):
    options = "".join(f'''<div>
            <a class="button{'' if index == 0 else ' quiet'}" href="{url}">{label}</a>
            <p class="free">{note}</p>
          </div>''' for index, (url, label, note) in enumerate(paths))
    return f'<div class="actions record-options">{options}</div>'


def workspace_entry(key, route="", *, summary="Open in your workspace"):
    task = STARTS[key]
    destination = route or task.get("workspaceRoute", task["route"])
    start = "" if route else (f' data-workspace-start="{escape(key)}"'
                             f' data-workspace-studio="{task["studio"].lower()}"')
    return f"""<details class="workspace-entry">
      <summary>{escape(summary)}</summary>
      <form data-workspace-route="{escape(destination)}"{start}>
        <label>Workspace address <input name="address" type="text" inputmode="url" placeholder="shop.example.com" required></label>
        <button type="submit" class="button">Open workspace</button>
        <span role="status"></span>
      </form>
    </details>"""


def try_it(key):
    link = "../" + trial(key)
    action = STARTS[key]["action"]
    button = f'<a class="button" href="{link}">{escape(action)} <span aria-hidden="true">→</span></a>'
    if key == "billing":
        return f'''<div class="actions record-options">
      <div>
        {workspace_entry(key, summary="Find a sent invoice in Bomcad")}
        <p class="free">Use the Bomcad workspace where it was sent. For an invoice sent elsewhere, open that app’s invoice history.</p>
      </div>
    </div>
    <div class="actions record-options">
      <div>
        <a class="button" href="{link}">Draft a sample invoice</a>
        <p class="free">Temporary records in your browser.</p>
      </div>
    </div>'''
    if key == "capex":
        sample = record_options([(link, "Open the lift request", "Temporary sample records with downloadable copies.")])
        return sample + f'''
    <div class="actions">
      {workspace_entry(key)}
      <a class="text-link" href="../{invitation(key)}#get">Set up Bomcad</a>
    </div>'''
    if key == "inventory":
        own = link.replace("#", "&amp;stock#", 1)
        return f'''<div class="actions">
      <a class="button" href="{own}"><span id="your-stock-label">Start with your own stock</span> <span aria-hidden="true">→</span></a>
    </div>
    <p>Your counts stay on this device. Print a count sheet or send the link to whoever works the next shift.</p>
    <div class="actions">
      <a class="text-link" href="{link}">Open example stock</a>
    </div>
    <p>The example shows how a sales order holds stock for a customer. Two clerks can work from one shelf in a team workspace.</p>
    <div class="actions">
      {workspace_entry(key)}
      <a class="text-link" href="../{invitation(key)}#get">Set up Bomcad</a>
    </div>'''
    if key == "compare":
        files = bracket_link("A") + bracket_link("B")
        return f'<div class="actions">{button}{files}</div><p class="free">No sign-up or installation</p>'
    sample = ""
    if key == "bom":
        sample = '<div class="actions"><a class="button" href="../assembly-costing/">Cost a build from Excel or CSV <span aria-hidden="true">→</span></a></div>'
    label = "Try the sample"
    if key == "software":
        task = f"../try/{invitation(key)}#work/issues/APP-4?project=APP"
        sample = record_options([
            (task, 'Open the waiting QA task <span aria-hidden="true">→</span>', "Temporary records in your browser."),
        ])
        label = "Browse the release board"
    return f"""{sample}<div class="actions">
      {workspace_entry(key)}
      <a class="text-link" href="{link}">{label} →</a>
      <a class="text-link" href="../{invitation(key)}#get">Set up Bomcad</a>
    </div>"""


# The desktop image is 1600 by 1000. Drawers and dialogs start at their own edge.
CROPS = {
    "change": (690, 0, 910, 995),
    "clearance": (690, 246, 910, 515),
    "change-price": (282, 58, 1300, 735),
    "change-review": (700, 0, 900, 985),
    "change-build": (845, 0, 755, 850),
    "change-cost": (845, 0, 755, 960),
    "change-margin": (845, 0, 755, 890),
    "assembly": (283, 58, 1300, 625),
    "assembly-run": (283, 58, 1300, 625),
    "assembly-uses": (700, 0, 900, 485),
    "builds-stock": (511, 0, 1089, 838),
    "builds-rush": (511, 0, 1089, 838),
    "builds-whole": (511, 0, 1089, 838),
    "builds-delivery": (511, 0, 1089, 838),
    "books-deposit": (351, 138, 898, 724),
    "books-reconcile": (415, 298, 770, 405),
    "books-matched-check": (285, 185, 1290, 333),
    "farm-mixed-check": (330, 150, 940, 705),
    "farm-mixed-report": (285, 62, 1290, 740),
    "cash-dates": (285, 164, 1300, 820),
    "cash-late": (285, 164, 1300, 820),
    "cash-parts": (285, 164, 1300, 820),
    "cash-weeks": (285, 164, 1300, 820),
    "books-loan": (1060, 0, 540, 785),
    "books-interest": (900, 0, 700, 455),
    "sales-orders": (845, 0, 755, 672),
    "sales-split": (450, 257, 700, 486),
    "sales-list": (283, 58, 1300, 365),
    "quotes": (283, 58, 1300, 520),
    "quote-review": (283, 58, 1300, 690),
    "quote-draft": (283, 58, 1300, 845),
    "estimate-request": (1160, 0, 440, 465),
    "estimate-requests": (237, 58, 1343, 404),
    "service-quote": (237, 58, 1343, 578),
    "ops-purchasing": (283, 58, 1300, 350),
    "shop-shelf": (283, 58, 1300, 670),
    "shop-counter": (930, 0, 670, 850),
    "opening-sheet": (930, 0, 670, 590),
    "opening-review": (720, 0, 880, 430),
    "opening-stock": (283, 58, 1300, 330),
    "opening-checkout": (930, 0, 670, 830),
    "shop-paid": (930, 0, 670, 710),
    "shop-books": (760, 0, 840, 880),
    "ops-inventory": (283, 58, 1300, 792),
    "jobs": (283, 58, 1300, 694),
    "jobs-ready": (283, 58, 1300, 555),
    "work-issues": (283, 58, 1300, 435),
    "work-ticket": (900, 0, 700, 558),
    "work-calendar": (283, 58, 1300, 512),
    "season": (283, 58, 1300, 668),
    "season-pause": (900, 0, 700, 754),
    "season-week": (900, 0, 700, 708),
    "season-move": (283, 58, 1300, 742),
    "season-route": (900, 0, 700, 517),
    "season-customer": (900, 0, 700, 804),
    "software-board": (283, 58, 1300, 790),
    "capital": (283, 58, 1300, 452),
    "capital-decision": (701, 0, 899, 756),
    "capital-comparison": (701, 0, 899, 657),
    "capital-budget": (701, 345, 899, 613),
    "capital-signed": (880, 0, 720, 879),
    "software-duplicate": (500, 0, 1100, 745),
    "software-investigation": (500, 0, 1100, 806),
    "software-backlog": (283, 58, 1300, 815),
    "work-invoice": (900, 0, 700, 700),
    "cad-bom": (565, 163, 1035, 510),
    "cad-housing": (567, 162, 1033, 795),
    "cad-step": (250, 120, 1100, 760),
    "cad-plate": (100, 60, 1400, 880),
    "cad-plate-pin": (100, 60, 1400, 880),
    "cad-plate-pattern": (100, 60, 1400, 880),
    "cad-plate-revise": (100, 60, 1400, 880),
    "cad-plate-solid": (100, 60, 1400, 880),
    "cad-plate-sheet": (375, 60, 850, 880),
    "cad-adapter-stock": (100, 140, 1400, 720),
    "cad-adapter-time": (700, 95, 900, 675),
    "cad-adapter-price": (700, 130, 900, 709),
    "cad-adapter-quote": (291, 331, 874, 660),
    "cad-adapter-sheet": (350, 62, 900, 877),
    "cad-adapter-repeat": (280, 55, 1300, 892),
    "cad-compare": (100, 66, 1400, 868),
    "cad-overlap": (100, 297, 1400, 581),
    "cad-thickness": (100, 297, 1400, 581),
    "cad-fit-ticket": (700, 0, 900, 690),
    "cad-correction": (100, 60, 1400, 880),
    "cad-verified": (700, 0, 900, 950),
    "cad-step-cover": (250, 120, 1100, 760),
    "example-redstone": (286, 58, 1300, 610),
    "ops-shop": (286, 58, 1300, 534),
    "engineering-change": (501, 0, 1099, 989),
    "example-sparkline": (286, 58, 1300, 570),
    "open-service-invoice": (1040, 0, 560, 700),
}


def screenshot(file, alt, *, full=False, eager=False, prefix="../"):
    left, top, width, height = (0, 0, 1600, 1000) if full else CROPS.get(file, (285, 58, 1300, 855))
    trim = {
        "software-board": 202, "books-checkbook": 54, "books-reconcile": 180, "books-matched-check": 200,
        "jobs": 54, "cad-step": 105, "cad-step-cover": 86,
        "cad-compare": 116, "cad-adapter-stock": 170, "cad-overlap": 156, "cad-thickness": 172,
        "cad-correction": 158, "cad-verified": 93, "capital-signed": 160,
    }.get(file, 0)
    path = f"{prefix}images/app/{file}"
    loading = 'fetchpriority="high"' if eager else 'loading="lazy"'
    return f"""<a class="screen" href="{path}-light.webp" aria-label="Enlarge {escape(alt)}"
    style="--x:{left};--y:{top};--w:{width};--h:{height};--trim:{trim}">
    <picture>
      <source media="(max-width:40rem) and (prefers-color-scheme:dark)" srcset="{path}-mobile-dark.webp">
      <source media="(max-width:40rem)" srcset="{path}-mobile-light.webp">
      <source media="(prefers-color-scheme:dark)" srcset="{path}-dark.webp">
      <img src="{path}-light.webp" width="1600" height="1000" {loading} alt="{escape(alt)}">
    </picture>
    <span class="expand" aria-hidden="true"><svg width="17" height="17" viewBox="0 0 20 20" stroke="currentColor" stroke-width="1.7" fill="none"><path d="M3 8V3H8M12 3H17V8M17 12V17H12M8 17H3V12"/></svg></span>
  </a>"""


SCENE_START = {
    "cash-late": "cash",
    "shop-counter": "counter",
    "ops-inventory": "inventory", "ops-purchasing": "inventory", "ops-planning": "planning", "ops-supply": "planning",
    "season": "recurring", "work-issues": "field", "software-board": "software", "capital-decision": "capex", "support": "support",
    "books-reports": "reports", "example-sparkline": "billing", "jobs": "tickets", "jobs-ready": "tickets",
    "quotes": "quotes", "quote-draft": "quotes", "quote-review": "quotes", "sales-configurator": "quotes",
    "cad-plate": "plate", "cad-compare": "compare", "cad-bom": "bom", "change": "change", "clearance": "change",
}


def sample_link(file, current):
    if file == "cad-step":
        return " " + bracket_link()
    if file == "cad-correction":
        return " " + bracket_link("C")
    start = SCENE_START.get(file)
    if not start or start == current:
        return ""
    return f' <a class="text-link" href="../{trial(start)}">{STARTS[start]["action"]} →</a>'


def examples(key):
    studio = STUDIOS[key]
    tabs, panels = [], []
    for i, (file, label, detail) in enumerate(studio.scenes):
        tab = f"view-{file}"
        selected = 'aria-selected="true"' if not i else 'aria-selected="false" tabindex="-1"'
        tabs.append(f'<button type="button" role="tab" id="{tab}" aria-controls="{file}" {selected}>{escape(label)}</button>')
        start = SCENE_START.get(file, key)
        get = f"../{invitation(start)}#get"
        action = STARTS[start]["action"]
        action_override = ""
        if file == "books-reconcile":
            action = "Get the desktop app"
            action_override = f' data-action-href="{get}" data-action-note="Your register stays on your computer."'
        panels.append(f"""<figure id="{file}" role="tabpanel" aria-labelledby="{tab}"
          data-trial="../{trial(start)}" data-get="{get}" data-action="{action}"{action_override}{(" hidden" if i else "")}>
          <figcaption>{escape(detail)}{sample_link(file, key)}</figcaption>
          {screenshot(file, f'{company(start)} · {label}', full=True, eager=not i)}
        </figure>""")
    return f"""<section class="demonstration" aria-label="{studio.name} examples">
      <div role="tablist" class="selector" aria-label="Explore {studio.name}">{''.join(tabs)}</div>
      {''.join(panels)}
    </section>"""


def pathways(key, omit=None, start=None, exclude=()):
    studio = STUDIOS[key]
    links = [(f"{slug}/", tour.title) for slug, tour in WORKFLOWS.items()
             if tour.studio == key and slug != omit and slug not in exclude]
    if omit:
        links.insert(0, (f"{key}/", f"All of Bomcad {studio.name}"))
    rows = "".join(f'<li><a href="../{url}">{escape(title)} <span aria-hidden="true">→</span></a></li>' for url, title in [*links, *studio.reading])
    return f"""<section class="paths" aria-label="Related guides">
    <div><h2>More in {studio.name}</h2>
      <p>Free on your computer or team server. Hosting by invitation is $20 a month for your whole company.</p>
      <a href="../{invitation(start or key)}#get" class="text-link">Get Bomcad {studio.name} →</a>
    </div>
    <ul>{rows}</ul>
  </section>"""


def studio_page(key):
    studio = STUDIOS[key]
    return f"""<main class="wrap tone-{key}" id="content">
  <header class="studio-head">
    <div class="identity">{icon(key, "../")}<h1>Bomcad {studio.name}</h1></div>
    <p class="lead">{escape(studio.pitch)}</p>
    <div class="studio-try">{try_it(key)}</div>
  </header>
  {examples(key)}
  {pathways(key)}
</main>
<script type="module" src="../tabs.js"></script>"""


def eco_review():
    examples = (
        ("ENG-146", "Valve housing", "C", "Morgan Chen", "Dec 17"),
        ("ENG-147", "Seal plate", "", "Lina Park", ""),
        ("ENG-148", "", "B", "", "Dec 18"),
    )
    headings = "".join(f'<th scope="col">{escape(label)}</th>' for label in ECO_REVIEW_COLUMNS)
    rows = []
    for issue, *values in examples:
        cells = "".join(f"<td>{escape(value)}</td>" if value else '<td class="missing">Missing</td>' for value in values)
        rows.append(f'<tr><th scope="row">{escape(issue)}</th>{cells}</tr>')
    return f"""<section class="eco-review">
      <table>
        <caption>Example review from a Jira export</caption>
        <thead><tr>{headings}</tr></thead>
        <tbody>{''.join(rows)}</tbody>
      </table>
      <a class="button quiet" href="review-columns.csv" download>Download blank tracker (.csv)</a>
      <p>Check the part in SAP and the drawing revision in PDM. Flag any gaps on the original Jira issue.</p>
    </section>"""


def feedback():
    return '<span data-tool-feedback><a href="mailto:derekbreden+bomcad@gmail.com?subject=Bomcad">Feedback</a></span>'


def workflow_tool(tool):
    return f"""<div data-public-workflow="{escape(tool)}">
    <p class="tool-opening" role="status">Opening…</p>
  </div>
  <noscript><p>Turn on JavaScript to use this tool.</p></noscript>"""


def tour_page(slug):
    tour = WORKFLOWS[slug]
    key = tour.studio
    studio = STUDIOS[key]
    start = tour.start or key
    heading, lead = tour.heading, tour.summary
    if slug == "service-invoices":
        heading = "Invoices for recurring service visits"
        lead = "Find an invoice you sent or bill a completed visit."
    if tour.tool and not tour.steps:
        return f"""<main id="content" class="tool-page">
  <header class="tool-intro">
    <h1>{escape(tour.heading)}</h1>
    <p>{escape(lead)}</p>
  </header>
  {workflow_tool(tour.tool)}
</main>"""

    before_steps = ""
    linked_workflows = ()
    if slug == "assembly-costing":
        entry = f"""{workflow_tool(tour.tool)}
    <div class="actions">
      <a class="text-link" href="../{trial(start)}">Price the sample batch <span aria-hidden="true">→</span></a>
      {workspace_entry(start)}
      <a class="text-link" href="../{invitation(start)}#get">Set up Bomcad</a>
    </div>"""
    elif slug == "sales-orders":
        lead = ("After a receipt posts, reopen the sales line where you keep the order. "
                "Check what’s confirmed by the requested date and how much production is still open after the receipt.")
        entry = f"""<p class="free">For an order in SAP, make that check in SAP. The Northstar quantities below are from the Bomcad sample.</p>
    <div class="actions">
      <a class="button" href="../{trial(start)}/SO-MH-8001">Open Northstar’s sample order</a>
      {workspace_entry(start)}
      <a class="text-link" href="../{invitation(start)}#get">Set up Bomcad</a>
    </div>"""
    elif slug == "engineering-change-orders":
        entry = eco_review() + f'<div class="actions">{workspace_entry(start, tour.workspace)}</div>'
    elif slug == "capital-requests":
        entry = f'<p class="actions"><a class="text-link" href="../{trial(start)}">Open the worked lift request</a></p>'
        before_steps = f"""
  {workflow_tool(tour.tool)}
  <section class="tour-intro">
    <h2>Would you still approve the lift?</h2>
    <p class="lead">Truck 6 needs a new lift by Monday. Compare two bids from the same supplier and see how the fleet budget changes.</p>
    {record_options([("../" + trial(start), "Open the lift request", "Temporary sample records with downloadable copies.")])}
    <div class="actions">
      <a class="text-link" href="../{invitation(start)}#get">Set up Bomcad</a>
    </div>
  </section>"""
    elif slug == "customer-support":
        entry = ""
        before_steps = f"""
  <div id="follow-up-note">
    {workflow_tool(tour.tool)}
  </div>
  <section aria-label="Sample and workspace choices" class="tour-intro">
    <div class="actions">
      <a class="button quiet" href="../{trial(start)}">Trace the sample print issue</a>
    </div>
    <div class="actions">
      <a class="text-link" href="../{invitation(start)}#get">Set up Bomcad</a>
    </div>
  </section>"""
    elif slug == "change-preview":
        lead = "Use one released STEP export to check a proposed move in your browser. Use the sample to see material costs for twenty units, or open your workspace for your own BOM."
        entry = f"""<div class="actions">
      <a class="button" href="../step-viewer/?move">Check a move with one STEP file</a>
      <a class="button quiet" href="../{trial(start)}&amp;example=bracket">Move the sample bracket</a>
      {workspace_entry(start)}
    </div>
    <p class="free"><a class="text-link" href="../{trial('compare')}">Compare two exports and save a fit report</a></p>
    <figure class="illustration change-mount">
      <img src="../images/app/change-mount-light.webp" width="338" height="184" alt="The mounting bracket beneath the monitor housing, outlined in gold">
      <figcaption>Mounting bracket · SP-CLAMP-01 Mount</figcaption>
    </figure>"""
    elif slug == "job-scheduling":
        heading = "Move one visit in a recurring schedule"
        lead = "Change one crew or time and check the rest of the series."
        entry = f'''<div class="actions record-options">
      <div>
        {workspace_entry(start, summary="Open your Bomcad schedule")}
        <p class="free">Use the workspace where the visit was scheduled. If the visit is in another app, make the change in that app’s calendar.</p>
      </div>
    </div>
    <div class="actions record-options">
      <div>
        <a class="button" href="../{trial(start)}">Try moving one sample visit</a>
        <p class="free">Temporary records in your browser.</p>
      </div>
      <a class="text-link" href="../{invitation(start)}#get">Set up Bomcad</a>
    </div>'''
    elif slug == "supplier-bills":
        entry = f'<div class="actions">{workspace_entry(start, tour.workspace)} <a class="text-link" href="../{invitation(start)}#get">Set up Bomcad</a></div>'
    elif slug == "checkbook":
        entry = f'<div class="actions">{workspace_entry(start)}</div>' + record_options([
            ("../bank-file-check/", WORKFLOWS["bank-file-check"].title, "Keep the bank and register files on this device."),
            (f"../{invitation(start)}#get", "Get the desktop app", "Your register stays on your computer."),
            ("#bank-matching", "See the worked example", "Two equal checks and one bank debit."),
        ])
    elif slug == "farm-bookkeeping":
        lead = "Free on your Mac or Windows PC, with no subscription. See how an existing tractor payment appears on Schedule F."
        entry = f'<div class="actions">{workspace_entry(start)}</div>' + record_options([
            ("../" + trial(start), "Open sample Schedule F", "On line 21b, open the interest account. See the whole payment under Journal lines."),
            ("../" + trial("books"), "Open the sample checkbook", "Choose Write check to try a farm and household split."),
            ("../bank-file-check/", WORKFLOWS["bank-file-check"].title, "Check a statement against your register on this device."),
        ])
        linked_workflows = ("bank-file-check",)
    elif slug == "machining-quote":
        link = "../" + trial(start)
        entry = f'''<div class="actions">
      <a class="button" href="{link}&amp;open=flange">Start the sample flange quote <span aria-hidden="true">→</span></a>
      <a class="text-link" href="{link}&amp;open=design">Open your own drawing</a>
      <a class="text-link" href="../try/?studio=sales&amp;sample=sunpulse-telemetry#operations/quotes">Open a shop copy</a>
    </div>
    <p class="free">No sign-up or installation · Files stay on this device</p>'''
    else:
        entry = try_it(start)
    entry_html = f"\n    {entry}" if entry else ""
    intro = f"""<header class="tour-intro">
    <p class="crumbs"><a href="../{key}/">{icon(key, "../")}Bomcad {studio.name}</a><span>/</span>{escape(tour.title)}{feedback() if tour.tool else ""}</p>
    <h1>{escape(heading)}</h1>
    <p class="lead">{escape(lead)}</p>{entry_html}
  </header>"""
    sections = []
    step_count = len(tour.steps) - (slug == "machining-quote")
    for i, (file, title, text) in enumerate(tour.steps):
        screen = model("../") if slug == "assembly-costing" and i == 0 else screenshot(file, title, eager=not i)
        section_id = ' id="bank-matching"' if file == "books-reconcile" else ""
        link = sample_link(file, start) if i else ""
        if slug == "checkbook" and file == "books-deposit":
            link = f' <a class="text-link" href="../{trial(start)}">Try a deposit in the sample register →</a>'
        fit_example = slug == "machining-quote" and file == "cad-plate-pattern"
        files = ""
        if fit_example:
            link = f' <a class="text-link" href="../{trial(start)}">Open the original motor mount →</a>'
            files = '''
        <p class="actions">
          <a class="text-link" href="../mounting-plate/Motor-mount-A.dxf" download>Motor mount A (.dxf)</a>
          <a class="text-link" href="../mounting-plate/Motor-mount-B.plate.json" download>Motor mount B (.json)</a>
          <a class="text-link" href="../mounting-plate/Pump-flange.dxf" download>Pump flange (.dxf)</a>
        </p>'''
        sequence = "" if slug == "farm-bookkeeping" or fit_example else f" <span>/</span> {i+1} of {step_count}"
        sections.append(f"""<section class="step"{section_id}>
      <div class="lesson">
        <p class="eyebrow">{company(start)}{sequence}</p>
        <h2>{escape(title)}</h2>
        <p>{escape(text)}{link}</p>{files}
      </div>
      <div class="illustration">{screen}</div>
    </section>""")
    steps = f"\n  {''.join(sections)}" if sections else ""
    if slug == "change-preview":
        steps = f"""\n  <details class="change-walkthrough">
    <summary>Walk through a second-core revision</summary>{steps}
  </details>"""
    return f"""<main id="content" class="wrap tone-{key}">
  {intro}{before_steps}{steps}
  {pathways(key, slug, start, exclude=linked_workflows)}
</main>"""



SAMPLES = [
    ("sunpulse", "Product design", "Sunpulse Telemetry", "cad", "eng-3d-studio",
     "Turn the Ranch Water Monitor over to see how its sealed core sits on the clamp. The same company has a bill of materials you can cost for one unit or a batch of 50.",
     "assembly-costing", "Price the assembly"),
    ("cedar-ridge", "Farm", "Cedar Ridge Orchard", "books", "books-checkbook",
     "Find grain sales, fuel purchases and a machinery loan in the checkbook. Follow the interest on one payment to Schedule F.",
     "farm-bookkeeping", "Trace the tractor payment"),
    ("sparkline", "Field service", "Sparkline Exterior", "tickets", "jobs",
     "Check the crew’s next lawn care job, read a customer’s reply about a locked gate and see which visits are ready to bill.",
     "service-invoices", "Review Friday’s billing"),
    ("midwest", "Two plants", "Midwest Hydraulic Controls", "sales", "sales-orders",
     "Northstar needs 30 valves. Check the work already in the shop, see what the other plant can spare and plan a split delivery.",
     "engineering-change-orders", "Review a special request"),
    ("willow", "Bicycle shop", "Willow Spoke Bikes", "counter", "shop-shelf",
     "Sell a light, check how many remain on the shelf and reprint the paid receipt without entering a customer or a shipping address.",
     "counter-sales", "Follow a cash sale"),
    ("redstone", "Machine shop", "Redstone Precision", "tickets", "example-redstone",
     "In the installed app, choose Try sample records, then Browse sample companies and Redstone Precision. Under Tickets, open Quality & Certs to check a manifold’s bore, height and flatness against the drawing.",
     "reference/formats", "Bring in a drawing"),
]


def samples_page():
    buttons, sections = [], []
    for anchor, tag, company, key, file, copy, slug, more in SAMPLES:
        buttons.append(f'<a href="#{anchor}">{tag}</a>')
        studio_key = STARTS[key]["studio"].lower()
        if anchor == "redstone":
            button = '<a class="button" href="../?studio=tickets#get">Get the desktop app →</a>'
        else:
            button = f'<a class="button" href="../{trial(key)}">{STARTS[key]["action"]} →</a>'
        sections.append(f"""<section class="step tone-{studio_key}" id="{anchor}">
          <div class="lesson">
            <p class="eyebrow">{tag}</p>
            <h2>{company}</h2><p>{copy}</p>
            <p class="actions">{button}<a href="../{slug}/" class="text-link">{more}</a></p>
          </div>
          <div class="illustration">{screenshot(file, company, eager=anchor == "sunpulse")}</div>
        </section>""")
    return f"""<main class="wrap" id="content">
      <header class="page-head">
        <h1>Sample companies</h1>
        <p class="lead">Try a studio in your browser. The desktop app and team server include all six companies, each separate from your own records.</p>
        <nav class="links pathways" aria-label="Choose a sample">{''.join(buttons)}</nav>
      </header>
      {''.join(sections)}
    </main>"""


def write_pages(docs, page):
    routes = []

    def publish(path, title, description, body, current=None, image="eng-3d-studio", route=None, tool=False, steps=False):
        out = docs / path
        out.mkdir(exist_ok=True)
        prefix = "../" if path else ""
        extra = f"""
<link rel="canonical" href="https://bomcad.com/{path}">
<meta property="og:title" content="{escape(title)}">
<meta property="og:description" content="{escape(description)}">
<meta property="og:image" content="https://bomcad.com/images/app/{image}-light.webp">
"""
        if tool:
            extra += '<!-- Public workflow assets -->\n<!-- End public workflow assets -->\n'
        standalone = tool and not steps
        if standalone:
            extra += f'<link rel="stylesheet" href="{prefix}public-workflow.css">'
        else:
            extra += f'<link rel="stylesheet" href="{prefix}studios.css">\n<script type="module" src="{prefix}studios.js"></script>'
        if path == "machining-quote/":
            extra += '\n<script type="module" src="./saved-quote.js"></script>'
        show_workflows = path != "3d-printing-cost-calculator/"
        (out / "index.html").write_text(
            page(title, description, prefix, current, body, extra, route, standalone, show_workflows=show_workflows)
        )
        routes.append(path)

    publish("", "Bomcad · Free software for design, jobs, inventory, sales and bookkeeping",
            "Price a job, open a CAD model, cost an assembly or balance a checkbook. Use any Bomcad studio on its own or together in one company.", home())
    publish("samples/", "Sample companies · Bomcad", "Browse records from a hardware maker, a farm, a service company, a bicycle shop, a two-plant manufacturer and a machine shop.", samples_page(), "samples")
    publish("erp/", "Workflows · Bomcad", "See real examples of bookkeeping, job scheduling, CAD, assembly costing, inventory, orders and quotes.", workflows_page(), "erp")
    for key, studio in STUDIOS.items():
        publish(f"{key}/", f"{studio.title} · Bomcad {studio.name}", studio.pitch, studio_page(key), key, studio.scenes[0][0])
    for slug, tour in WORKFLOWS.items():
        publish(f"{slug}/", f"{tour.title} · Bomcad {STUDIOS[tour.studio].name}", tour.summary, tour_page(slug), tour.studio,
                tour.image or tour.steps[0][0], tour.start or tour.studio, tool=bool(tour.tool), steps=bool(tour.steps))
    with (docs / "engineering-change-orders" / "review-columns.csv").open("w", newline="") as file:
        csv.writer(file, lineterminator="\n").writerow(ECO_REVIEW_COLUMNS)
    flange = Path(__file__).resolve().parents[1] / "web/app/src/data/Pump-flange.dxf"
    shutil.copyfile(flange, docs / "mounting-plate" / flange.name)
    return routes

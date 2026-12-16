"""The public introductions to Bomcad and its studios."""

import json
import shutil
from html import escape
from pathlib import Path

from workflows import STARTS, STUDIOS, WORKFLOWS, company, invitation, trial


def icon(key, prefix=""):
    return f'<svg class="mini" aria-hidden="true" viewBox="0 0 112 112"><use href="{prefix}brand/studios.svg#{key}"/></svg>'


def entrances(prefix="", *, menu=False):
    groups = {
        "bom": [("inventory", "Inventory"), ("bom", "Assembly cost")],
        "cad": [("cad", "3D viewer"), ("change", "Change study")],
        "books": [("books", "Checkbook"), ("reports", "Farm reports")],
        "tickets": [("tickets", "Crew schedule"), ("software", "Software bugs")],
        "sales": [("quotes", "Quotes"), ("sales", "Orders"), ("counter", "Counter sales")],
    }
    rows = []
    for key, tasks in groups.items():
        name = STUDIOS[key].name
        title = f'{icon(key, prefix)}<strong>{name}</strong>'
        heading = f'<span>{title}</span>' if menu else f'<a href="{key}/" data-key="{key}">{title}</a>'
        options = ''.join(f'<a href="{prefix}{trial(start)}" data-trial="{start}">{label}</a>' for start, label in tasks)
        rows.append(f'<div>{heading}<div>{options}</div></div>')
    links = ''.join(rows)
    if menu:
        return f'<div class="trial-menu">{links}<a href="{prefix}erp/">All workflows →</a></div>'
    return f'<nav class="entrances" aria-label="Studios and browser samples">{links}</nav>'


def first_jobs():
    jobs = [
        ("recurring", "season", "recurring-service", "Rain on Tuesday morning?", "Move one stop and keep the rest of the season in place. Print a route for the crew and a schedule for the customer."),
        ("quotes", "quote-review", "quoting-software", "What will the customer see?", "Price 30 valves for Northstar. Compare your margin with the copy you’ll hand the customer."),
        ("plate", "cad-plate", "mounting-plate", "Does the new plate fit the original pins?", "Move a mounting hole, check its clearance and take a STEP solid and dimensioned drawing to the shop."),
        ("compare", "cad-compare", "compare-revisions", "Will the carriage still fit?", "Overlay two revisions of a motor bracket. Find the part that moved and see what happened to its 1 mm gap."),
        ("reports", "books-reports", "farm-bookkeeping", "Where did that number come from?", "Follow a line of farm income back to the transactions in the orchard’s books."),
        ("software", "software-board", "software-issues", "Two reports. One bug?", "Follow a photo upload problem through Friday’s release. See who owns the fix and whose work is waiting."),
        ("bom", "assembly", "assembly-costing", "What does one monitor cost to build?", "Turn the Ranch Water Monitor in 3D. Open the parts list and change the build to 50 to see which parts run short."),
    ]
    panels = []
    for i, (start, file, slug, title, detail) in enumerate(jobs):
        job = STARTS[start]
        screen = model() if start == "bom" else screenshot(file, company(start) + " · " + job["label"], eager=not i, prefix="")
        panels.append(f"""<section class="showcase" id="example-{start}" aria-label="{job['label']}"{(" hidden" if i else "")}>
        <div>
          <p class="eyebrow">{company(start)} <span>/</span> {job['studio']}</p>
          <h2>{title}</h2>
          <p>{detail}</p>
          <p class="actions"><a class="button" href="{trial(start)}">{job["action"]} →</a>
            <a class="text-link" href="{slug}/">See how it works</a></p>
        </div>
        {screen}
      </section>""")
    return f"""<div class="wrap try-examples">
      <div class="examples-control" hidden>
        <button type="button" aria-label="Previous example">←</button>
        <span aria-live="polite">1 / {len(jobs)}</span>
        <button type="button" aria-label="Next example">→</button>
      </div>
      {''.join(panels)}
    </div>"""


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
    <h1 id="studios">What are you working on?</h1>
    <p class="lead">Try a task in your browser. Free and open source on your computer or team server.</p>
    {entrances()}
  </section>
  {first_jobs()}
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
    add("cad", "reference/print/", "Estimate a 3D print", "print printing 3d slicing filament 3mf cost gcode")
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
    <p class="lead">Follow a job, a bug or a payment through a sample company. Pick a task to see the screens and try it yourself.</p>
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


def try_it(key, *, bracket=False):
    link = "../" + trial(key)
    action = STARTS[key]["action"]
    button = f'<a class="button" href="{link}">{escape(action)} <span aria-hidden="true">→</span></a>'
    if key == "plate":
        return f'''<div class="actions">{button}
          <a class="text-link" href="../mounting-plate/Motor-mount-A.dxf" download>Profile A (.dxf)</a>
          <a class="text-link" href="../mounting-plate/Motor-mount-B.plate.json" download>Design B (.json)</a>
          <a class="text-link" href="../mounting-plate/Pump-flange.dxf" download>Pump flange (.dxf)</a></div>
          <p class="free">No sign-up or installation · Files stay on this device</p>'''
    if bracket or key == "compare":
        files = bracket_link() if bracket else bracket_link("A") + bracket_link("B")
        return f'<div class="actions">{button}{files}</div><p class="free">No sign-up or installation</p>'
    return button + '<p class="free">Temporary sample · No sign-up</p>'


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
    "capital-signed": (701, 0, 899, 879),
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
}


def screenshot(file, alt, *, full=False, eager=False, prefix="../"):
    left, top, width, height = (0, 0, 1600, 1000) if full else CROPS.get(file, (285, 58, 1300, 855))
    trim = {
        "software-board": 202, "books-checkbook": 54, "jobs": 54, "cad-step": 105, "cad-step-cover": 86,
        "cad-compare": 116, "cad-adapter-stock": 170, "cad-overlap": 156, "cad-thickness": 172,
        "cad-correction": 158, "cad-verified": 93,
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
        panels.append(f"""<figure id="{file}" role="tabpanel" aria-labelledby="{tab}"
          data-trial="../{trial(start)}" data-get="../{invitation(start)}#get" data-action="{STARTS[start]['action']}"{(" hidden" if i else "")}>
          <figcaption>{escape(detail)}{sample_link(file, key)}</figcaption>
          {screenshot(file, f'{company(start)} · {label}', full=True, eager=not i)}
        </figure>""")
    return f"""<section class="demonstration" aria-label="{studio.name} examples">
      <div role="tablist" class="selector" aria-label="Explore {studio.name}">{''.join(tabs)}</div>
      {''.join(panels)}
    </section>"""


def pathways(key, omit=None, start=None):
    studio = STUDIOS[key]
    links = [(f"{slug}/", tour.title) for slug, tour in WORKFLOWS.items() if tour.studio == key and slug != omit]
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


def tour_page(slug):
    tour = WORKFLOWS[slug]
    key = tour.studio
    studio = STUDIOS[key]
    start = tour.start or key
    intro = f"""<header class="tour-intro">
    <p class="crumbs"><a href="../{key}/">{icon(key, "../")}Bomcad {studio.name}</a><span>/</span>{escape(tour.title)}</p>
    <h1>{escape(tour.heading)}</h1>
    <p class="lead">{escape(tour.summary)}</p>
    {try_it(start, bracket=slug == "step-viewer")}
  </header>"""
    sections = []
    for i, (file, title, text) in enumerate(tour.steps):
        sections.append(f"""<section class="step">
      <div class="lesson">
        <p class="eyebrow">{company(start)} <span>/</span> {i+1} of {len(tour.steps)}</p>
        <h2>{escape(title)}</h2>
        <p>{escape(text)}{sample_link(file, start) if i else ""}</p>
      </div>
      <div class="illustration">{screenshot(file, title, eager=not i)}</div>
    </section>""")
    return f"""<main id="content" class="wrap tone-{key}">
  {intro}
  {''.join(sections)}
  {pathways(key, slug, start)}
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
     "On the first screen of the installed app, choose Browse companies, then Redstone Precision. Under Tickets, open Quality & Certs to check a manifold’s bore, height and flatness against the drawing.",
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
    def publish(path, title, description, body, current=None, image="eng-3d-studio", route=None):
        out = docs / path
        out.mkdir(exist_ok=True)
        prefix = "../" if path else ""
        extra = f"""
<link rel="canonical" href="https://bomcad.com/{path}">
<meta property="og:title" content="{escape(title)}">
<meta property="og:description" content="{escape(description)}">
<meta property="og:image" content="https://bomcad.com/images/app/{image}-light.webp">
<link rel="stylesheet" href="{prefix}studios.css">
<script type="module" src="{prefix}studios.js"></script>"""
        (out / "index.html").write_text(page(title, description, prefix, current, body, extra, route))

    publish("", "Bomcad · Free software for design, jobs, inventory, sales and bookkeeping",
            "Price a job, open a CAD model, cost an assembly or balance a checkbook. Use any Bomcad studio on its own or together in one company.", home())
    publish("samples/", "Sample companies · Bomcad", "Browse records from a hardware maker, a farm, a service company, a bicycle shop, a two-plant manufacturer and a machine shop.", samples_page(), "samples")
    publish("erp/", "Workflows · Bomcad", "See real examples of bookkeeping, job scheduling, CAD, assembly costing, inventory, orders and quotes.", workflows_page(), "erp")
    for key, studio in STUDIOS.items():
        publish(f"{key}/", f"{studio.title} · Bomcad {studio.name}", studio.pitch, studio_page(key), key, studio.scenes[0][0])
    for slug, tour in WORKFLOWS.items():
        publish(f"{slug}/", f"{tour.title} · Bomcad {STUDIOS[tour.studio].name}", tour.summary, tour_page(slug), tour.studio, tour.steps[0][0], tour.start or tour.studio)
    flange = Path(__file__).resolve().parents[1] / "web/app/src/data/Pump-flange.dxf"
    shutil.copyfile(flange, docs / "mounting-plate" / flange.name)

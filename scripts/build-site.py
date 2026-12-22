#!/usr/bin/env python3
"""Build bomcad.com's reference pages and shared header and footer, refresh the model credits,
and sync the web assets.

    python3 scripts/build-site.py                  # credits, pages and assets
    python3 scripts/build-site.py --credits-only   # the contributors list
    python3 scripts/build-site.py --pages-only     # home, studios, workflows, reference and navigation

Standard library only. The converter reads what the references use: ATX headings, paragraphs,
fenced code, tables, nested lists, rules, inline code, links, bold and italics.
"""

import argparse
import html
import posixpath
import re
import shutil
import subprocess
from collections import Counter, defaultdict
from pathlib import Path

import studios

ROOT = Path(__file__).resolve().parent.parent
DOCS = ROOT / "docs"
BRAND = ROOT / "app/Brand"
REPO = "https://github.com/derekbreden/bomcad"
MAKER = "https://derekbreden.com"

# slug, source, title in the index, one line on what it holds
SETUP_PAGES = [
    ("team-server", "deploy/README.md", "Team server", "Run one Bomcad server for your team, over HTTPS, on a computer with Docker."),
    ("quickbooks-pcmars", "docs/guides/quickbooks-pcmars.md", "Coming from QuickBooks or PcMars", "Where your checks, bills, invoices, reports and Schedule F are in Bomcad, and how to bring your prior books in."),
    ("sap-crosswalk", "docs/guides/sap-crosswalk.md", "SAP crosswalk", "Where the SAP S/4HANA transactions and Business One screens you use are in Bomcad."),
    ("formats", "docs/guides/3d-file-formats.md", "3D files and SolidWorks export", "Which STEP, 3MF, glTF, STL, OBJ and PDF files Bomcad opens, and how to export them from SolidWorks."),
]

CAD_PAGES = [
    ("projects", "crates/project/PROJECT.md", "Project folders", "How a CAD project folder holds bomcad.toml, the parts catalog, prints, fit checks and assembly guides."),
    ("fit", "crates/fit/FIT.md", "Fit checks", "How clearance, interference and travel between mating parts are measured."),
    ("print", "crates/print/PRINT.md", "3D print estimates", "How print time and filament are read from sliced G-code and 3MF files."),
    ("remote", "docs/guides/remote-access.md", "Remote access", "From a phone or tablet, look at the CAD projects open in the Mac app you build from source, encrypted end to end."),
]

TOOL_PAGES = [
    ("commands", "crates/cli/COMMANDS.md", "Command line", "The bomcad command line, with example output."),
    ("agent-tools", "crates/tools/TOOLS.md", "AI assistant tools", "What an AI assistant connected through bomcad mcp can read, and what it can only propose for a person to approve."),
    ("plugin", "plugin/README.md", "Editor plugin", "The 3D viewer and side panel for Claude Code, Codex and Antigravity."),
    ("server-api", "contracts/README.md", "HTTP & OData API", "The endpoints a program calls, how it signs in, and the OpenAPI file."),
    ("viewer", "web/viewer/README.md", "Web 3D viewer", "Put the <bomcad-viewer> 3D component on your own web page."),
    ("links", "crates/link/LINKS.md", "Links", "How a link names one view of a CAD project, such as a part, a fit or a print, so you and an AI assistant open the same thing."),
    ("picks", "crates/pick/GRAMMAR.md", "Geometry references", "The text the 3D viewer copies when you click a face or an edge."),
]

PAGES = SETUP_PAGES + CAD_PAGES + TOOL_PAGES

# Hand-written pages that carry the shared header and footer: the page under docs/, the way back
# to docs/, and the header link it sits under.
HAND_WRITTEN_PAGES = [
    ("support/index.html", "../", "support"),
    ("privacy/index.html", "../", None),
    ("contributors/index.html", "../", None),
]

# The web viewer as a site serves it: README's "Files to copy", three.js with its licence, and the
# sample's assembly beside it.
VIEWER = ROOT / "web/viewer"
VIEWER_FILES = [
    "bomcad-viewer.js", "scene-file.js", "digest.js", "fit.js", "edges.js", "edges-worker.js", "surface.js", "regions.js", "pick-text.js",
    "vendor/three/LICENSE", "vendor/three/three.module.js", "vendor/three/three.core.js",
    "vendor/three/addons/TrackballControls.js", "vendor/three/addons/RoomEnvironment.js",
    "vendor/three/addons/LineSegments2.js", "vendor/three/addons/LineSegmentsGeometry.js", "vendor/three/addons/LineMaterial.js",
]
SAMPLE_SCENE = ROOT / "examples/ranch-monitor/cad/ranch-monitor.mesh"
BY_SOURCE = {source: slug for slug, source, _, _ in PAGES}

WORDMARK = (
    '<svg class="wordmark" xmlns="http://www.w3.org/2000/svg" viewBox="-20 20 3534 810" width="88" height="20" '
    'aria-hidden="true">' + "{paths}" + "</svg>"
)


def wordmark():
    source = (BRAND / "wordmark.svg").read_text()
    group = source[source.index("<g fill") : source.rindex("</g>") + 4]
    return WORDMARK.format(paths=group.replace('fill="#1F2629"', 'fill="currentColor"').replace("\n", ""))


def header(prefix, current, route=None, tool=False, show_workflows=True):
    brand = f'<a class="brand" href="{prefix or "./"}"><img src="{prefix}brand/mark.svg" width="28" height="28" alt="">{wordmark()}<span class="visually-hidden">Bomcad home</span></a>'
    if tool:
        workflows = f'<a href="{prefix}erp/">All workflows</a>' if show_workflows else ""
        return f'<header class="tool-site"><div class="bar">{brand}{workflows}{studios.feedback()}</div></header>'

    def item(href, label, key):
        here = ' aria-current="page"' if key == current else ""
        return f'<a href="{prefix}{href}"{here}>{label}</a>'

    get = studios.invitation(route or current) + "#get" if current in studios.STUDIOS else "#get"
    if current in studios.STUDIOS:
        start = route or current
        trial = "" if route else f'<a class="button" href="{prefix}{studios.trial(start)}">Open sample <span aria-hidden="true">→</span></a>'
    else:
        trial = f'<details class="trial"><summary class="button">Try in browser <span aria-hidden="true">⌄</span></summary>{studios.entrances(prefix)}</details>'
    install = "" if route in ("inventory", "capex", "billing", "tickets", "change") else f'<div class="install"><a href="{prefix}{get}">Download</a>{trial}</div>\n'
    return (
        '<header class="site">\n<div class="bar">\n'
        + brand + '\n<nav aria-label="Site">'
        + item("#studios", "Studios", "studios")
        + item("erp/", "Workflows", "erp")
        + item("samples/", "Samples", "samples")
        + item(get, "Pricing", "pricing")
        + item("reference/", "Guides", "reference")
        + item("support/", "Support", "support")
        + '</nav>\n' + install + '</div>\n</header>'
    )


def footer(prefix, current, route=None, tool=False):
    get = studios.invitation(route or current) + "#get" if current in studios.STUDIOS else "#get"
    if tool:
        studio = studios.STUDIOS[current].name
        return f"""<footer class="tool-site tool-footer"><nav class="bar" aria-label="Bomcad">
  <a href="{prefix}{current}/">Bomcad {studio}</a>
  <a href="{prefix}{get}">Download Bomcad</a>
  <a href="{prefix}privacy/#this-site">Privacy</a>
</nav><script type="module" src="{prefix}site.js"></script></footer>"""

    return (
        '<footer class="site">\n<div class="bar">\n'
        f'<p>Made by Derek Bredensteiner · <a class="maker" href="{MAKER}">derekbreden.com</a>. Free software under the <a href="{REPO}/blob/main/LICENSE">MIT license</a>.</p>\n'
        '<nav aria-label="Footer">'
        + f'<a href="{prefix}erp/">Workflows</a>'
        + f'<a href="{prefix}samples/">Samples</a>'
        + f'<a href="{prefix}reference/">Reference</a>'
        + f'<a href="{prefix}support/">Support</a>'
        + f'<a href="{prefix}reference/plugin/">Connect an assistant</a>'
        + f'<a href="{prefix}privacy/">Privacy</a>'
        + f'<a href="{prefix}contributors/">Contributors</a>'
        + f'<a href="{REPO}">GitHub</a>'
        + f'<a href="{prefix}{get}">Download</a>'
        + "</nav>\n</div>\n"
        + f'<script type="module" src="{prefix}site.js"></script>\n</footer>'
    )


def page(title, description, prefix, current, body, extra="", route=None, tool=False, show_workflows=True, html_attrs=""):
    tool_assets = f' data-tool-assets="{prefix}try/"' if tool else ""
    return f"""<!doctype html>
<html lang="en" data-theme="light"{html_attrs}{tool_assets}>
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{html.escape(title)}</title>
<meta name="description" content="{html.escape(description)}">
<link rel="icon" href="{prefix}brand/favicon-32.png" sizes="32x32">
<link rel="apple-touch-icon" href="{prefix}brand/favicon-180.png">
<link rel="stylesheet" href="{prefix}site.css">{extra}
</head>
<body>
<a class="skip" href="#content">Skip to content</a>
{header(prefix, current, route, tool, show_workflows=show_workflows)}
{body}
{footer(prefix, current, route, tool)}
</body>
</html>
"""


# --- Markdown -------------------------------------------------------------------------------

CODE_SPAN = re.compile(r"(`+)(.+?)\1", re.S)
LINK = re.compile(r"\[((?:[^\[\]]|\[[^\]]*\])+)\]\(([^)\s]+)\)")
BOLD = re.compile(r"\*\*(.+?)\*\*", re.S)
ITALIC = re.compile(r"(?<![\w*])\*(?![\s*])(.+?)(?<![\s*])\*(?![\w*])", re.S)
ITEM = re.compile(r"^( *)([-*]|\d+\.) +(.*)$")
FENCE = re.compile(r"^( *)(```+|~~~+) *([\w-]*)")
HEADING = re.compile(r"^(#{1,6}) +(.*?)(?: +#+)? *$")
TABLE_RULE = re.compile(r"^\|? *:?-+:? *(\| *:?-+:? *)*\|? *$")


def slug(text):
    """GitHub's heading anchors: lower case, punctuation dropped, spaces to hyphens."""
    text = text.lower()
    text = re.sub(r"[^\w\- ]", "", text)
    return text.replace(" ", "-")


class Markdown:
    """The page's first level-one heading is kept apart as its title (title, title_html); the
    level-two headings are kept as its contents (toc)."""

    def __init__(self, resolve):
        self.resolve = resolve
        self.used = {}
        self.toc = []
        self.title = None
        self.title_html = None

    # inline

    def inline(self, text):
        """Links first (their labels may hold code), then code spans, then emphasis."""
        codes = [match.span() for match in CODE_SPAN.finditer(text)]
        parts, last = [], 0
        for match in LINK.finditer(text):
            if any(start < match.start() < end for start, end in codes):
                continue
            parts.append(self.code(text[last : match.start()]))
            href = html.escape(self.resolve(match.group(2)))
            parts.append(f'<a href="{href}">{self.inline(match.group(1))}</a>')
            last = match.end()
        parts.append(self.code(text[last:]))
        return "".join(parts)

    def code(self, text):
        tokens = []

        def hold(match):
            code = match.group(2)
            if code.startswith(" ") and code.endswith(" ") and code.strip():
                code = code[1:-1]
            tokens.append("<code>" + html.escape(code, quote=False) + "</code>")
            return f"\x00CODE{len(tokens) - 1}\x00"

        held = CODE_SPAN.sub(hold, text)
        rendered = self.emphasis(held)
        for idx, snippet in enumerate(tokens):
            rendered = rendered.replace(f"\x00CODE{idx}\x00", snippet)
        return rendered

    @staticmethod
    def emphasis(text):
        text = html.escape(text, quote=False)
        text = re.sub(r"&lt;br\s*/?&gt;", "<br>", text)
        text = BOLD.sub(r"<strong>\1</strong>", text)
        return ITALIC.sub(r"<em>\1</em>", text)

    # blocks

    def starts_block(self, lines, i):
        line = lines[i]
        return bool(
            FENCE.match(line)
            or HEADING.match(line)
            or ITEM.match(line)
            or (line.strip().startswith("|") and i + 1 < len(lines) and TABLE_RULE.match(lines[i + 1].strip()))
        )

    def blocks(self, lines):
        out, i = [], 0
        while i < len(lines):
            line = lines[i]
            if not line.strip():
                i += 1
                continue
            fence = FENCE.match(line)
            if fence:
                indent, marker, language = len(fence.group(1)), fence.group(2), fence.group(3)
                body = []
                i += 1
                while i < len(lines) and not lines[i].strip().startswith(marker):
                    body.append(lines[i][indent:] if lines[i][:indent].strip() == "" else lines[i].lstrip())
                    i += 1
                i += 1
                cls = f' class="language-{language}"' if language else ""
                out.append(f"<pre><code{cls}>" + html.escape("\n".join(body), quote=False) + "</code></pre>")
                continue
            heading = HEADING.match(line)
            if heading:
                rendered = self.heading(len(heading.group(1)), heading.group(2))
                if rendered:
                    out.append(rendered)
                i += 1
                continue
            if re.match(r"^ {0,3}([-*_])( *\1){2,} *$", line):
                out.append("<hr>")
                i += 1
                continue
            if line.strip().startswith("|") and i + 1 < len(lines) and TABLE_RULE.match(lines[i + 1].strip()):
                i = self.table(lines, i, out)
                continue
            if ITEM.match(line):
                i = self.list(lines, i, out)
                continue
            paragraph = []
            while i < len(lines) and lines[i].strip() and not (paragraph and self.starts_block(lines, i)):
                paragraph.append(lines[i].strip())
                i += 1
            out.append("<p>" + self.inline("\n".join(paragraph)) + "</p>")
        return "\n".join(out)

    def heading(self, level, text):
        inner = self.inline(text)
        plain = html.unescape(re.sub(r"<[^>]+>", "", inner))
        base = slug(plain)
        count = self.used.get(base, 0)
        self.used[base] = count + 1
        ident = base if count == 0 else f"{base}-{count}"
        if level == 1 and self.title is None:
            self.title = plain
            self.title_html = f'<h1 id="{ident}">{inner}</h1>'
            return ""
        if level == 2:
            self.toc.append((ident, inner))
        return f'<h{level} id="{ident}"><a class="anchor" href="#{ident}">{inner}</a></h{level}>'

    @staticmethod
    def cells(row):
        row = row.strip()
        row = row[1:] if row.startswith("|") else row
        row = row[:-1] if row.endswith("|") else row
        cells, current, code, idx = [], "", False, 0
        while idx < len(row):
            ch = row[idx]
            if ch == "\\" and not code and idx + 1 < len(row) and row[idx + 1] == "|":
                current += "|"
                idx += 2
                continue
            if ch == "`":
                code = not code
            if ch == "|" and not code:
                cells.append(current.strip())
                current = ""
            else:
                current += ch
            idx += 1
        cells.append(current.strip())
        return cells

    def table(self, lines, i, out):
        head = self.cells(lines[i])
        aligns = []
        for cell in self.cells(lines[i + 1]):
            aligns.append("right" if cell.endswith(":") and not cell.startswith(":") else "center" if cell.startswith(":") and cell.endswith(":") else None)
        i += 2

        # On a phone each row reads as a block, every cell after the first under its column's name.
        labels = [html.unescape(re.sub(r"<[^>]+>", "", self.inline(cell))) for cell in head]

        def row(tag, cells):
            out_cells = []
            for n, cell in enumerate(cells):
                align = aligns[n] if n < len(aligns) else None
                style = f' style="text-align:{align}"' if align else ""
                scope = ' scope="col"' if tag == "th" else ""
                label = labels[n] if tag == "td" and 0 < n < len(labels) and labels[n] else ""
                label = f' data-label="{html.escape(label)}"' if label else ""
                out_cells.append(f"<{tag}{scope}{label}{style}>{self.inline(cell)}</{tag}>")
            return "<tr>" + "".join(out_cells) + "</tr>"

        body = []
        while i < len(lines) and lines[i].strip().startswith("|"):
            body.append(row("td", self.cells(lines[i])))
            i += 1
        out.append('<div class="table"><table>\n<thead>' + row("th", head) + "</thead>\n<tbody>\n" + "\n".join(body) + "\n</tbody>\n</table></div>")
        return i

    def list(self, lines, i, out):
        first = ITEM.match(lines[i])
        indent = len(first.group(1))
        ordered = first.group(2)[0].isdigit()
        items = []
        loose = False
        while i < len(lines):
            match = ITEM.match(lines[i])
            if not match or len(match.group(1)) != indent or match.group(2)[0].isdigit() != ordered:
                break
            content = indent + len(match.group(2)) + 1
            body = [match.group(3)]
            i += 1
            in_fence = None
            while i < len(lines):
                line = lines[i]
                if in_fence:
                    body.append(line[content:] if line[:content].strip() == "" else line.lstrip())
                    if line.strip().startswith(in_fence):
                        in_fence = None
                    i += 1
                    continue
                if not line.strip():
                    following = next((l for l in lines[i + 1 :] if l.strip()), None)
                    if following is not None and len(following) - len(following.lstrip()) >= content:
                        body.append("")
                        i += 1
                        continue
                    break
                lead = len(line) - len(line.lstrip())
                nested = ITEM.match(line)
                if nested and lead <= indent:
                    break
                if lead < content and self.starts_block(lines, i) and not nested:
                    break
                fence = FENCE.match(line)
                if fence:
                    in_fence = fence.group(2)
                body.append(line[content:] if lead >= content else line.strip())
                i += 1
            rendered = self.blocks(body)
            items.append(rendered)
            if i < len(lines) and not lines[i].strip():
                following = next((n for n in range(i, len(lines)) if lines[n].strip()), None)
                nxt = ITEM.match(lines[following]) if following is not None else None
                if nxt and len(nxt.group(1)) == indent:
                    loose = True
                    i = following
                    continue
                break
        tag = "ol" if ordered else "ul"
        html_items = []
        for rendered in items:
            if not loose and rendered.startswith("<p>"):
                end = rendered.find("</p>")
                rendered = rendered[3:end] + rendered[end + 4 :]
            html_items.append("<li>" + rendered + "</li>")
        out.append(f"<{tag}>" + "\n".join(html_items) + f"</{tag}>")
        return i


# --- Pages ----------------------------------------------------------------------------------


def resolver(source):
    folder = posixpath.dirname(source)

    def resolve(href):
        if re.match(r"^[a-z]+:", href) or href.startswith("#"):
            return href
        path, _, fragment = href.partition("#")
        target = posixpath.normpath(posixpath.join(folder, path))
        if target in BY_SOURCE:
            return f"../{BY_SOURCE[target]}/" + (f"#{fragment}" if fragment else "")
        kind = "tree" if path.endswith("/") or not posixpath.splitext(target)[1] else "blob"
        return f"{REPO}/{kind}/main/{target}" + (f"#{fragment}" if fragment else "")

    return resolve


# The contents beside a page on a wide screen, folded under its title on a narrow one. The script
# sits right after the contents so it folds them before the page is drawn; without it they stay open.
CONTENTS_SCRIPT = """<script>
{
  const contents = document.currentScript.previousElementSibling.querySelector("details");
  const wide = matchMedia("(min-width: 64rem)");
  const fit = () => { contents.open = wide.matches; };
  fit();
  wide.addEventListener("change", fit);
}
</script>
"""


def reference_page(source, label, summary):
    markdown = Markdown(resolver(source))
    body = markdown.blocks((ROOT / source).read_text().replace("\r\n", "\n").split("\n"))
    title = markdown.title_html or f"<h1>{html.escape(label)}</h1>"
    contents = ""
    if len(markdown.toc) > 2:
        items = "".join(f'<li><a href="#{ident}">{inner}</a></li>' for ident, inner in markdown.toc)
        contents = f'<nav class="contents" aria-label="On this page"><details open><summary>On this page</summary><ol>{items}</ol></details></nav>\n{CONTENTS_SCRIPT}'
    main = (
        '<main id="content" class="reference">\n<div class="doc">\n'
        f'<header class="doc-head">\n<p class="crumbs"><a href="../">Reference</a></p>\n{title}\n</header>\n'
        f"{contents}<article>\n{body}\n</article>\n"
        "</div>\n</main>"
    )
    return page(f"{markdown.title or label} · Bomcad", summary, "../../", "reference", main)


def reference_index():
    def section(ident, title, about, pages):
        rows = "\n".join(
            f'<li><a href="{slug_name}/">{html.escape(label)}</a><p>{html.escape(summary)}</p></li>'
            for slug_name, _, label, summary in pages
        )
        return (
            f'<section aria-labelledby="{ident}">\n'
            f'<h2 id="{ident}"><a class="anchor" href="#{ident}">{title}</a></h2>\n'
            f'<p class="soft">{about}</p>\n'
            f'<ul class="index">\n{rows}\n</ul>\n'
            "</section>"
        )

    sections = "\n".join([
        section("setup", "Setting up and moving in",
                "A server for your team, and where the screens and files you know from other software are in Bomcad.",
                SETUP_PAGES),
        section("cad", "CAD projects",
                "How Bomcad reads a project folder, checks how parts fit and estimates prints, and how to see your projects from a phone.",
                CAD_PAGES),
        section("tools", "Command line, API and AI assistants",
                "For scripting Bomcad, connecting another program or an AI assistant, and putting the 3D viewer on your own site.",
                TOOL_PAGES),
    ])
    main = f"""<main id="content">
<section class="page-head" aria-labelledby="ref-title">
<div class="wrap">
<h1 id="ref-title">Reference</h1>
<p class="lead">Guides for running a team server and moving in from QuickBooks, PcMars, SAP or SolidWorks, and manuals for CAD projects, the command line, the API and AI assistants.</p>
</div>
</section>
<div class="index-wrap">
{sections}
</div>
</main>"""
    return page(
        "Reference · Bomcad",
        "Guides for a Bomcad team server and for moving in from QuickBooks, PcMars, SAP or SolidWorks, and manuals for CAD projects, the command line, the API and AI assistants.",
        "../",
        "reference",
        main,
    )


def remove_unlisted_reference_pages(out):
    """A page leaves the site when it leaves the lists above."""
    listed = {slug_name for slug_name, *_ in PAGES}
    for folder in sorted(out.iterdir()):
        if folder.is_dir() and folder.name not in listed:
            shutil.rmtree(folder)
            print(f"removed {folder.relative_to(DOCS)}/, which no list names")


def sync_site_chrome():
    """Give every hand-written page the shared header and footer."""
    for rel, prefix, current in HAND_WRITTEN_PAGES:
        path = DOCS / rel
        original = path.read_text()
        updated = re.sub(r'<header class="site">.*?</header>', lambda _: header(prefix, current), original, count=1, flags=re.S)
        updated = re.sub(r'<footer class="site">.*?</footer>', lambda _: footer(prefix, current), updated, count=1, flags=re.S)
        if updated != original:
            path.write_text(updated)


SOURCE = [
    "app/*.swift", "app/*.c", "app/*.h", "app/*.modulemap", "app/*.metal",
    "crates/*.rs", "crates/*.h", "crates/*.wgsl", "step/*.js", "step/*.cjs", "step/*.mjs",
]


def model_name(model):
    """A model as people write it: claude-opus-5-5 is Claude Opus 5.5, gpt-6.3-astra is GPT-6.3 Astra,
    and a release date in the name is left out."""
    words, version = [], []
    for token in model.split("-"):
        if re.fullmatch(r"\d{8}", token):
            continue
        if re.fullmatch(r"[\d.]+", token):
            version.append(token)
            continue
        if version:
            words.append(".".join(version))
            version = []
        words.append("GPT" if token.lower() == "gpt" else token[:1].upper() + token[1:])
    if version:
        words.append(".".join(version))
    return " ".join(words).replace("GPT ", "GPT-", 1)


def model_credits(records):
    """One row per model that wrote source commits, most commits first, each linking to its latest."""
    counts = Counter()
    apps = defaultdict(set)
    latest = {}
    for row in records:
        sha, _, trailer = row.partition("|")
        fields = [field.strip() for field in trailer.split(",")]
        if "|" in trailer:
            model = "Several models"
        elif len(fields) < 2 or not fields[1]:
            model = "No model named"
        else:
            model = model_name(fields[1])
            if fields[0]:
                apps[model].add(fields[0])
        counts[model] += 1
        latest.setdefault(model, sha)

    rows = ['<ul class="credits">']
    for model, count in counts.most_common():
        noun = "commit" if count == 1 else "commits"
        app = f'<span class="model-app">{html.escape(", ".join(sorted(apps[model])))}</span>' if apps[model] else ""
        rows.append(
            f'  <li><a href="{REPO}/commit/{latest[model]}">'
            f'<span class="model-name">{html.escape(model)}</span>{app}'
            f'<span class="model-count">{count:,} {noun}</span></a></li>'
        )
    rows.append("</ul>")
    return "\n      ".join(rows)


def update_credits():
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()

    if not (ROOT / ".git").exists() or git("rev-parse", "--is-shallow-repository") == "true":
        print("Keeping the published credits because the full Git history is unavailable.")
        return
    history = git("log", "--no-merges", "--format=%H|%(trailers:key=Model,valueonly,unfold,separator=%x7c)", "--", *SOURCE)
    if not history:
        return
    path = DOCS / "contributors" / "index.html"
    if not path.is_file():
        return
    start, end = "<!-- credits -->", "<!-- end credits -->"
    before, region = path.read_text().split(start)
    _, after = region.split(end)
    path.write_text(f"{before}{start}\n      {model_credits(history.splitlines())}\n      {end}{after}")


def write_discovery(studio_routes):
    site = "https://" + (DOCS / "CNAME").read_text().strip() + "/"
    guides = ["reference/", *(f"reference/{slug}/" for slug, _, _, _ in PAGES)]
    routes = [*studio_routes, *guides, *(path.removesuffix("index.html") for path, _, _ in HAND_WRITTEN_PAGES)]
    urls = "\n".join(f"  <url><loc>{html.escape(site + route)}</loc></url>" for route in sorted(routes))
    (DOCS / "sitemap.xml").write_text(
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'
        f"{urls}\n</urlset>\n"
    )
    (DOCS / "robots.txt").write_text(f"User-agent: *\nSitemap: {site}sitemap.xml\n")


def main():
    global DOCS
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--output", type=Path, help="assemble the site in a new directory, leaving docs untouched")
    only = parser.add_mutually_exclusive_group()
    only.add_argument("--credits-only", action="store_true", help="refresh only the contributors list")
    only.add_argument("--pages-only", action="store_true", help="rebuild home, studios, workflows, reference and shared navigation")
    options = parser.parse_args()
    if options.output:
        if options.output.resolve().is_relative_to(DOCS):
            parser.error("Choose an output folder outside docs")
        DOCS = shutil.copytree(DOCS, options.output)
    if not options.pages_only:
        update_credits()
        if options.credits_only:
            return

    out = DOCS / "reference"
    out.mkdir(exist_ok=True)
    (out / "index.html").write_text(reference_index())
    for slug_name, source, label, summary in PAGES:
        folder = out / slug_name
        folder.mkdir(exist_ok=True)
        (folder / "index.html").write_text(reference_page(source, label, summary))
    remove_unlisted_reference_pages(out)
    sync_site_chrome()
    write_discovery(studios.write_pages(DOCS, page))
    print(f"wrote home, {len(studios.STUDIOS)} studios, {len(studios.WORKFLOWS)} workflows, samples and {len(PAGES) + 1} reference pages")
    if not options.pages_only:
        copy_brand()
        copy_viewer()


def copy_brand():
    out = DOCS / "brand"
    out.mkdir(exist_ok=True)
    for name in ("mark.svg", "favicon-32.png", "favicon-180.png", "previews/icon-128.png"):
        shutil.copyfile(BRAND / name, out / Path(name).name)


def copy_viewer():
    out = DOCS / "viewer"
    if out.exists():
        shutil.rmtree(out)
    for name in VIEWER_FILES:
        target = out / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(VIEWER / name, target)
    shutil.copyfile(SAMPLE_SCENE, out / SAMPLE_SCENE.name)
    size = sum(f.stat().st_size for f in out.rglob("*") if f.is_file())
    print(f"copied the viewer and {SAMPLE_SCENE.name} to {out}/ ({size:,} bytes)")


if __name__ == "__main__":
    main()

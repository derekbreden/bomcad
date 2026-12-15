#!/usr/bin/env python3
"""Build the reference pages, refresh the model credits and sync the web assets.

    python3 scripts/build-site.py
    python3 scripts/build-site.py --credits-only
    python3 scripts/build-site.py --reference-only

Standard library only. The converter reads what the references use: ATX headings, paragraphs,
fenced code, tables, nested lists, rules, inline code, links, bold and italics.
"""

import argparse
import html
import math
import posixpath
import re
import shutil
import subprocess
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DOCS = ROOT / "docs"
BRAND = ROOT / "app/Brand"
REPO = "https://github.com/derekbreden/bomcad"

# slug, source, title in the index, one line on what it holds
CAD_PAGES = [
    ("links", "crates/link/LINKS.md", "Links", "How deep links open specific parts, drawings, fits, and views in the desktop app."),
    ("picks", "crates/pick/GRAMMAR.md", "Geometry references", "The coordinate text copied when you click a face or edge in the 3D viewer."),
    ("projects", "crates/project/PROJECT.md", "Project folders", "How bomcad.toml, parts catalogs, print profiles, fit checks, and assembly guides are laid out on disk."),
    ("formats", "docs/guides/3d-file-formats.md", "3D file formats & STEP export", "Supported STEP, 3MF, glTF, STL, OBJ, and 2D PDF drawing rules plus SolidWorks export tips."),
    ("fit", "crates/fit/FIT.md", "Fit checks", "How mating clearances, interference, and assembly travel are measured between parts."),
    ("print", "crates/print/PRINT.md", "3D print estimates", "How sliced G-code and 3MF files are read for slicer print time and filament usage."),
    ("viewer", "web/viewer/README.md", "Web 3D viewer", "Embed the <bomcad-viewer> component on your own site."),
]

TOOL_PAGES = [
    ("commands", "crates/cli/COMMANDS.md", "CLI commands", "Command-line reference for bomcad, with example output."),
    ("agent-tools", "crates/tools/TOOLS.md", "MCP tools", "Read-only inspection and draft-proposal tools exposed when you connect an AI assistant via bomcad mcp."),
    ("plugin", "plugin/README.md", "Editor plugin", "3D file viewer and side panel integration for Antigravity, Codex, and Claude Code."),
]

# Hand-authored HTML pages under docs/reference/ preserved on every build.
STATIC_TOOL_PAGES = [
    ("remote", "Remote access", "Opt-in remote viewing from a phone or tablet through relay.bomcad.com (or your own relay), encrypted end to end so the relay only forwards opaque packets."),
]

ERP_PAGES = [
    ("team-server", "deploy/README.md", "Team server & Docker deployment", "Self-host Bomcad for a team with Docker Compose and Caddy automatic HTTPS or standalone server archives (prebuilt packages start with release 2.1.0)."),
    ("erp-architecture", "docs/architecture/SAP-TO-BOMCAD.md", "Workspace architecture", "How company databases, event logs, multi-plant inventory, and regional tax rules are structured."),
    ("sap-crosswalk", "docs/guides/sap-crosswalk.md", "SAP crosswalk", "Plain-English mapping between SAP S/4HANA transaction codes, SAP Business One menus, and Bomcad screens."),
    ("erp-contracts", "docs/architecture/ERP-CONTRACTS.md", "Accounting & storage layout", "Double-entry ledger accounts, append-only journal storage, approval queues, and portable .tar.gz backups."),
    ("server-api", "contracts/README.md", "Local HTTP & OData API", "REST and OData endpoints, session auth, hosting flags, and OpenAPI schema."),
]

PAGES = CAD_PAGES + TOOL_PAGES + ERP_PAGES

# The web viewer as a site serves it: README's "Files to copy", three.js with its licence, and the
# sample's assembly beside it.
VIEWER = ROOT / "web/viewer"
VIEWER_FILES = [
    "bomcad-viewer.js", "scene-file.js", "digest.js", "fit.js", "edges.js", "edges-worker.js", "surface.js", "regions.js", "pick-text.js",
    "vendor/three/LICENSE", "vendor/three/three.module.js", "vendor/three/three.core.js",
    "vendor/three/addons/TrackballControls.js", "vendor/three/addons/RoomEnvironment.js",
    "vendor/three/addons/LineSegments2.js", "vendor/three/addons/LineSegmentsGeometry.js", "vendor/three/addons/LineMaterial.js",
]
SAMPLE_SCENE = ROOT / "examples/pump-mount/cad/pump-mount.mesh"
BY_SOURCE = {source: slug for slug, source, _, _ in PAGES}

WORDMARK = (
    '<svg class="wordmark" xmlns="http://www.w3.org/2000/svg" viewBox="-20 20 3534 810" width="88" height="20" '
    'aria-hidden="true">' + "{paths}" + "</svg>"
)


def wordmark():
    source = (BRAND / "wordmark.svg").read_text()
    group = source[source.index("<g fill") : source.rindex("</g>") + 4]
    return WORDMARK.format(paths=group.replace('fill="#1F2629"', 'fill="currentColor"').replace("\n", ""))


def header(prefix, current):
    def item(href, label, key):
        here = ' aria-current="page"' if key == current else ""
        return f'<a href="{prefix}{href}"{here}>{label}</a>'

    return (
        '<header class="site">\n<div class="bar">\n'
        f'<a class="brand" href="{prefix}"><img src="{prefix}brand/mark.svg" width="22" height="22" alt="">{wordmark()}<span class="visually-hidden">Bomcad home</span></a>\n'
        f'<a class="mobile-dl" href="{prefix}#get">Download</a>\n'
        '<nav aria-label="Site">'
        + item("erp/", "Workflows", "erp")
        + item("personas/", "Examples", "personas")
        + item("reference/", "Reference", "reference")
        + item("support/", "Support", "support")
        + f'<a href="{REPO}">GitHub</a>'
        + f'<a class="nav-cta" href="{prefix}#get">Download</a>'
        + "</nav>\n</div>\n</header>"
    )


def footer(prefix):
    return (
        '<footer class="site">\n<div class="bar">\n'
        f'<p>Bomcad is free software under the <a href="{REPO}/blob/main/LICENSE">MIT license</a>.</p>\n'
        '<nav aria-label="Footer">'
        + f'<a href="{prefix}erp/">Workflows</a>'
        + f'<a href="{prefix}personas/">Examples</a>'
        + f'<a href="{prefix}reference/">Reference</a>'
        + f'<a href="{prefix}support/">Support</a>'
        + f'<a href="{prefix}privacy/">Privacy</a>'
        + f'<a href="{prefix}contributors/">Contributors</a>'
        + f'<a href="{REPO}">GitHub</a>'
        + f'<a href="{prefix}#get">Download</a>'
        + "</nav>\n</div>\n</footer>"
    )


def page(title, description, prefix, current, body):
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{html.escape(title)}</title>
<meta name="description" content="{html.escape(description)}">
<link rel="icon" href="{prefix}brand/favicon-32.png" sizes="32x32">
<link rel="apple-touch-icon" href="{prefix}brand/favicon-180.png">
<link rel="stylesheet" href="{prefix}site.css">
</head>
<body>
<a class="skip" href="#content">Skip to content</a>
{header(prefix, current)}
{body}
{footer(prefix)}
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
    def __init__(self, resolve):
        self.resolve = resolve
        self.used = {}
        self.toc = []
        self.title = None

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
                out.append(self.heading(len(heading.group(1)), heading.group(2)))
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
            return f'<h1 id="{ident}">{inner}</h1>'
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

        def row(tag, cells):
            out_cells = []
            for n, cell in enumerate(cells):
                align = aligns[n] if n < len(aligns) else None
                style = f' style="text-align:{align}"' if align else ""
                scope = ' scope="col"' if tag == "th" else ""
                out_cells.append(f"<{tag}{scope}{style}>{self.inline(cell)}</{tag}>")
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


BUYER_GUIDES = {"team-server", "formats", "sap-crosswalk"}


def reference_page(slug_name, source, label, summary):
    markdown = Markdown(resolver(source))
    body = markdown.blocks((ROOT / source).read_text().replace("\r\n", "\n").split("\n"))
    contents = "".join(f'<li><a href="#{ident}">{inner}</a></li>' for ident, inner in markdown.toc)
    toc = f'<nav class="toc" aria-label="On this page"><h2>On this page</h2><ol>{contents}</ol></nav>\n' if len(markdown.toc) > 2 else ""
    source_footer = (
        ""
        if slug_name in BUYER_GUIDES
        else f'<p class="source">This page is <a href="{REPO}/blob/main/{source}"><code>{source}</code></a>, rendered.</p>\n'
    )
    main = (
        '<main id="content" class="reference">\n'
        f'<p class="crumbs"><a href="../">Reference</a></p>\n'
        f"{toc}<article>\n{body}\n"
        f"{source_footer}"
        "</article>\n</main>"
    )
    title = f"{markdown.title or label} · bomcad reference"
    return page(title, summary, "../../", "reference", main)


def reference_index():
    cad_items = [
        (slug_name, label, summary) for slug_name, _, label, summary in CAD_PAGES
    ]
    tool_items = [
        (slug_name, label, summary) for slug_name, _, label, summary in TOOL_PAGES
    ] + [
        (slug_name, label, summary)
        for slug_name, label, summary in STATIC_TOOL_PAGES
        if (DOCS / "reference" / slug_name / "index.html").is_file()
    ]
    erp_items = [
        (slug_name, label, summary) for slug_name, _, label, summary in ERP_PAGES
    ]

    def render_list(items):
        return "\n".join(
            f'<li><a href="{slug_name}/">{html.escape(label)}</a><p>{html.escape(summary)}</p></li>'
            for slug_name, label, summary in items
        )

    main = f"""<main id="content">
<section class="page-head" aria-labelledby="ref-title">
<div class="wrap">
<p class="eyebrow">Documentation</p>
<h1 id="ref-title">Reference</h1>
<p class="lead">Manuals for team server deployment, accounting storage, 3D file formats, command-line tools, and optional AI assistant integrations.</p>
</div>
</section>
<div class="ref-wrap">
<div class="ref-body">
<section aria-labelledby="workspace-server-docs">
<h2 id="workspace-server-docs"><a class="anchor" href="#workspace-server-docs">Workspaces, accounting &amp; server</a></h2>
<p class="soft" style="margin-top:0.5rem">How company SQLite files, journal storage, SAP mappings, and local team hosting work.</p>
<ul class="index">
{render_list(erp_items)}
</ul>
</section>
<section aria-labelledby="hardware-cad-tools" style="margin-top:3rem">
<h2 id="hardware-cad-tools"><a class="anchor" href="#hardware-cad-tools">3D files &amp; geometry</a></h2>
<p class="soft" style="margin-top:0.5rem">Supported CAD and print file formats, project folder layout, clearance checks, and the embeddable viewer.</p>
<ul class="index">
{render_list(cad_items)}
</ul>
</section>
<section aria-labelledby="cli-and-integrations" style="margin-top:3rem">
<h2 id="cli-and-integrations"><a class="anchor" href="#cli-and-integrations">CLI, MCP &amp; remote access</a></h2>
<p class="soft" style="margin-top:0.5rem">Command-line subcommands, opt-in AI assistant tools (Model Context Protocol), editor plugins, and encrypted phone viewing.</p>
<ul class="index">
{render_list(tool_items)}
</ul>
</section>
</div>
</div>
</main>"""
    return page(
        "Reference · Bomcad",
        "Technical documentation for Bomcad file formats, accounting storage, SAP transaction crosswalks, CLI commands, and local server APIs.",
        "../",
        "reference",
        main,
    )


def sync_static_reference_pages(out):
    """Keep the shared site header and footer synchronized on hand-authored reference pages such as remote/."""
    site_header = header("../../", "reference")
    site_footer = footer("../../")
    for slug_name, _, _ in STATIC_TOOL_PAGES:
        target = out / slug_name / "index.html"
        if not target.is_file():
            continue
        original = target.read_text()
        updated = re.sub(
            r'<header class="site">.*?</header>',
            lambda _: site_header,
            original,
            count=1,
            flags=re.S,
        )
        updated = re.sub(
            r'<footer class="site">.*?</footer>',
            lambda _: site_footer,
            updated,
            count=1,
            flags=re.S,
        )
        if updated != original:
            target.write_text(updated)


SOURCE = [
    "app/*.swift", "app/*.c", "app/*.h", "app/*.modulemap", "app/*.metal",
    "crates/*.rs", "crates/*.h", "crates/*.wgsl", "step/*.js", "step/*.cjs", "step/*.mjs",
]
MODELS = {
    "claude-fable-5-2": ("Claude Fable 5.2", "var(--fable)"),
    "gpt-6.3-astra": ("GPT-6.3 Astra", "var(--astra)"),
    "gemini-4-neon": ("Gemini 4 Neon", "var(--neon)"),
}


def sector(start, end):
    def point(turn):
        radians = math.tau * turn
        return f"{100 * math.sin(radians):.5f},{-100 * math.cos(radians):.5f}"

    if end - start == 1:
        return '<circle r="100"/>'
    large = int(end - start > 0.5)
    return f'<path d="M0,0 L{point(start)} A100,100 0 {large},1 {point(end)} Z"/>'


def model_shares(records):
    counts = Counter()
    apps = defaultdict(set)
    latest = {}
    for row in records:
        sha, _, trailer = row.partition("|")
        fields = [field.strip() for field in trailer.split(",")]
        if "|" in trailer:
            model = "Multiple credits"
        elif len(fields) < 2 or not fields[1]:
            model = "Unspecified"
        else:
            model = fields[1]
            if fields[0]:
                apps[model].add(fields[0])
        counts[model] += 1
        latest.setdefault(model, sha)

    total = sum(counts.values())
    noun = "commit" if total == 1 else "commits"
    parts = [f'<figcaption>Share of {total} source {noun} by model</figcaption>', '<ul role="list">']
    offset = 0
    for i, (model, count) in enumerate(counts.most_common()):
        label, color = MODELS.get(model, (model, f"hsl({(i * 137) % 360} 56% 53%)"))
        name = html.escape(label)
        harness = html.escape(", ".join(sorted(apps[model])))
        wedge = sector(offset / total, (offset + count) / total)
        offset += count
        percent = f"{100 * count / total:.1f}%"
        noun = "commit" if count == 1 else "commits"
        parts.append(
            f'  <li style="--slice:{color}">'
            f'<a href="{REPO}/commit/{latest[model]}">'
            f'<svg viewBox="-104 -104 208 208" aria-hidden="true">{wedge}</svg>'
            f'<span>{name}<small>{harness}</small></span>'
            f'<span class="credit-count">{count} {noun}</span><strong>{percent}</strong>'
            '</a></li>'
        )
    return "\n      ".join([*parts, "</ul>"])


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
    start, end = "<!-- model shares -->", "<!-- end model shares -->"
    before, region = path.read_text().split(start)
    _, after = region.split(end)
    path.write_text(f"{before}{start}\n      {model_shares(history.splitlines())}\n      {end}{after}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--credits-only", action="store_true", help="refresh only the homepage pie chart")
    parser.add_argument(
        "--reference-only",
        action="store_true",
        help="rebuild only docs/reference/* without modifying docs/index.html or copying assets",
    )
    options = parser.parse_args()
    if not options.reference_only:
        update_credits()
        if options.credits_only:
            return

    out = DOCS / "reference"
    out.mkdir(exist_ok=True)
    (out / "index.html").write_text(reference_index())
    for slug_name, source, label, summary in PAGES:
        folder = out / slug_name
        folder.mkdir(exist_ok=True)
        (folder / "index.html").write_text(reference_page(slug_name, source, label, summary))
    sync_static_reference_pages(out)
    print(f"wrote {len(PAGES) + 1} pages under {out.relative_to(ROOT)}/")
    if not options.reference_only:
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
    print(f"copied the viewer and {SAMPLE_SCENE.name} to {out.relative_to(ROOT)}/ ({size:,} bytes)")


if __name__ == "__main__":
    main()

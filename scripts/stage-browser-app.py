#!/usr/bin/env python3
"""Stage the browser sample and wire public workflow pages to the same build."""

import argparse
import os
from pathlib import Path
import shutil


ASSETS = "<!-- Public workflow assets -->"
END_ASSETS = "<!-- End public workflow assets -->"
READER = Path("step/node_modules/occt-import-js/dist")


def stage(dest, app):
    dest.mkdir(parents=True, exist_ok=True)
    for name in ("assets", "viewer", "step"):
        shutil.copytree(app / name, dest / name, dirs_exist_ok=True)
    shutil.copyfile(app / "icon.svg", dest / "icon.svg")
    index = (app / "index.html").read_text()
    sample = index.replace("<html ", '<html data-sample data-tool-assets="./" ', 1)
    (dest / "index.html").write_text(
        "\n".join(line for line in sample.splitlines() if 'rel="manifest"' not in line) + "\n"
    )
    for name in ("occt-import-js.js", "occt-import-js.wasm", "license.occt-import-js.txt", "license.occt.txt"):
        shutil.copyfile(READER / name, dest / "step" / name)

    pages = {page: page.read_text() for page in sorted(dest.parent.glob("*/index.html"))}
    pages = {page: html for page, html in pages.items() if ASSETS in html}
    if pages:
        entry = (app / "public-workflow.html").read_text()
        tags = entry.split("<head>", 1)[1].split("</head>", 1)[0].strip()
        for page, html in pages.items():
            prefix = Path(os.path.relpath(dest, page.parent)).as_posix()
            assets = tags.replace('"./assets/', f'"{prefix}/assets/')
            above, body = html.split(ASSETS, 1)
            _, below = body.split(END_ASSETS, 1)
            page.write_text(f"{above}{ASSETS}\n{assets}\n{END_ASSETS}{below}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", nargs="?", type=Path, default=Path("docs/try"))
    parser.add_argument("app", nargs="?", type=Path, default=Path("web/app/dist"))
    options = parser.parse_args()
    stage(options.destination, options.app)

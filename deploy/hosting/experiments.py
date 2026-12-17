"""Prepare private, unpurchased acquisition experiments for the operator."""
import base64
import json
from pathlib import Path
from workspace import STARTS, start_name, start_query


SCENARIO_PATH = Path(__file__).resolve().parents[2] / "bars/ux/scenarios.json"


def render(root, *, standalone=False):
    entries = []
    for scenario in json.loads(SCENARIO_PATH.read_text(encoding="utf-8")):
        draft = scenario.get("hosting")
        if draft is None:
            continue
        start = draft["start"]
        task = STARTS[start]
        evidence = scenario.get("study")
        picture = None
        if evidence and evidence.get("image"):
            image = SCENARIO_PATH.parent / "evidence" / "search-jobs" / evidence["image"]
            picture = "data:image/png;base64," + base64.b64encode(image.read_bytes()).decode("ascii")
        entries.append(dict(description=draft["description"], question=scenario["question"],
                            study=evidence, picture=picture, key=scenario["key"], name=task["label"], studio=task["studio"],
                            phrase=scenario["query"], ads=draft["ads"], result=scenario["expectation"],
                            follow=draft["follow"], subject=start_name(start),
                            landing=f"https://bomcad.com/{draft['page']}/",
                            trial="https://bomcad.com/try/" + start_query(start) + "#" + task["route"],
                            own="https://bomcad.com/" + start_query(start) + "#get"))
    html = Path(__file__).with_name("experiments.html").read_text()
    if standalone:
        html = html.replace('<a href="inbox.html">Private conversations ↗</a>', '')
    page = root / "experiments.html"
    page.write_text(html.replace("/*campaigns*/[]", json.dumps(entries).replace("<", r"\u003c")))
    return page

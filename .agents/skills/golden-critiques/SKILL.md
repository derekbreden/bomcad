---
name: golden-critiques
description: "Calibrate UI taste and blind UI critics against Derek's canonical golden critiques — real screenshots paired with his verbatim reactions, failure classes, and Design Idioms. Use before designing or reviewing UI screens, when calibrating critics, or when canonicalizing new feedback."
---

# Golden critiques

Abstract one-line rules rarely stop bad UI. Derek's golden critiques pair each
**real rendered screenshot** with his **verbatim, unedited reaction**, the
**failure classes** each reaction represents, any **product taste truths** that
emerged, and links into [derekbreden.com/idioms](https://derekbreden.com/idioms/).

The canonical library lives once in
`~/Developer/harness/craft/golden-critiques/specimens/` and is inspected via
`golden-critiques` (on `PATH`). Mounted repositories receive this skill and a
lightweight `references/index.md` catalog without duplicating image binaries.

## Subcommand reference

| Command | What it does |
| --- | --- |
| `golden-critiques list` | List every canonical specimen (slug, project, platform, failure-class count). |
| `golden-critiques show <slug>` | Print the full specimen: screenshot path, context, verbatim Derek quotes, failure classes, design truths, and Design Idiom URLs. |
| `golden-critiques gallery [--open]` | Render the visual HTML gallery (`craft/golden-critiques/gallery.html`) and print its live `http://localhost:4777/...` URL. |
| `golden-critiques calibrate <slug\|--all> --runner <dry-run\|codex\|claude\|agy>` | Run a **blind UI critic** on the bare screenshot + neutral context in an isolated sandbox (no Derek quotes, no harness rules) and produce a side-by-side HTML + Markdown comparison against Derek's canonical failure classes. |
| `golden-critiques add <slug> ...` | Scaffold a new specimen folder, copy the screenshot, write `specimen.json`, and refresh `references/index.md` + `gallery.html`. |
| `golden-critiques sync` | Deterministically regenerate `references/index.md` and `gallery.html` from `specimens/`. |
| `golden-critiques validate` | Verify every specimen's schema, image file, `public_safe` flag, verbatim excerpt fidelity, Design Idiom slug resolution, and index/gallery freshness. Exits `0` on pass, `2` on failure. |

## Procedure 1 — Calibrate your eye before designing or reviewing a UI

1. Read `references/index.md` or run `golden-critiques list` to see the available specimens.
2. For each relevant specimen, run `golden-critiques show <slug>` and inspect
   the actual screenshot (`read_file` on its `screen.*` path) alongside Derek's
   verbatim critique.
3. Internalize the **classes of concern**, not the literal symptoms:
   - Never treat a specimen's bullets as a narrow checklist to tick off.
   - Ask how each failure class could show up in the screens you are building or
     reviewing right now (spatial mental model, literally printed goal copy,
     unprotected exit chrome inside an active session, invisible core identity
     when offline/solo, face-first vs. shared-focus layout).
4. Before handing a build to Derek, review your own rendered Light + Dark
   screenshots through the lens of every relevant specimen and matching
   [Design idioms](https://derekbreden.com/idioms/).

## Procedure 2 — Calibrate a blind UI critic before trusting it

Use a golden specimen as an **eval fixture** to test whether a critic prompt or
model actually catches Derek's classes of failure without hints:

```sh
# Inspect the exact blind packet (screenshot + neutral prompt only) first
golden-critiques calibrate fch-ipad-pitch-bidding --runner dry-run

# Run an isolated blind critic (strips AGENTS.md, rules, and Derek's quotes)
golden-critiques calibrate fch-ipad-pitch-bidding --runner claude
golden-critiques calibrate fch-ipad-pitch-bidding --runner codex --custom-prompt-file ./critic-prompt.md
```

Each run writes into `~/Developer/harness/craft/golden-critiques/.local/calibrations/<timestamp>-<runner>/`:
- `blind-critique.md` — the blind critic's raw findings.
- `rubric.md` — every canonical failure class and design truth paired beside the
  blind critique so you can audit hits vs. misses honestly.
- `calibration.html` — side-by-side visual review sheet (opened via `local-url`).

If a blind critic misses a major failure class (for example, failing to flag a
one-tap `< Back` exit inside an active game or a giant printed-goal modal
title), strengthen the critic's lens and re-run until it sees the class on its
own — never leak the specimen's answer into the critic prompt.

## Procedure 3 — Canonicalize new feedback Derek is proud of

1. Confirm the screenshot and quotes contain no private family names, personal
   identifiers, secrets, or financial data (`~/Developer/harness` is public).
2. Extract Derek's exact words verbatim (never paraphrase, sanitize, or soften
   his phrasing).
3. Add the specimen:
   ```sh
   golden-critiques add <slug> \
     --image /path/to/screen.png \
     --project <repo> \
     --platform "<platform>" \
     --title "<short title>" \
     --context "<neutral one-paragraph setup>" \
     --quote-file /path/to/verbatim-quote.txt
   ```
4. Fill in `failure_classes`, `design_truths`, `blind_prompt`, and `idioms` in
   `specimens/<slug>/specimen.json` (each `excerpt` must be a verbatim substring
   of Derek's quotes; each idiom slug must exist in
   `~/Developer/derekbreden.com/site/idioms/glossary.json`).
5. Run:
   ```sh
   golden-critiques sync
   golden-critiques validate
   craft-mount sync --all-under ~/Developer
   ```
6. Commit and push the specimen in `~/Developer/harness` (with verbatim `Derek:`
   commit trailers) and commit any synced `references/index.md` updates in
   mounted UI repos.

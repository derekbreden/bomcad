---
name: cold-arrival
description: "Build, walk, evaluate, and canonicalize Cold Arrivals — clickable, spoiler-free, offline-first entry journeys starting outside your product (Google Search/Ad, Apple App Store Search -> Get -> Open -> Splash -> Welcome, Google Play, text invite, email, desktop installer) that both Derek and isolated blind evaluator agents click through directly."
---

# Cold Arrival

Evaluating a landing page or welcome screen in isolation turns everyone into a
designer inspecting a poster. Real people never teleport straight into your UI:
they arrive **cold from outside** — typing a search into Google beside four
competitors, scrolling an App Store search result and tapping **Get → Open →
Splash → Welcome**, tapping a link inside a family text message, or opening a
downloaded installer.

A **Cold Arrival** is a single clickable, spoiler-free, offline-first artifact
that starts on that **external threshold** and clicks straight through every
real transition into your working first screen and first action — built so
**both Derek and an isolated blind evaluator agent walk the exact same artifact**.

The canonical library and CLI live once in `~/Developer/harness/craft/cold-arrival/`
and run via `cold-arrival` (on `PATH`). Mounted repositories receive this skill
and a lightweight `references/index.md` catalog without duplicating screenshots.

## The seven arrival channels

Cold Arrival is a whole class of human + evaluator-agent entry tests, not just
Google Search:

| Channel | Real external threshold → transition → product |
| --- | --- |
| `google-search` | Search query → Sponsored ad / sitelink or organic result among real rivals → live landing page & first input |
| `app-store` | iOS App Store Search → app listing + 3 screenshots among rivals → `Get` download ring → `Open` → native launch splash → Welcome screen & first tap |
| `play-store` | Android Google Play Search → listing among rivals → `Install` → `Open` → splash → Welcome screen |
| `text-invite` | iMessage / SMS / group chat message + link preview bubble → tap → live guest table or shared link page |
| `email-inbox` | Inbox list beside ordinary unrelated mail → open message → click CTA → landing screen |
| `desktop-download` | Website download click → OS download/installer/DMG step → app icon launch → first window |
| `qr-scan` | Physical card / screen QR scan banner → tap notification → live room or join screen |

## The five inviolable rules

1. **Start outside among real rivals or ordinary noise.** Never drop Derek or
   an evaluator directly onto `landing.html` or `WelcomeView` without the search
   bar, competing listings, message bubble, or download prompt that precedes it.
2. **Make every transition genuinely clickable.** Static PNG composites and
   screenshot galleries (`appstore-search-strip.png`, `final-proof-gallery.html`)
   are *not* Cold Arrivals. The person must actually click the ad, tap `Get →
   Open`, cross the launch splash, and tap their first choice on Screen 1 — and
   choosing a competitor must remain a real option.
3. **Zero spoilers inside the frame.** No team context headers, no rubric
   banners, no `"Click here to test our app"` callouts, and no internal project
   jargon in titles or copy. The exact same URL must work cleanly for Derek and
   for an isolated blind agent.
4. **Structurally bare trigger for blind evaluators.** Hand a blind agent ONLY
   `{channel, trigger, url, device}` — never the page's invented story,
   pre-loaded example, or builder checklist. Story contamination hides the very
   Screen-1 confusion a Cold Arrival exists to catch (see Wrench #1).
5. **Offline-first and served via `local-url`.** Everything works with zero
   network calls via `http://localhost:4777/...` (never `file://` HTML links).

## Subcommand reference

| Command | What it does |
| --- | --- |
| `cold-arrival list` | List every canonical documented Cold Arrival result (slug, channel, project, catches, live `local-url`). |
| `cold-arrival show <slug>` | Print the full exemplar: channel, trigger, ordered steps, live `local-url`, Derek's verbatim catches, blind-eval notes, and lessons proven. |
| `cold-arrival gallery [--open]` | Render `craft/cold-arrival/gallery.html` (taxonomy + documented results with clickable `Walk it yourself` links) and print its live `http://localhost:4777/...` URL. |
| `cold-arrival render <spec.json> -o <out.html>` | Compile a realistic, spoiler-free, offline-working clickable threshold (`google-search`, `app-store`, `play-store`, `text-invite`, `email-inbox`, `desktop-download`) ready for Chrome and blind agents. |
| `cold-arrival brief <slug \| --channel ... --trigger ... --url ...>` | Generate a structurally isolated bare-trigger blind brief (`{channel, trigger, url, device}` only; rejects story/rubric/hint keys) + neutral evaluator prompt. |
| `cold-arrival eval <slug> --runner <dry-run\|codex\|claude\|agy>` | Run an isolated cold evaluator via `blind-run` on ONLY the ordered arrival screenshots + bare trigger, writing `packet.json`, `prompt.txt`, `reply.md`, and `eval.html`. |
| `cold-arrival add <slug> ...` | Scaffold a new documented arrival under `arrivals/<slug>/`. |
| `cold-arrival sync` | Deterministically regenerate `references/index.md` and `gallery.html` from `arrivals/`. |
| `cold-arrival validate` | Verify schema, `public_safe`, verbatim Derek quotes, step images, spoiler-free rendered HTML, and synced index/gallery freshness. Exits `0` on pass, `2` on failure. |
| `cold-arrival publish [--check \| --push]` | Confirm every `.agents/arrivals.json` declaration across public repos (Git-tracked, zero broken local assets, spoiler-free), bundle its latest static assets into `derekbreden.com/site/arrivals/<slug>/`, prune retired arrivals, update `arrivals.json`, and optionally push live to `https://derekbreden.com/arrivals/`. |

## Procedure 1 — Build and hand a Cold Arrival to Derek

1. Identify the real external channel and exact user trigger (search words from
   search logs, App Store search phrase, real text invite wording).
2. Write a minimal JSON spec for the threshold and compile it:
   ```sh
   cold-arrival render bars/ux/arrival/spec.json -o bars/ux/arrival/index.html
   ```
   *(Or hand-author a bespoke offline threshold HTML like `search.html` when
   custom interactions are needed — holding it to the same 5 rules.)*
3. Render and visually inspect every step yourself in headless Chrome at both
   phone (`390×844` / `375×812`) and desktop (`1280×800`) widths before sharing.
4. Walk it cold yourself first — ask at every step:
   - *Does the external listing/ad/message earn the click over its neighbors?*
   - *Does the transition (load, download ring, splash) feel continuous with what opens?*
   - *Within 3 seconds of landing, do I know what the page is asking me for first?*
5. Give Derek the live `local-url` link (`http://localhost:4777/...`) with a brief
   1-sentence hypothetical — never a wall of builder context — so he can click
   through as the user and throw wrenches at anything that breaks the spell.

## Procedure 2 — Run a blind evaluator on the same artifact

Generate the structurally bare brief (for live browser agents) or run an isolated
sequence audit via `blind-run`:

```sh
# 1. Bare-trigger packet for a live browser evaluator (zero story contamination)
cold-arrival brief --channel app-store \
  --trigger "Play cards with family" \
  --url "http://localhost:4777/dev/familycardhouse/bars/ux/arrival/index.html?blind=1" \
  --device phone --prompt

# 2. Isolated cold sequence eval on staged step screenshots
cold-arrival eval fch-appstore-cold-launch --runner dry-run
cold-arrival eval fch-appstore-cold-launch --runner codex
```

Compare what the blind evaluator noticed against what Derek caught. Never leak
the expected catch or product pitch into the blind prompt.

## Procedure 3 — Canonicalize a good Cold Arrival result

When a Cold Arrival produces a clear, reusable UX catch (or proves an arrival
bar across a new channel):

1. Confirm all screenshots, quotes, and copy are `public_safe` (zero private
   names, live invite tokens, secrets, or financial details).
2. Keep Derek's reactions **verbatim** — never paraphrase or soften his words.
3. Add or edit `~/Developer/harness/craft/cold-arrival/arrivals/<slug>/arrival.json`
   with step screenshots (`01-*.png`, `02-*.png`, ...), `entry_path`, `catches`,
   and `lessons`.
4. Run:
   ```sh
   cold-arrival sync
   cold-arrival validate
   cold-arrival publish --push   # publishes live static bundles to https://derekbreden.com/arrivals/
   craft-mount sync --all-under ~/Developer
   ```
5. Register the arrival in the source repo's `.agents/arrivals.json` (with
   `public_safe: true`) so `cold-arrival publish` and the nightly GitHub sync
   keep `https://derekbreden.com/arrivals/` automatically updated and pruned.
6. Commit and push in `~/Developer/harness` (with verbatim `Derek:` trailers)
   and commit any updated `references/index.md` in mounted repos.

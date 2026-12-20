# Running a visit

Use the [cold journey](../journey.md) to decide what to change. Start from this checkout on a
Mac with Chrome, an authenticated reader CLI (`agy`, `codex`, or `claude`), Node 22, Rust, Xcode
command line tools and the normal dependencies installed in `web/app` and `step`. A visit runs
one fresh isolated reader session on demand. Pass `--runner auto|antigravity|codex|claude`
(default `auto`) to select the CLI; Antigravity runs with a private temporary `HOME` so no global
rules, plugins, or stray `~/.gemini/config/projects/` entries are exposed or left behind.

```sh
node bars/ux/visit.mjs --help
node bars/ux/visit.mjs Jo --preview
node bars/ux/visit.mjs --again .local/visits/Jo-XXXXXX --preview
node bars/ux/visit.mjs --again .local/visits/Jo-YYYYYY
```

Start by name to learn what would make this person look for a change in an ordinary week.
When you have a particular situation to try, give the reader just what happened with
`--today` and any [files or link](#what-the-reader-brings) they have. They choose their
search, what would be enough and when to fall back on the way they usually work.

```sh
node bars/ux/visit.mjs Ray --phone --file bars/ux/files/customers.xlsx \
  --today "Maria Russo left a message about her freezer. You nearly drove to the wrong house last time."
```

For a matched [paid-search scenario](../scenarios.json), pass `PERSON --scenario KEY` with
a saved or live search capture. The reader gets the exact search and expected result.
For the drafts on First customers, use `--ad A` with a saved capture of the exact
query. The ad takes the proposed sponsored position, or the first position if
none was proposed. Run `--again VISIT_DIRECTORY --ad B` to change the headline
and keep the alternatives and placement. The saved capture stays untouched.
Without `--ad` the visit uses the results as supplied.

To test a change, give `--again` the directory printed by the preceding visit. A fresh
reader starts with the same situation, search, idea of success, fallback, files and link.
They can leave immediately. For a new problem with work they kept, use
[`--return`](#coming-back-later).

Start work at the earliest unresolved stop. The terminal, the start of `visit.json` and
the replay identify the decision and the reader's evidence. Each repeat carries that
priority forward and checks other repeats of the same visit in the output directory.
Even a perfect result after help is conditional. A skipped step still needs a trial.
Compare separate visits [as a builder](../README.md#how-it-is-judged). Only fresh readers
starting by name can show that the same decision now works unaided.

Open the printed replay link (served via `local-url` at `http://localhost:4777/...` when
available, otherwise the local HTML path). The first doubt, first useful action and decision
jump to the reader's screenshots. Select a picture to see it full size. Repeats show the visits
side by side and link to the earlier pictures, so keep the evidence directories together.

## Choosing what to test

- **Preview** rebuilds the site, browser trial, app assets and Rust engine. A real click on the
  site's Mac download fetches a local ZIP. Opening it unpacks the interface, starts the server
  with an empty workspace and opens its local sign-in link in Chrome. This is a fast
  way to try a design. The file format, rendering engine and authentication path differ from
  Mac. It cannot establish that installation or a desktop session works.
- **Mac** is the default. The same click downloads a freshly assembled disk image. Opening the
  file mounts it, copies the app into a private home and runs the real Tauri shell, its WebKit
  view and the Rust sidecar. Relaunch keeps that visitor's company. The first launch shows
  the test Mac's account name when available. A local input bridge delivers pictures and
  basic controls while the window stays out of the way. Native pickers,
  Finder steps, quarantine, signing by a publisher and updates need a separate check with the
  released installer. A click on a Windows installer records the file chosen. Transfer and
  installation are checked on a Windows PC.
- **Phone** uses a 375 × 812 touch viewport in Chrome for the search, site and browser trial.
  Run `--phone` to see what the reader can do there and where they would switch to a computer.
  A desktop installer choice is recorded at the link. Use a phone for its own browser and files.
- **Search** uses current page titles and descriptions on a controlled results page. The
  closest text match can be a deep page. An unmatched search can miss Bomcad. Use `--home`
  to hold the candidate at the home page. Alternatives are invented exits. This setup measures
  recognition among the choices shown. It cannot establish real ranking, competitor quality
  or whether another provider would satisfy the person.
- **The computer** exposes viewport images and actions. It withholds source, screen contents
  outside the viewport, arbitrary navigation, inspection tools and prior reports. The reader
  can reconsider, go back, search again or stop. External destinations and unsupported actions
  can stop the study. A file linked for download on the staged site comes from that build.
  `open NAME` displays one of the reader's HTML, PDF, CSV, TSV or plain-text files in a separate study
  tab, with HTML scripts blocked. `open link` follows a link someone sent them in a new tab.
  The study PDF viewer displays pages for reading with no live document controls. When a
  page on the site or in the desktop preview opens a file chooser, Study Files lists every file the reader holds under
  the place they keep it. Those the input accepts, by extension or type, can be chosen. The
  rest are greyed out, as on the device. When names repeat, tap the copy you want using the
  save order and time. A phone's camera input and folder choosers are outside the study.
  Native file choosers, the phone’s Files app, Finder and system print dialogs each require
  a separate check. Check the pictures and the recorded limitations before attributing any
  failure to the product. A sample, a guided continuation and a verified personal record answer
  different questions.

## What the reader brings

A person often arrives holding something of their own: the spreadsheet they keep their
customers in, or a link someone sent them. Pass `--file PATH` once for each file, or list
names under `files` in a [scenario](../scenarios.json) to take them from
[the shared files](../files). The reader is told they keep them in Documents on a Mac or in
Files on a phone. Study Files offers each one wherever a page's input accepts it.

`--link URL` gives the reader a link to a page on bomcad.com that someone sent them, such as a
shared estimate. They can open it or leave it. The study serves the page from the staged site,
and everything after `#` stays in the browser, as it does on the web. `--again` gives the next
reader the same files and link.

```sh
node bars/ux/visit.mjs Ray --phone --file bars/ux/files/customers.xlsx
node bars/ux/visit.mjs Shari --link "https://bomcad.com/quoting-software/#..."
```

[customers.xlsx](../files/customers.xlsx) holds 24 customers as Excel saved them. Three ZIP
codes start with zero and are stored as numbers formatted `00000`. Two customers share a name
at different addresses, one row has no job, and the last visits are Excel date serial numbers.

When a reader holds no file a page accepts, they meet the chooser as they would on their
own device. Only a reader who brought no files of their own is recorded as a study limit.

## Coming back later

Give a return its own reason. `--again VISIT_DIRECTORY --return REASON` brings the same person
back with the link and files they brought and every file they saved. Use `--file` to add a file
or `--link` to replace the link. A return opens in a fresh browser, as on another device or
after the browser cleared the site's data, so say which in the reason.

The reader chooses a search for today's need, what would be enough and when to stop.
The study uses the usual controlled search, even after a paid visit. Supply new
[search results or offers](#replaying-a-live-search) to test them on this return.

```sh
node bars/ux/visit.mjs --again .local/visits/Ray-XXXXXX --phone \
  --return "A week later Nell calls to add a fifth outlet. You're on your new phone."
```

The replay shows the return on its own, with the files it carried. Its handoff still leads
with any stop left open in the earlier visits. `--again` on a return repeats the return.

## Replaying a live search

Use `--live-search BROWSER` to capture during a visit. Select your Mac’s Chrome from
`browse status` and pass its browser ID, or pass `--live-search playwright` (also used
automatically if the `browse` CLI is not installed) to capture through local Chrome via
Playwright. The capture opens each new query in its own background tab, records the web results
and closes the tab. The reader sees the results in the usual study browser, including any
searches they choose to try next.
`visit.json` keeps each query, capture time and result list. If the browser stops returning
results, the report records the interruption.
The replay shows which result the reader selected at its displayed position, including when
two results lead to the same page.

When testing a change to the site or app, `--again VISIT_DIRECTORY` keeps the captured
results from that visit, including the sponsored offer at its recorded position. The new
reader gets the same choices and can refine the search or leave. Use `--search-results`
to supply a different capture or `--live-search` to capture new results.

Capture the visible results in a browser for the reader’s exact query. Keep the query,
capture time in ISO format and ordered results in a JSON file. Each result has a
`title`, a `url` and, when the result shows one, a `description`. The top-level keys
are `query`, `capturedAt` and `list`.

```sh
node bars/ux/visit.mjs --again .local/visits/Jo-XXXXXX --search-results /path/to/search.json
```

The replay preserves which results appeared and their order. A Bomcad result opens the
prepared checkout. Choosing another result ends the visit at that choice. Repeat
`--search-results` for any captured refinements. The reader decides whether to search again.
A query without a capture uses the controlled search. The report shows the queries and
capture times used during the visit.

To try an offer among those same results, insert it in a copy of the capture and set
`proposedPosition` to its one-based position in the list. Keep the original capture for
the live result order. The reader sees the offer as a result. The replay identifies its
position as part of the study.

For paid search, set `sponsored: true` on the offer so the reader sees the Sponsored label.
Compare offers at the same position, with the captured alternatives still in order. Follow
the offer through the page it opens and judge the result it promised. A reader who searches
outside the tested placement gives evidence about the queries to target.

Use `--sponsored-offer FILE` to try the same offer as a reader searches in their own words.
This `estimate-offer.json` file scopes a printable estimate offer.

```json
{
  "title": "Free Printable Electrical Estimate",
  "description": "Fill in labor and materials in your browser. Print or download the customer PDF and reopen the estimate when the job changes. No signup.",
  "url": "https://bomcad.com/quoting-software/",
  "queryTerms": [
    ["electrical", "electrician", "electricians"],
    ["estimate", "estimates", "estimating", "quote", "quotes"],
    ["print", "printable", "printing", "template", "templates", "fillable", "fill"]
  ]
}
```

```sh
node bars/ux/visit.mjs Ray --live-search BROWSER --sponsored-offer estimate-offer.json
```

The study matches whole words in any order and ignores case. Every term in `queryTerms`
is required, and one word from each group of alternatives is enough. Here both “free
electrician estimate template printable” and “free electrician estimate template fill in
and print” qualify.
Add `"excludeTerms": ["square"]` to a stock-count offer for Bomcad's own records to skip
that offer when the query includes the word “Square”. Each exclusion is a single word.

The reader’s exact query supplies the other choices. The offer appears first among its
captured results. Repeat `--sponsored-offer` to cover distinct needs in one name-only study.
Where offers overlap, the first matching file supplies the sponsored result. A capture that
already has a proposed result keeps that placement. For an isolated replay, supply the
reader’s exact captures with `--search-results` in place of `--live-search`. The replay shows
each offer’s required and excluded words alongside what the reader searched for.

## Measuring the loop

Every invocation starts with new output, a private home and an empty profile. When preparing
a new build, the page generator, Vite production build without minification and Cargo run
together. The reader starts as soon as the site and trial are ready. The download waits for
the engine and its package. A repeat keeps the earlier viewport unless the command specifies
a device for this visit.

To try an already staged site in the phone room, pass `--site DIRECTORY`. Use the folder
containing the homepage and `try/index.html`, such as the `site` folder from `--build --phone`
or the extracted published Pages artifact. The visit makes a private copy and records its
site and trial fingerprints. A repeat keeps the original search and starting circumstances.
Normal Cargo build directories can speed up compilation. No run needs an earlier visit,
distribution folder or installer. Temporary apps and workspaces are removed after the visit.
The files a reader saves stay in the visit directory under `files`, beside the screens.

`--build` keeps a new build without starting a reader. `--check` exercises search, trial,
download, open and relaunch with scripted clicks. Neither supplies a verdict. Both support
`--preview` and `--out DIRECTORY`. For a compiler-cold measurement, set `CARGO_TARGET_DIR` to a
new temporary directory. Installed dependencies and downloaded Rust sources still count as
prerequisites. Use `node --test bars/ux/visit/*.test.mjs` for the small offline checks.

Times start at invocation. Ready includes packaging. First reaction is the first recorded
decision after seeing the results. Verdict is the locked outcome before the product list is
revealed. Finished includes the reflection and reader exit. Durations overlap and include
model latency. These measure the cost of getting evidence, never a human's reading speed.

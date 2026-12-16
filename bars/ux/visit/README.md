# Running a first visit

Use the [cold journey](../journey.md) to decide what to change. Start from this checkout on a
Mac with Chrome, a signed-in Codex CLI, Node 22, Rust, Xcode command line tools and the normal
dependencies installed in `web/app` and `step`. A visit uses the signed-in account for one fresh
Codex session. It runs on demand.

```sh
node bars/ux/visit.mjs --help
node bars/ux/visit.mjs Jo --preview
node bars/ux/visit.mjs --again .local/visits/Jo-XXXXXX --preview
node bars/ux/visit.mjs --again .local/visits/Jo-XXXXXX
```

Use the actual directory printed by the first command that runs Jo. Change the product itself
between visits. A repeat passes along only the original situation, query, idea of success and
fallback. It keeps the same search conditions and uses a new person in that role. A run by name
lets the next reader choose a different beginning.

Open the printed HTML file for the replay. The first doubt, first useful action and decision
jump to the reader's screenshots. Select a picture to see it full size. Repeats show the visits
side by side and link to the earlier pictures, so keep the evidence directories together.

## Choosing what to test

- **Preview** rebuilds the site, browser trial, app assets and Rust engine. A real click on the
  site's Mac download fetches a local ZIP. Opening it unpacks the interface, starts the server
  with an empty workspace and opens its root in Chrome without a sign-in link. This is a fast
  way to try a design. The file format, rendering engine and authentication path differ from
  Mac. It cannot establish that installation or a desktop session works.
- **Mac** is the default. The same click downloads a freshly assembled disk image. Opening the
  file mounts it, copies the app into a private home and runs the real Tauri shell, its WebKit
  view and the Rust sidecar. Relaunch keeps that visitor's company. A local input bridge
  delivers pictures and basic controls while the window stays out of the way. Native pickers,
  Finder steps, quarantine, signing by a publisher and updates need a separate check with the
  released installer. Windows and phones require their own devices.
- **Search** uses current page titles and descriptions on a controlled results page. The
  closest text match can be a deep page. An unmatched search can miss Bomcad. Use `--home`
  to hold the candidate at the home page. Alternatives are invented exits. This setup measures
  recognition among the choices shown. It cannot establish real ranking, competitor quality
  or whether another provider would satisfy the person.
- **The computer** exposes viewport images and actions. It withholds source, screen contents
  outside the viewport, arbitrary navigation, inspection tools and prior reports. The reader
  can reconsider, go back, search again or stop. External destinations and unsupported actions
  can stop the study. Check the pictures and the recorded limitations before attributing any
  failure to the product. A sample, a guided continuation and a verified personal record answer
  different questions. Keep the first unaided decision visible in every handoff.

## Measuring the loop

Every invocation starts with new output, a private home and an empty profile. The page
generator, Vite production build without minification and Cargo run together. The reader can
start when the site and trial are ready. The download waits for its own package. Normal Cargo
build directories can speed up compilation. No run needs an earlier visit, distribution folder
or installer. Temporary apps and workspaces are removed after the visit.

`--build` keeps a new build without starting a reader. `--check` exercises search, trial,
download, open and relaunch with scripted clicks. Neither supplies a verdict. Both support
`--preview` and `--out DIRECTORY`. For a compiler-cold measurement, set `CARGO_TARGET_DIR` to a
new temporary directory. Installed dependencies and downloaded Rust sources still count as
prerequisites. Use `node --test bars/ux/visit/*.test.mjs` for the small offline checks.

Times start at invocation. Ready includes packaging. First reaction is the first recorded
decision after seeing the results. Verdict is the locked outcome before the product list is
revealed. Finished includes the reflection and reader exit. Durations overlap and include
model latency. These measure the cost of getting evidence, never a human's reading speed.

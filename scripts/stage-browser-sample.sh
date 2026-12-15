#!/usr/bin/env bash
set -euo pipefail

dest=${1:-docs/try}
app=${2:-web/app/dist}
reader=step/node_modules/occt-import-js/dist

mkdir -p "$dest/step"
cp -R "$app/assets" "$app/viewer" "$app/icon.svg" "$dest/"
sed 's/<html /<html data-sample /;/rel="manifest"/d' "$app/index.html" > "$dest/index.html"
cp step/convert.cjs "$dest/step/convert.js"
cp step/browser.js step/NOTICE.txt "$reader"/{occt-import-js.js,occt-import-js.wasm,license.occt-import-js.txt,license.occt.txt} "$dest/step/"
cp examples/bracket/bracket.step "$dest/step/"

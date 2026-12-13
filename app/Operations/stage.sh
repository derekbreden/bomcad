#!/bin/sh
# Copy the signed content and its imports without bringing the browser shell or another rail.
set -eu
app="$1"
out="$2"
web="$app/../web"
mkdir -p "$out/lib" "$out/views" "$out/viewer"
cp "$app/Operations/index.html" "$app/Operations/mount.js" "$web/erp/styles.css" "$web/erp/revisions.css" "$out/"
for file in api format ui; do
    cp "$web/erp/lib/$file.js" "$out/lib/"
done
for file in revisions overview copilots mrp ledger finance compliance eto_ecm sap_atp field mes wms_pm; do
    cp "$web/erp/views/$file.js" "$out/views/"
done
cp -R "$web/viewer/vendor" "$web/viewer/"*.js "$out/viewer/"

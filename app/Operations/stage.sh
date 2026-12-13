#!/bin/sh
# Stage the unified web/app bundle (when built) plus the native macOS WebKit bridge
# (mount.js) for Operations and Books, with a clean fallback when web/app/dist is not yet built.
set -eu
app="$1"
out="$2"
web_app_dist="$app/../web/app/dist"

rm -rf "$out"
mkdir -p "$out"

cp "$app/Operations/mount.js" "$out/mount.js"

if [ -f "$web_app_dist/index.html" ]; then
    cp -R "$web_app_dist/." "$out/"
    if ! grep -q 'mount.js' "$out/index.html"; then
        awk 'BEGIN{done=0} !done && /<head[^>]*>/{sub(/<head[^>]*>/, "&\n  <script src=\"/mount.js\"></script>"); done=1} {print}' \
            "$out/index.html" > "$out/index.html.tmp"
        mv "$out/index.html.tmp" "$out/index.html"
    fi
    printf "web-app\n" > "$out/.bundle-mode"
else
    cp "$app/Operations/index.html" "$out/index.html"
    printf "fallback\n" > "$out/.bundle-mode"
fi

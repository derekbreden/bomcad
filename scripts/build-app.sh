#!/bin/sh
# Builds Bomcad.app: the engine library, the Xcode project, then the app, into app/build.
#
#   scripts/build-app.sh [--debug|--release]
#
# Signs to run on this Mac by default. To sign with a team, set BOMCAD_TEAM_ID or put
# DEVELOPMENT_TEAM in app/Bomcad/Config/Local.xcconfig.
set -eu

configuration=Release
case "${1:-}" in
    --debug) configuration=Debug ;;
    --release | "") configuration=Release ;;
    *)
        echo "usage: scripts/build-app.sh [--debug|--release]" >&2
        exit 64
        ;;
esac

root=$(cd "$(dirname "$0")/.." && pwd)

for tool in cargo npm xcodegen xcodebuild; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "build-app: $tool is not on PATH; install it and run again." >&2
        exit 69
    fi
done

# The app ships occt-import-js, which reads STEP files, from step/node_modules.
if [ ! -f "$root/step/node_modules/occt-import-js/dist/occt-import-js.wasm" ]; then
    echo "build-app: the STEP reader is not installed; run 'npm ci' in $root/step and run again." >&2
    exit 69
fi

# The app hosts the web app, and its engine carries the 3D viewer and the remote app.
for package in web/app web/mcp-app; do
    if [ ! -d "$root/$package/node_modules" ]; then
        npm --prefix "$root/$package" ci
    fi
    npm --prefix "$root/$package" run build
done
npm --prefix "$root/web/remote" run build

cd "$root"
# The library is linked into an app that runs on macOS 26 and later.
MACOSX_DEPLOYMENT_TARGET=26.0 cargo build --release -j 2 -p bomcad-ffi
# SwiftPM relinks the library only when a source of the target that links it is newer.
touch "$root/app/Packages/BomcadKit/Sources/CBomcad/shim.c"

cd "$root/app"
xcodegen generate --quiet --spec project.yml

set -- -project Bomcad.xcodeproj -scheme Bomcad -configuration "$configuration" \
    -destination "platform=macOS,arch=arm64" -derivedDataPath "$root/app/build/DerivedData"
if [ -n "${BOMCAD_TEAM_ID:-}" ]; then
    set -- "$@" DEVELOPMENT_TEAM="$BOMCAD_TEAM_ID" CODE_SIGN_STYLE=Automatic CODE_SIGN_IDENTITY="Apple Development"
fi

xcodebuild "$@" -quiet build

echo "$root/app/build/DerivedData/Build/Products/$configuration/Bomcad.app"

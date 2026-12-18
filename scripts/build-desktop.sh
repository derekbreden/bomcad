#!/usr/bin/env bash
# Build the unified Bomcad desktop application and installers for the current host OS.
#
# Steps:
#   1. Build web/app/dist and web/mcp-app/dist
#   2. Build the release `bomcad` sidecar binary (`cargo build --release -p bomcad --bin bomcad`)
#   3. Stage `target/release/bomcad[.exe]` into `desktop/tauri/src-tauri/binaries/bomcad-<triple>[.exe]`
#   4. Package the Tauri v2 desktop bundle (`npm --prefix desktop/tauri run build`)
#
# Usage:
#   ./scripts/build-desktop.sh [-- <extra tauri build args>]

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# Support Homebrew-managed rustup installs on macOS when launched from a minimal shell.
if ! command -v cargo >/dev/null 2>&1 && [ -x /opt/homebrew/opt/rustup/bin/cargo ]; then
    export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
fi

for tool in cargo rustc npm; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "build-desktop: '$tool' is required on PATH; install it and try again." >&2
        exit 69
    fi
done

TARGET_TRIPLE="$(rustc -vV | awk '/^host:/ { print $2 }')"
if [ -z "$TARGET_TRIPLE" ]; then
    echo "build-desktop: failed to detect host Rust target triple via 'rustc -vV'." >&2
    exit 1
fi

EXE_EXT=""
case "$TARGET_TRIPLE" in
    *-windows-*) EXE_EXT=".exe" ;;
esac

echo "==> [1/4] Building the web app (web/app/dist) and 3D viewer (web/mcp-app/dist)"
if [ ! -d "$ROOT/web/app/node_modules" ]; then
    if [ -f "$ROOT/web/app/package-lock.json" ]; then
        npm --prefix "$ROOT/web/app" ci
    else
        npm --prefix "$ROOT/web/app" install --no-audit --no-fund
    fi
fi
npm --prefix "$ROOT/web/app" run build
if [ ! -d "$ROOT/web/mcp-app/node_modules" ]; then
    npm --prefix "$ROOT/web/mcp-app" ci
fi
npm --prefix "$ROOT/web/mcp-app" run build

echo "==> [2/4] Compiling bomcad release sidecar ($TARGET_TRIPLE)"
(
    cd "$ROOT"
    cargo build --release -p bomcad --bin bomcad
)

SIDECAR_SRC="$ROOT/target/release/bomcad${EXE_EXT}"
if [ ! -f "$SIDECAR_SRC" ]; then
    echo "build-desktop: expected compiled sidecar at $SIDECAR_SRC" >&2
    exit 1
fi

echo "==> [3/4] Staging Tauri externalBin sidecar and zero-Node STEP assets"
BINARIES_DIR="$ROOT/desktop/tauri/src-tauri/binaries"
SIDECAR_DST="$BINARIES_DIR/bomcad-${TARGET_TRIPLE}${EXE_EXT}"
mkdir -p "$BINARIES_DIR"
cp -f "$SIDECAR_SRC" "$SIDECAR_DST"
if [ -z "$EXE_EXT" ]; then
    chmod +x "$SIDECAR_DST"
fi
echo "    staged: $SIDECAR_DST"

if [ ! -f "$ROOT/step/node_modules/occt-import-js/dist/occt-import-js.wasm" ]; then
    npm --prefix "$ROOT/step" ci
fi
STEP_RES_DIR="$ROOT/desktop/tauri/src-tauri/resources/step"
mkdir -p "$STEP_RES_DIR"
cp -f "$ROOT/step/convert.cjs" "$ROOT/step/jsc.js" "$ROOT/step/NOTICE.txt" "$STEP_RES_DIR/"
cp -f "$ROOT/step/node_modules/occt-import-js/dist/occt-import-js.js" \
      "$ROOT/step/node_modules/occt-import-js/dist/occt-import-js.wasm" \
      "$ROOT/step/node_modules/occt-import-js/dist/license.occt.txt" \
      "$ROOT/step/node_modules/occt-import-js/dist/license.occt-import-js.txt" \
      "$STEP_RES_DIR/"
echo "    staged STEP resources: $STEP_RES_DIR"

echo "==> [4/4] Building Tauri desktop bundle"
if [ ! -d "$ROOT/desktop/tauri/node_modules" ]; then
    if [ -f "$ROOT/desktop/tauri/package-lock.json" ]; then
        npm --prefix "$ROOT/desktop/tauri" ci
    else
        npm --prefix "$ROOT/desktop/tauri" install --no-audit --no-fund
    fi
fi

if [ "$#" -gt 0 ]; then
    npm --prefix "$ROOT/desktop/tauri" run build -- "$@"
else
    npm --prefix "$ROOT/desktop/tauri" run build
fi

echo "==> Desktop bundles written to: $ROOT/desktop/tauri/src-tauri/target/release/bundle"

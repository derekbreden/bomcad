#!/usr/bin/env bash
set -euo pipefail

# Ensure Homebrew rustup (off default PATH on this Mac) and Homebrew tools are available.
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:$PATH"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}"

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_DIR="$ROOT_DIR/app"
DERIVED_DATA="$APP_DIR/DerivedData"

CONFIGURATION="Release"
ADHOC=0
SKIP_RUST=0
APPSTORE_ENTITLEMENTS=0

usage() {
  cat <<'EOF'
Usage: scripts/build_app.sh [options]

Builds the Rust FFI library & CLI, generates app/BOMCAD.xcodeproj via XcodeGen,
and compiles BOMCAD.app (with embedded Quick Look Thumbnail & Preview extensions).

Options:
  --adhoc                  Use ad-hoc code signing (for CI / no Developer cert)
  --debug                  Build Xcode Debug configuration (default: Release)
  --skip-rust              Skip `cargo build` (reuse existing target/release/libbomcad_ffi.a)
  --appstore-entitlements  Build main app with BOMCAD-AppStore.entitlements
  -h, --help               Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --adhoc)
      ADHOC=1
      shift
      ;;
    --debug)
      CONFIGURATION="Debug"
      shift
      ;;
    --skip-rust)
      SKIP_RUST=1
      shift
      ;;
    --appstore-entitlements)
      APPSTORE_ENTITLEMENTS=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option '$1'" >&2
      usage >&2
      exit 1
      ;;
  esac
done

require_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "error: required command '$1' not found in PATH ($PATH)" >&2
    exit 1
  fi
}

require_cmd xcodegen
require_cmd xcodebuild

cd "$ROOT_DIR"

# 1. Ensure AppIcon PNGs exist
ICON_1024="$APP_DIR/BOMCAD/Resources/Assets.xcassets/AppIcon.appiconset/icon_512x512@2x.png"
if [[ ! -f "$ICON_1024" ]]; then
  echo "==> Generating macOS AppIcon assets..."
  python3 "$ROOT_DIR/scripts/generate_icon.py"
fi

# 2. Build Rust FFI static library & CLI
if [[ "$SKIP_RUST" -eq 0 ]]; then
  require_cmd cargo
  echo "==> Building Rust crates (bomcad-ffi, bomcad-cli) with CARGO_BUILD_JOBS=$CARGO_BUILD_JOBS..."
  cargo build --release -p bomcad-ffi -p bomcad-cli
else
  echo "==> Skipping Rust build (--skip-rust)"
fi

FFI_LIB="$ROOT_DIR/target/release/libbomcad_ffi.a"
CLI_BIN="$ROOT_DIR/target/release/bomcad"

if [[ ! -f "$FFI_LIB" ]]; then
  echo "error: expected static library not found at $FFI_LIB" >&2
  exit 1
fi

# 3. Generate Xcode project from app/project.yml
echo "==> Generating Xcode project via XcodeGen..."
xcodegen generate --spec "$APP_DIR/project.yml"

# 4. Build macOS app & embedded Quick Look extensions
XCODEBUILD_ARGS=(
  -project "$APP_DIR/BOMCAD.xcodeproj"
  -scheme BOMCAD
  -configuration "$CONFIGURATION"
  -derivedDataPath "$DERIVED_DATA"
  ARCHS=arm64
)

if [[ "$ADHOC" -eq 1 ]]; then
  echo "==> Building BOMCAD.app ($CONFIGURATION, ad-hoc signed)..."
  XCODEBUILD_ARGS+=(
    CODE_SIGN_IDENTITY="-"
    CODE_SIGN_STYLE=Manual
    DEVELOPMENT_TEAM=""
    CODE_SIGNING_ALLOWED=YES
    CODE_SIGNING_REQUIRED=NO
  )
else
  echo "==> Building BOMCAD.app ($CONFIGURATION, automatic signing)..."
fi

if [[ "$APPSTORE_ENTITLEMENTS" -eq 1 ]]; then
  XCODEBUILD_ARGS+=(
    CODE_SIGN_ENTITLEMENTS="BOMCAD/Resources/BOMCAD-AppStore.entitlements"
  )
fi

xcodebuild "${XCODEBUILD_ARGS[@]}" build

APP_PATH="$DERIVED_DATA/Build/Products/$CONFIGURATION/BOMCAD.app"

echo ""
echo "================================================================"
echo "BOMCAD build succeeded ($CONFIGURATION)"
echo "  App bundle : $APP_PATH"
if [[ -d "$APP_PATH/Contents/PlugIns/BOMCADThumbnail.appex" ]]; then
  echo "  QL Thumb   : $APP_PATH/Contents/PlugIns/BOMCADThumbnail.appex"
fi
if [[ -d "$APP_PATH/Contents/PlugIns/BOMCADPreview.appex" ]]; then
  echo "  QL Preview : $APP_PATH/Contents/PlugIns/BOMCADPreview.appex"
fi
if [[ -f "$CLI_BIN" ]]; then
  echo "  CLI binary : $CLI_BIN"
fi
echo "================================================================"

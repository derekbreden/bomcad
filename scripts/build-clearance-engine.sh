#!/usr/bin/env bash
# Run after changing the geometry engine. Requires Rust with the wasm32-unknown-unknown target.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="--remap-path-prefix=$(rustc --print sysroot)=/rustc --remap-path-prefix=$HOME=/build --remap-path-prefix=$PWD=/src -Cstrip=symbols -Copt-level=s"
cargo build --release --locked --target wasm32-unknown-unknown -p bomcad-wasm
install -m 644 "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/bomcad_wasm.wasm" web/app/src/areas/engineering/bomcad.wasm

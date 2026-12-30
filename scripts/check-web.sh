#!/usr/bin/env bash
# Compile-check a game without its renderer for the browser (tools/page_player), as CI does.
#
#   scripts/check-web.sh   (just check-web)
#
# Needs clang with a wasm32 backend and llvm-ar.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

# The compiler's wrapper that a web build runs through: wasm32 has no `dylib`.
# In the place where `tools/page_player` puts it, so that both reuse one build.
place="${CARGO_TARGET_DIR:-target}/page_player"
mkdir -p "$place"
place=$(cd "$place" && pwd)
rustc --edition=2021 -O --crate-name pulsar_web_rustc \
  plugins/vendor/platform_web/src/rustc_wrapper.rs -o "$place/pulsar-web-rustc"

export RUSTC_WRAPPER="$place/pulsar-web-rustc"
export CC_wasm32_unknown_unknown="${CC_wasm32_unknown_unknown:-clang}"
export AR_wasm32_unknown_unknown="${AR_wasm32_unknown_unknown:-llvm-ar}"
cargo check --locked --release --keep-going -p page_player --target wasm32-unknown-unknown

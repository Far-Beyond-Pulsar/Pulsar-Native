#!/usr/bin/env bash
# Lint, build or test one plugin as its own CI does: scripts/plugin-ci.sh lint|build|test plugins/vendor/fog
# Tests need cargo-nextest.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
dir=$2

mapfile -t crates < <(cargo metadata --no-deps --format-version 1 |
  jq -r --arg dir "/$dir/" '.packages[] | select(.manifest_path | contains($dir)) | "--package=" + .name')
if [ ${#crates[@]} = 0 ]; then echo "no crates in $dir" >&2; exit 1; fi

# The root crate registers its editor contributions behind its `editor` feature.
features=()
if grep -q '^editor *= *\[' "$dir/Cargo.toml"; then
  features=(--features "$(sed -n 's/^root = "\(.*\)"/\1/p' "$dir/pulsar-plugin.toml")/editor")
fi

if [ "$1" = lint ]; then
  cargo fmt "${crates[@]}" -- --check
  # Tests may use the disk directly, so only libraries and binaries are linted.
  cargo clippy "${crates[@]}" "${features[@]}" --no-deps --lib --bins -- -D warnings
  # Unused dependencies. Not --locked: the plugin may change its own before Pulsar's lockfile follows.
  cargo shear --deny-warnings "${crates[@]}"
elif [ "$1" = build ]; then
  cargo build --release "${crates[@]}" "${features[@]}"
else
  # Built first: tests load these libraries at run time, which testing does not build.
  crates+=(-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features "scenedb_impl/gpu,scenedb_impl/telemetry")
  cargo build --release "${crates[@]}" "${features[@]}" --lib --tests
  # The `ci` profile leaves out tests that need a graphics card.
  cargo nextest run --release "${crates[@]}" "${features[@]}" --profile ci --no-fail-fast
fi

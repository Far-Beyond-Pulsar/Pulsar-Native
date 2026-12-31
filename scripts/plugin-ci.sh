#!/usr/bin/env bash
# Lint or test one plugin's crates, as its own CI does. Tests need cargo-nextest.
#
#   scripts/plugin-ci.sh lint plugins/vendor/fog
#   scripts/plugin-ci.sh test plugins/vendor/fog
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
dir=${2%/}

names=$(cargo metadata --no-deps --format-version 1 |
  jq -r --arg dir "$PWD/$dir/" '.packages[] | select(.manifest_path | startswith($dir)) | .name')
: "${names:?no crates of the workspace are in $dir}"
crates=()
for name in $names; do crates+=(-p "$name"); done

# The root crate registers its editor contributions behind its `editor` feature.
features=()
if grep -q '^editor *= *\[' "$dir/Cargo.toml"; then
  features=(--features "$(sed -n 's/^root = "\(.*\)"/\1/p' "$dir/pulsar-plugin.toml")/editor")
fi

if [ "$1" = lint ]; then
  cargo fmt "${crates[@]}" -- --check
  # Tests may use the disk directly, so only libraries and binaries are linted.
  cargo clippy "${crates[@]}" "${features[@]}" --no-deps --lib --bins -- -A warnings -D clippy::disallowed-methods
else
  # Built first: tests load these libraries at run time, which testing does not build.
  # The `ci` profile leaves out tests that need a graphics card.
  selection=(-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack "${crates[@]}"
    --features "scenedb_impl/gpu,scenedb_impl/telemetry" "${features[@]}")
  cargo build "${selection[@]}" --lib --tests
  cargo nextest run "${selection[@]}" --profile ci --no-fail-fast --no-tests=pass \
    -E 'not package(profiling_impl) and not package(scenedb_impl) and not package(pulsar_workspace_hack)'
fi

#!/usr/bin/env bash
# Lint this repository's crates as CI does. Cargo.toml ([workspace.lints]) and clippy.toml choose the lints.
#
#   scripts/clippy.sh         without the submodules' crates: their own repositories lint them.
#                             On Linux, any warning fails
#   scripts/clippy.sh --all   the submodules' crates too, as a release does: only errors fail
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

workspace=(--locked --workspace --exclude pulsar_docs)
if [ "${1:-}" = --all ]; then
  # The implementation library SceneDB loads needs the features of its API, so they are named here.
  workspace+=(--features scenedb_impl/telemetry)
  # Tests in submodules use the disk, and have such numbers.
  lints=(-A clippy::disallowed-methods -A clippy::approx_constant)
else
  names=$(scripts/submodule-crates.sh)
  # `helio_tests` compiles files of the Helio submodule.
  for name in $names helio_tests scenedb_impl profiling_impl; do workspace+=(--exclude "$name"); done
  # Without `--no-deps` Clippy also lints the submodules' crates that ours depend on.
  workspace+=(--no-deps)
  # `-D`, because a crate that does not inherit the workspace lints would only warn (#1684).
  lints=(-D clippy::disallowed-methods)
  # CI lints on Linux only: elsewhere, code for one platform may still warn.
  # Set through Cargo: `-D warnings` is part of each crate's fingerprint, so a run with it could not reuse
  # a build made without it.
  if [ "$(uname)" = Linux ]; then export CARGO_BUILD_WARNINGS=deny; fi
fi

cargo clippy "${workspace[@]}" --all-targets -- "${lints[@]}"

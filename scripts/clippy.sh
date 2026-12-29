#!/usr/bin/env bash
# Lint this repository's crates as CI does. Cargo.toml ([workspace.lints]) and clippy.toml choose the lints.
#
#   scripts/clippy.sh         without the submodules' crates: their own repositories lint them.
#                             On Linux, any warning in the libraries and binaries fails
#   scripts/clippy.sh --all   the submodules' crates too, as a release does: only errors fail
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

workspace=(--locked --workspace --exclude pulsar_docs)
# `-D`, because a crate that does not inherit the workspace lints would only warn (#1684).
libraries=(-D clippy::disallowed-methods)
# Only tests, benches and examples may touch the real disk (clippy.toml, #1931).
tests=(-A warnings -A clippy::disallowed-methods)
if [ "${1:-}" = --all ]; then
  # The implementation library SceneDB loads needs the features of its API, so they are named here.
  workspace+=(--features scenedb_impl/telemetry)
  # An error by default, and tests in submodules have such numbers.
  tests+=(-A clippy::approx_constant)
else
  names=$(scripts/submodule-crates.sh)
  for name in $names scenedb_impl profiling_impl; do workspace+=(--exclude "$name"); done
  # Without `--no-deps` Clippy also lints the submodules' crates that ours depend on.
  workspace+=(--no-deps)
  # CI lints on Linux only: elsewhere, code for one platform may still warn.
  if [ "$(uname)" = Linux ]; then libraries+=(-D warnings); fi
fi

cargo clippy "${workspace[@]}" --lib --bins -- "${libraries[@]}"
# `--benches` lints a library's `#[cfg(test)]` code too.
cargo clippy "${workspace[@]}" --tests --benches --examples -- "${tests[@]}"

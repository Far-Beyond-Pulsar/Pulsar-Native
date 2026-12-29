#!/usr/bin/env bash
# Lint this repository's crates as CI does. Any warning in its libraries and binaries fails.
#
#   scripts/clippy.sh         without the submodules' crates: their own repositories lint them
#   scripts/clippy.sh --all   the submodules' crates too, as a release does: only errors fail
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

workspace=(--locked --workspace --exclude pulsar_docs)
if [ "${1:-}" = --all ]; then
  # The implementation library SceneDB loads needs the features of its API. Nothing depends on it, so they
  # are named here.
  workspace+=(--features scenedb_impl/telemetry)
  lints=(--)
else
  names=$(scripts/submodule-crates.sh)
  for name in $names scenedb_impl profiling_impl; do workspace+=(--exclude "$name"); done
  # Without `--no-deps` Clippy also lints the submodules' crates that ours depend on.
  workspace+=(--no-deps)
  lints=(-- -D warnings)
fi

# Later flags win, so these stay allowed after `-D warnings`.
allowed=(
  -A dead_code
  -A clippy::too_many_arguments
  -A clippy::type_complexity
  -A clippy::match_like_matches_macro
  -A clippy::only_used_in_recursion
  -A improper_ctypes_definitions
  -A clippy::field_reassign_with_default
  -A clippy::result_large_err
  -A clippy::doc_overindented_list_items
  -A clippy::approx_constant
)

# Only tests, benches and examples may touch the real disk (clippy.toml, #1931). `-D`, because a crate that
# does not inherit the workspace lints would only warn (#1684).
cargo clippy "${workspace[@]}" --lib --bins "${lints[@]}" "${allowed[@]}" -D clippy::disallowed-methods

# `--benches` lints a library's `#[cfg(test)]` code too.
cargo clippy "${workspace[@]}" --tests --benches --examples \
  -- -A warnings "${allowed[@]}" -A clippy::disallowed-methods

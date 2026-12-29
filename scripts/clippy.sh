#!/usr/bin/env bash
# Lint this repository's crates as CI does. On Linux, any warning in its libraries and binaries fails.
#
#   scripts/clippy.sh         without the submodules' crates: their own repositories lint them
#   scripts/clippy.sh --all   the submodules' crates too, as a release does: only errors fail
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

# Later flags win, so these stay allowed after `-D warnings`.
allowed=(
  -A clippy::too_many_arguments
  -A clippy::type_complexity
  -A clippy::result_large_err
)
workspace=(--locked --workspace --exclude pulsar_docs)
if [ "${1:-}" = --all ]; then
  # The implementation library SceneDB loads needs the features of its API, so they are named here.
  workspace+=(--features scenedb_impl/telemetry)
  # An error by default, and tests in submodules have such numbers.
  allowed+=(-A clippy::approx_constant)
  lints=(--)
else
  names=$(scripts/submodule-crates.sh)
  for name in $names scenedb_impl profiling_impl; do workspace+=(--exclude "$name"); done
  # Without `--no-deps` Clippy also lints the submodules' crates that ours depend on.
  workspace+=(--no-deps)
  lints=(--)
  # CI lints on Linux only: elsewhere, code for one platform may still warn.
  # `#[expect]`, not `#[allow]`: it warns when there is nothing left to suppress.
  if [ "$(uname)" = Linux ]; then lints+=(-D warnings -D clippy::allow_attributes); fi
fi

# Only tests, benches and examples may touch the real disk (clippy.toml, #1931). `-D`, because a crate that
# does not inherit the workspace lints would only warn (#1684).
cargo clippy "${workspace[@]}" --lib --bins "${lints[@]}" "${allowed[@]}" -D clippy::disallowed-methods

# `--benches` lints a library's `#[cfg(test)]` code too.
cargo clippy "${workspace[@]}" --tests --benches --examples \
  -- -A warnings "${allowed[@]}" -A clippy::disallowed-methods

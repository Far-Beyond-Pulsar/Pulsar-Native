#!/usr/bin/env bash
# Lint the workspace as CI does. Errors and deny-level lints fail. Warnings do not, but those of the
# libraries and binaries go to target/clippy-lib.json, where scripts/clippy-warning-count.ps1 counts them.
#
#   scripts/clippy.sh                 what a pull request runs
#   scripts/clippy.sh --third-party   crates/third-party too, as a release does
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

# The implementation library SceneDB loads needs the features of its API. Nothing depends on it, so they
# are named here.
workspace=(--locked --workspace --exclude pulsar_docs --features scenedb_impl/telemetry)
if [ "${1:-}" != --third-party ]; then
  # Linted by their own repositories (#1375).
  names=$(cargo metadata --locked --no-deps --format-version 1 |
    jq -r '.packages[] | select(.manifest_path | contains("/crates/third-party/")) | .name')
  for name in $names; do workspace+=(--exclude "$name"); done
fi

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
mkdir -p target
status=0
cargo clippy "${workspace[@]}" --lib --bins --message-format=json \
  -- "${allowed[@]}" -D clippy::disallowed-methods > target/clippy-lib.json || status=$?
jq -r 'select(.reason == "compiler-message" and .message.level == "error") | .message.rendered' target/clippy-lib.json
[ "$status" = 0 ] || exit "$status"

# `--benches` lints a library's `#[cfg(test)]` code too.
cargo clippy "${workspace[@]}" --tests --benches --examples \
  -- -A warnings "${allowed[@]}" -A clippy::disallowed-methods

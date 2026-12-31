#!/usr/bin/env bash
# Print the workspace's crates that come from submodules. Their own repositories lint and test them.
# The two implementation libraries are left out: the engine's tests load them, so they must be built.
#
#   scripts/submodule-crates.sh              all of them
#   scripts/submodule-crates.sh --untested   only those of plugins whose repository runs no tests
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
paths=$(git config -f .gitmodules --get-regexp '\.path$' | cut -d ' ' -f 2)
if [ "${1:-}" = --untested ]; then
  paths=$(for path in $paths; do
    if [[ "$path" == plugins/vendor/* ]] && ! grep -qsE 'cargo (nextest|test)|plugin-ci\.yml' "$path"/.github/workflows/*.yml; then
      echo "$path"
    fi
  done)
fi
paths=$(jq -Rn '[inputs | select(. != "")]' <<< "$paths")
cargo metadata --locked --no-deps --format-version 1 |
  jq -r --argjson paths "$paths" '
    def slashes: gsub("\\\\"; "/");
    (.workspace_root | slashes) as $root
    | .packages[]
    | select(.name | IN("pulsar_docs", "scenedb_impl", "profiling_impl") | not)
    | (.manifest_path | slashes | ltrimstr($root + "/")) as $manifest
    | select(any($paths[]; . as $path | $manifest | startswith($path + "/")))
    | .name' | tr -d '\r'

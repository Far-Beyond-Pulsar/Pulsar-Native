#!/usr/bin/env bash
# Print the workspace's crates that come from submodules. Their own repositories lint and test them.
# The two implementation libraries are left out: the engine's tests load them, so they must be built.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
paths=$(git config -f .gitmodules --get-regexp '\.path$' | cut -d ' ' -f 2 | jq -R . | jq -s .)
cargo metadata --locked --no-deps --format-version 1 |
  jq -r --argjson paths "$paths" '
    def slashes: gsub("\\\\"; "/");
    (.workspace_root | slashes) as $root
    | .packages[]
    | select(.name | IN("pulsar_docs", "scenedb_impl", "profiling_impl") | not)
    | (.manifest_path | slashes | ltrimstr($root + "/")) as $manifest
    | select(any($paths[]; . as $path | $manifest | startswith($path + "/")))
    | .name' | tr -d '\r'

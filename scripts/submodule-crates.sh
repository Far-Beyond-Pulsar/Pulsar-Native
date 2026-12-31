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
# Cargo itself, not jq: not every build PC has jq. One line per workspace member: "name version (folder)".
root=$(cargo locate-project --workspace --message-format plain | tr -d '\r' | tr '\\' '/')
root=${root%/Cargo.toml}
members=$(cargo tree --locked --workspace --depth 0 --prefix none)
tr -d '\r' <<< "$members" | tr '\\' '/' | while read -r name rest; do
  case "$name" in '' | pulsar_docs | scenedb_impl | profiling_impl) continue ;; esac
  for path in $paths; do
    case "$rest" in
      *"($root/$path)"* | *"($root/$path/"*)
        echo "$name"
        break
        ;;
    esac
  done
done | sort -u

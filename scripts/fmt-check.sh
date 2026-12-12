#!/usr/bin/env bash
# Check the formatting of Pulsar-Native's own crates (#1375).
#
# `cargo fmt --all` also formats every path dependency, and most of those live
# in submodules (Helio, WGPUI, the vendored plugins): separate repositories
# with their own CI and their own formatting. This checks the workspace
# members that are not inside a submodule. The workspace manifest names
# members in submodules, so they must be checked out for cargo to load it.
#
#   scripts/fmt-check.sh         fail on any formatting difference
#   scripts/fmt-check.sh --fix   format them instead
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

submodules=$(git config --file .gitmodules --get-regexp '\.path$' | awk '{print $2}')
root=$(git rev-parse --show-toplevel)
packages=()
# No jq (#2296): only packages carry `manifest_path` in `cargo metadata`, and
# each package's name is read from the `[package]` table of its manifest.
# Windows paths come back JSON-escaped (`D:\\x\\Cargo.toml`): unescape them.
while read -r manifest; do
  relative=${manifest#"$root"/}
  relative=${relative#"$PWD"/}
  owned=1
  for submodule in $submodules; do
    case "$relative" in "$submodule"/*) owned=0 ;; esac
  done
  [ "$owned" = 1 ] || continue
  name=$(awk '/^\[/ { in_package = ($0 ~ /^\[package\]/) }
    in_package && /^name[ \t]*=/ { sub(/^name[ \t]*=[ \t]*/, ""); gsub(/["\047 \t\r]/, ""); print; exit }' "$relative")
  if [ -n "$name" ]; then packages+=(-p "$name"); fi
done < <(cargo metadata --no-deps --format-version 1 \
  | grep -o '"manifest_path":"[^"]*"' \
  | sed -e 's/^"manifest_path":"//' -e 's/"$//' -e 's/\\\\/\//g')

echo "rustfmt: $(( ${#packages[@]} / 2 )) Pulsar-Native packages"
if [ "${1:-}" = "--fix" ]; then
  cargo fmt "${packages[@]}"
else
  cargo fmt "${packages[@]}" -- --check
fi

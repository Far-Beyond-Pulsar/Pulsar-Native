#!/usr/bin/env bash
# Check the formatting of Pulsar-Native's own crates (#1375).
#
# `cargo fmt --all` also formats every path dependency, and most of those live
# in submodules (Helio, WGPUI, the vendored plugins): separate repositories
# with their own CI and their own formatting. This checks the workspace
# members that are not inside a submodule. The workspace manifest names
# members in submodules, so they must be checked out for cargo to load it.
#
# A plugin's crates build only inside this workspace and its repository's CI
# rustfmt-checks them before it lints or tests anything: run `--plugins` after
# changing plugin code.
#
#   scripts/fmt-check.sh                   fail on any formatting difference
#   scripts/fmt-check.sh --fix             format them instead
#   scripts/fmt-check.sh --plugins [--fix] the same for the crates under plugins/vendor
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

fix=0
plugins=0
for argument in "$@"; do
  case "$argument" in
    --fix) fix=1 ;;
    --plugins) plugins=1 ;;
    *) echo "unknown argument: $argument" >&2; exit 2 ;;
  esac
done

submodules=$(git config --file .gitmodules --get-regexp '\.path$' | awk '{print $2}')
root=$(git rev-parse --show-toplevel)
packages=()
# No jq (#2296): only packages carry `manifest_path` in `cargo metadata`, and
# each package's name is read from the `[package]` table of its manifest.
# Windows paths come back JSON-escaped (`D:\\x\\Cargo.toml`): unescape them.
while read -r manifest; do
  relative=${manifest#"$root"/}
  relative=${relative#"$PWD"/}
  if [ "$plugins" = 1 ]; then
    case "$relative" in plugins/vendor/*) ;; *) continue ;; esac
  else
    owned=1
    for submodule in $submodules; do
      case "$relative" in "$submodule"/*) owned=0 ;; esac
    done
    [ "$owned" = 1 ] || continue
  fi
  name=$(awk '/^\[/ { in_package = ($0 ~ /^\[package\]/) }
    in_package && /^name[ \t]*=/ { sub(/^name[ \t]*=[ \t]*/, ""); gsub(/["\047 \t\r]/, ""); print; exit }' "$relative")
  if [ -n "$name" ]; then packages+=(-p "$name"); fi
done < <(cargo metadata --no-deps --format-version 1 \
  | grep -o '"manifest_path":"[^"]*"' \
  | sed -e 's/^"manifest_path":"//' -e 's/"$//' -e 's/\\\\/\//g')

echo "rustfmt: $(( ${#packages[@]} / 2 )) $([ "$plugins" = 1 ] && echo plugin || echo Pulsar-Native) packages"
check=(-- --check)
if [ "$fix" = 1 ]; then check=(); fi
# In batches: every plugin package at once is longer than a Windows command line.
failed=0
for ((i = 0; i < ${#packages[@]}; i += 80)); do
  cargo fmt "${packages[@]:i:80}" ${check[@]+"${check[@]}"} || failed=1
done
exit "$failed"

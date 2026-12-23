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
# The check itself is tools/repo_check, which `just fmt-check` also runs.
#
#   scripts/fmt-check.sh                   fail on any formatting difference
#   scripts/fmt-check.sh --fix             format them instead
#   scripts/fmt-check.sh --plugins [--fix] the same for the crates under plugins/vendor
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
exec cargo repo-check fmt "$@"

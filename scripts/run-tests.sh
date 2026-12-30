#!/usr/bin/env bash
# Run this repository's tests as CI and a release do. Needs cargo-nextest and jq.
#
#   scripts/run-tests.sh         without the submodules' crates: their own repositories test them
#   scripts/run-tests.sh --all   the submodules' crates too. Their test programs take a lot of disk
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

selection=(--workspace --exclude pulsar_docs --features scenedb_impl/gpu)
if [ "${1:-}" != --all ]; then
  names=$(scripts/submodule-crates.sh)
  for name in $names; do selection+=(--exclude "$name"); done
fi

# A debug `wgpui_dylib` passes the Windows linker's 65535 export limit (LNK1189).
if [ "${RUNNER_OS:-}" = Windows ]; then selection+=(--release); fi

# Debug info is left out, to save disk. Function names stay: the allocation tracker's test reads them
# from a backtrace. A panic still names its file and line.
# Build scripts and proc macros are set the same way: they share libraries with the tests, and a copy
# built with other settings overwrites them under the same file name.
export CARGO_PROFILE_DEV_STRIP=debuginfo
export CARGO_PROFILE_DEV_BUILD_OVERRIDE_STRIP=debuginfo

# Built first: tests load the implementation libraries at run time, which testing does not build.
cargo build --locked "${selection[@]}" --all-targets
cargo nextest run --locked "${selection[@]}" --profile ci --no-fail-fast

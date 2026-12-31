#!/usr/bin/env bash
# Run this repository's tests as CI and a release do. Needs cargo-nextest, jq and Python.
# It ends with the GPU tests that skipped; with PULSAR_REQUIRE_GPU=1, one that had no adapter fails it.
#
#   scripts/run-tests.sh         without the submodules' crates: their own repositories test them
#   scripts/run-tests.sh --all   the submodules' crates too. Their test programs take a lot of disk
#   scripts/run-tests.sh --untested-plugins   only the plugins whose repository runs no tests
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

selection=(--workspace --exclude pulsar_docs --features scenedb_impl/gpu)
targets=(--all-targets)
if [ "${1:-}" = --untested-plugins ]; then
  selection=(-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu)
  targets=(--lib --bins --tests)
  names=$(scripts/submodule-crates.sh --untested)
  if [ -z "$names" ]; then
    echo "every plugin's repository runs its tests"
    exit 0
  fi
  for name in $names; do selection+=(-p "$name"); done
elif [ "${1:-}" != --all ]; then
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

# What the results belong to, written before the run so a failing one has it too.
run_info="${CARGO_TARGET_DIR:-target}/nextest/ci"
mkdir -p "$run_info"
python=$(command -v python3 || command -v python || true)
if [ -n "$python" ]; then
  "$python" -I .github/scripts/run_info.py --out "$run_info/run-info.json" -- "$0" "$@" -- "${selection[@]}" "${targets[@]}" ||
    echo "warning: run-info.json was not written" >&2
fi

# Built first: tests load the implementation libraries at run time, which testing does not build.
cargo build --locked "${selection[@]}" "${targets[@]}"
# A test without a GPU adapter passes. What it printed says it did nothing: count those.
python=$(command -v python3 || command -v python)
"$python" -I scripts/gpu-skips.py --self-test
junit=target/nextest/ci/junit.xml
rm -f "$junit"
status=0
cargo nextest run --locked "${selection[@]}" --profile ci --no-fail-fast || status=$?
if [ -f "$junit" ]; then
  listing=target/nextest/ci/tests.json
  cargo nextest list --locked "${selection[@]}" --profile ci --message-format json >"$listing"
  "$python" -I scripts/gpu-skips.py "$junit" "$listing" || status=$((status ? status : 1))
fi
exit "$status"

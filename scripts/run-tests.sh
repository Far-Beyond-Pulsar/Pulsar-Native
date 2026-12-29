#!/usr/bin/env bash
# Run the workspace's tests as CI and a release do. In two parts, or the linked test binaries fill a
# runner's disk: each `*-examples` package links the whole renderer.
#
#   scripts/run-tests.sh workspace   everything but the examples
#   scripts/run-tests.sh examples    the plugins' examples
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

case "${1:-}" in
  workspace) selection=(--workspace --exclude '*-examples' --features scenedb_impl/gpu) ;;
  examples)
    selection=(--package '*-examples' --package scenedb_impl --package profiling_impl
      --package pulsar_workspace_hack --features scenedb_impl/telemetry)
    ;;
  *) echo "usage: scripts/run-tests.sh workspace|examples" >&2; exit 2 ;;
esac

# A debug `wgpui_dylib` passes the Windows linker's 65535 export limit (LNK1189).
if [ "${RUNNER_OS:-}" = Windows ]; then selection+=(--release); fi

# Symbols are 40% of a test binary that links the engine. A panic still names its file and line.
export CARGO_PROFILE_DEV_STRIP=symbols

# Built first: tests load the implementation libraries at run time, which testing does not build.
cargo build --locked "${selection[@]}" --all-targets
cargo nextest run --locked "${selection[@]}" --profile ci --no-fail-fast

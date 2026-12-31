#!/usr/bin/env bash
# Temporary job script (not for merging): video memory in edit mode, in Play and
# after Stop (Pulsar-Native 2349), three Plays of voxel_planet. The programs are
# Pulsar-Benchmarks' jobs/memory and jobs/release-check, copied here because a
# job's steps cannot fetch from GitHub.
set -eu
export PATH="$CARGO_TARGET_DIR/release:$(cygpath "$(rustc --print target-libdir)"):$PATH"
s="$(mktemp -d)"
python -I "$(cygpath -m "$PWD")/jobs-tmp/jobs/memory/memory.py" --editor "$CARGO_TARGET_DIR/release/pulsar_engine.exe" --cwd "$PWD" \
    --project "$PWD/assets/examples/voxel_planet" --second-level "$PWD/assets/examples/voxel_moon/scene/default.level" \
    --out "$JOB_OUT/memory" --work "$s/work" --plays 3 --level-changes 0 --idle-minutes 0

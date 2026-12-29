#!/usr/bin/env bash
# inside build.sh, from slots/1: the editor with the water plugin before and at the fix, both copied to kept/.
B="--release -p pulsar_engine -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features pulsar_engine/link-plugins,scenedb_impl/gpu"
w=plugins/vendor/water
for v in before:40b6556 at:13a9d91; do
  git -C $w checkout -q ${v#*:} -- feature/shaders/surface.wgsl && touch $w/feature/src/pipeline.rs && cargo build --locked $B || exit 1
  bash /d/pulsar-builds/locks/keep.sh blog ponds-${v%%:*} || exit 1; echo "kept ponds-${v%%:*} with surface.wgsl of ${v#*:} $(date +%T)"
done; echo BOTH-BUILT

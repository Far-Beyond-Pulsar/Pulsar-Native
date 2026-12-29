#!/usr/bin/env bash
# inside build.sh, from slots/1: everything that needs no graphics card first, then the session.
B="--release -p pulsar_engine -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features pulsar_engine/link-plugins,scenedb_impl/gpu"
cargo metadata --format-version 1 > /dev/null && cargo build --locked --manifest-path tools/live_edit/Cargo.toml && cargo build $B || exit 1
echo "all built $(date +%T)"
exec bash /d/pulsar-builds/locks/gpu.sh blog bash /d/pulsar-builds/jobs/blog-pictures/live.sh

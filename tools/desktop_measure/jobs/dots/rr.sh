#!/usr/bin/env bash
# rr.sh, inside build.sh, from slots/2: the comparison tool of the branch, which the first build left out
cargo build --release --locked -p gi-examples --lib --bin interior_walk --bin indoor_cathedral_gi --bin outdoor_gi -p helio-voxel-examples --bin voxel_craft --bin render_regress -p render_regress -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu,scenedb_impl/telemetry || exit 1
cp "$(cygpath "$CARGO_TARGET_DIR")"/release/render_regress.exe /d/pulsar-builds/kept/dots-branch/

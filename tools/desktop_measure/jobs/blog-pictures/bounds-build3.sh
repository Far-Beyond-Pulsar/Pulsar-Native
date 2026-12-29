#!/usr/bin/env bash
# inside build.sh, from slots/1: vg_stress and its implementation libraries in one call, copied apart, every library loaded and the program started without the card.
export HELIO_VG_STRESS_SKIP_PROVISION=1
J=/d/pulsar-builds/jobs/blog-pictures; K=$J/run-bounds
cargo build --locked --release -p meshes-examples -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features "meshes-examples/vg-stress,scenedb_impl/gpu,scenedb_impl/telemetry" --lib --bin vg_stress || exit 1
R="$(cygpath "$CARGO_TARGET_DIR")/release"; L="$(cygpath "$(rustc --print target-libdir)")"
rm -rf $K; mkdir -p $K && cp "$R/vg_stress.exe" "$R"/{DirectML,profiling_api,profiling_impl,reflection_dylib,scenedb_api,scenedb_impl}.dll "$L"/std-*.dll $K/ || exit 1
$OWN_USER_HOME/AppData/Local/Programs/Python/Python312/python.exe $J/loadtest.py $K scenedb_api.dll profiling_api.dll reflection_dylib.dll profiling_impl.dll scenedb_impl.dll | tee $J/logs/loadtest.log
grep -q FAILS $J/logs/loadtest.log && exit 1
$K/vg_stress.exe --prepare && echo PREPARED

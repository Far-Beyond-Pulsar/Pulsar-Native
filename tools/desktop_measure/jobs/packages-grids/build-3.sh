#!/usr/bin/env bash
# inside build.sh, from slots/8: the editor with d95250021 and a copy of it
git log -1 --format="engine %H"; git -C plugins/vendor/physics_plugin log -1 --format="physics %H"
cargo build -p pulsar_engine -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --release --features "pulsar_engine/link-plugins,scenedb_impl/gpu"; e=$?; echo "editor build exit $e"; [ $e = 0 ] || exit $e
bash /d/pulsar-builds/locks/keep.sh packages-grids editor3

#!/usr/bin/env bash
# inside build.sh, from slots/8: keep the editor, then the physics tests and the package helper (release: debug stops at LNK1189)
until grep -q "^editor exit" /d/pulsar-builds/logs/packages-grids/editor-exit.txt 2>/dev/null; do sleep 2; done
[ -f /d/pulsar-builds/kept/packages-grids-editor/pulsar_engine.exe ] || bash /d/pulsar-builds/locks/keep.sh packages-grids editor || exit 1
sel=(--release --locked -p physics_plugin -p scenedb_impl -p profiling_impl -p pulsar_workspace_hack --features scenedb_impl/gpu)
cargo build "${sel[@]}" --all-targets; r=$?; echo "physics build exit $r"
cargo build "${sel[@]}" -p pulsar_project --example packages_grids; s=$?; echo "helper build exit $s"
[ $r = 0 ] && [ $s = 0 ]

#!/usr/bin/env bash
# inside build.sh, from slots/8: the editor with the fixed commits, a copy of it, then the physics tests and the package helper
git log -1 --format="engine %H"; git -C plugins/vendor/physics_plugin log -1 --format="physics %H"
cargo build -p pulsar_engine -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --release --features "pulsar_engine/link-plugins,scenedb_impl/gpu"; e=$?; echo "editor build exit $e"; [ $e = 0 ] || exit $e
bash /d/pulsar-builds/locks/keep.sh packages-grids editor2 || exit 1
sel=(--release --locked -p physics_plugin -p scenedb_impl -p profiling_impl -p pulsar_workspace_hack --features scenedb_impl/gpu)
said=$(cargo test "${sel[@]}" --no-run 2>&1); r=$?; echo "$said" | grep -E "^error|Executable" ; echo "physics build exit $r"
for t in $(echo "$said" | grep -oE "[^ (]*deps.physics_plugin-[0-9a-f]+\.exe" | tr '\\' '/'); do
  ( export PATH="$(cygpath "$CARGO_TARGET_DIR")/release:$(cygpath "$(rustc --print target-libdir)"):$PATH"; cd plugins/vendor/physics_plugin && "$t" > /d/pulsar-builds/logs/packages-grids/physics-tests-2.log 2>&1 ); r=$?; echo "physics tests exit $r"; grep "^test result" /d/pulsar-builds/logs/packages-grids/physics-tests-2.log
done
cargo build "${sel[@]}" -p pulsar_project -p pulsar_platforms --example packages_grids --example entry_windows; s=$?; echo "helper build exit $s"
[ $s = 0 ] || exit $s
bash /d/pulsar-builds/jobs/packages-grids/entry-build.sh; t=$?
[ $r = 0 ] && [ $t = 0 ]

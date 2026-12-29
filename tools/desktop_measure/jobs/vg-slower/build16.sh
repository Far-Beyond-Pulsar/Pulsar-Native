#!/usr/bin/env bash
# build16.sh: through build.sh. Now builds shad22 (it replaced shad16) = Pulsar 08b582c026 (meshes 1bda81e52): the museum, the shadow test with prints, crowd_frames. It uses cook 22.
J=/d/pulsar-builds/jobs/vg-slower; S=/d/pulsar-builds/slots/7; M=$S/plugins/vendor/meshes; o=/d/pulsar-builds/kept/vg-shad22; R=/d/pulsar-builds/target-7/release; PY=$OWN_USER_HOME/AppData/Local/Programs/Python/Python312/python.exe; cd $S
[ -e $o ] && { echo "$o exists"; exit 1; }
git checkout -q --detach 08b582c026 && git -C $M checkout -q --detach 1bda81e52 && git -C plugins/vendor/lights checkout -q --detach 4fcadf3 || { echo "CHECKOUT FAILED"; exit 1; }
[ "$(git rev-parse HEAD:plugins/vendor/meshes)" = "$(git -C $M rev-parse HEAD)" ] && [ "$(git rev-parse HEAD:plugins/vendor/lights)" = "$(git -C plugins/vendor/lights rev-parse HEAD)" ] || { echo "PINS DO NOT MATCH"; exit 1; }
cargo build --release -p meshes-examples -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features "meshes-examples/vg-stress,scenedb_impl/gpu,scenedb_impl/telemetry" --lib --bin vg_stress > $J/logs/build-shad22.log 2>&1 || { echo "BUILD FAILED"; grep -m5 -A5 -E '^error' $J/logs/build-shad22.log; exit 1; }
mkdir -p $o && cp $R/vg_stress.exe $R/*.dll $o/ && { echo "variant shad22"; echo "pulsar $(git rev-parse HEAD)"; echo "meshes $(git -C $M rev-parse HEAD) $(git -C $M diff --stat | tail -1)"; echo "lights $(git -C plugins/vendor/lights rev-parse HEAD)"; sha256sum $o/vg_stress.exe | cut -c1-16; } > $o/commit.txt
bash $J/stddll.sh; echo "museum ready $(date +%T) $(grep Finished $J/logs/build-shad22.log)"; $PY $J/loadtest.py $(cygpath -m $o)
F=feature/vg/tests/shadow_casters.rs
$PY -I $J/probe.py $M/$F && TESTS="--test shadow_casters --test mesh_rays_gpu" bash $J/buildtests.sh shad22-probe geometry; git -C $M checkout -q -- $F; echo "edit undone: $(git -C $M status --short | wc -l) files changed"
bash $J/buildtests.sh shad22 crowd; r=$?
# The shadow map builds: local edit (maps.py), undone after
for v in "shad22maps 1bda81e52 4fcadf3" "mainmaps 53650e797 884226a4f"; do set -- $v; o=/d/pulsar-builds/kept/vg-$1
  git -C $M checkout -q --detach $2 && git -C plugins/vendor/lights checkout -q --detach $3 && $PY -I $J/maps.py plugins/vendor/meshes/examples || { echo "$1: EDIT FAILED"; r=1; continue; }
  if cargo build --release -p meshes-examples -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features "meshes-examples/vg-stress,scenedb_impl/gpu,scenedb_impl/telemetry" --lib --bin vg_stress > $J/logs/build-$1.log 2>&1; then
    mkdir -p $o && cp $R/vg_stress.exe $R/*.dll $o/; { echo "variant $1 (maps.py)"; echo "pulsar $(git rev-parse HEAD)"; echo "meshes $(git -C $M rev-parse HEAD)"; git -C $M diff; echo "lights $(git -C plugins/vendor/lights rev-parse HEAD)"; sha256sum $o/vg_stress.exe | cut -c1-16; } > $o/commit.txt; echo "$1 ready $(date +%T)"
  else echo "$1: BUILD FAILED"; grep -m5 -A5 -E '^error' $J/logs/build-$1.log; r=1; fi
  git -C $M checkout -q -- examples/vg_stress.rs examples/v3_demo_common.rs; done
git -C $M checkout -q --detach 1bda81e52; git -C plugins/vendor/lights checkout -q --detach 4fcadf3; bash $J/stddll.sh; echo "edits undone: $(git -C $M status --short | wc -l) files changed"; echo "build done $(date +%T)"; exit $r

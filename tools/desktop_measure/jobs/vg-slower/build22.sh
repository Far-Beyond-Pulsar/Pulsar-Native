#!/usr/bin/env bash
# build22.sh: through build.sh. shad22 = Pulsar 2719c5aad (meshes 7278b24, lights 4fcadf3); the builds at 08b582c026 are kept as shad22a
J=/d/pulsar-builds/jobs/vg-slower; K=/d/pulsar-builds/kept; S=/d/pulsar-builds/slots/7; M=$S/plugins/vendor/meshes; R=/d/pulsar-builds/target-7/release; PY=$OWN_USER_HOME/AppData/Local/Programs/Python/Python312/python.exe; cd $S
for n in vg-shad22 vg-shad22maps vg-tests-shad22-crowd vg-tests-shad22-probe-geometry; do t=${n/shad22/shad22a}; [ -e $K/$n ] && ! grep -q 2719c5aad $K/$n/commit.txt && { [ -e $K/$t ] && { echo "$t exists"; exit 1; }; mv $K/$n $K/$t && echo "kept $n as $t"; }; done
git checkout -q --detach 2719c5aad && git -C $M checkout -q --detach 7278b24 && git -C plugins/vendor/lights checkout -q --detach 4fcadf3 || { echo "CHECKOUT FAILED"; exit 1; }
[ "$(git rev-parse HEAD:plugins/vendor/meshes)" = "$(git -C $M rev-parse HEAD)" ] && [ "$(git rev-parse HEAD:plugins/vendor/lights)" = "$(git -C plugins/vendor/lights rev-parse HEAD)" ] || { echo "PINS DO NOT MATCH"; exit 1; }
museum() { o=$K/vg-$1; cargo build --release -p meshes-examples -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features "meshes-examples/vg-stress,scenedb_impl/gpu,scenedb_impl/telemetry" --lib --bin vg_stress > $J/logs/build-$1-b.log 2>&1 || { echo "$1: BUILD FAILED"; grep -m5 -A5 -E '^error' $J/logs/build-$1-b.log; return 1; }
  mkdir -p $o && cp $R/vg_stress.exe $R/*.dll $o/; { echo "variant $1"; echo "pulsar $(git rev-parse HEAD)"; echo "meshes $(git -C $M rev-parse HEAD)"; git -C $M diff; echo "lights $(git -C plugins/vendor/lights rev-parse HEAD)"; sha256sum $o/vg_stress.exe | cut -c1-16; } > $o/commit.txt; echo "$1 ready $(date +%T)"; }
bad=0; museum shad22 || exit 1
$PY -I $J/maps.py plugins/vendor/meshes/examples && museum shad22maps || bad=1
git -C $M checkout -q -- examples/vg_stress.rs examples/v3_demo_common.rs; bash $J/stddll.sh; $PY $J/loadtest.py $(cygpath -m $K/vg-shad22) || bad=1
TESTS="--test shadow_casters --test mesh_rays_gpu --test gpu_cull --test shader_validation" bash $J/buildtests.sh shad22 geometry || bad=1
bash $J/buildtests.sh shad22 crowd || bad=1
echo "edits undone: $(git -C $M status --short | wc -l) files changed; done $(date +%T)"; exit $bad

#!/usr/bin/env bash
# buildwalk.sh: through build.sh. mainmaps and shad22maps again, with the local edit that prints every frame of a moving shot
J=/d/pulsar-builds/jobs/vg-slower; K=/d/pulsar-builds/kept; S=/d/pulsar-builds/slots/7; M=$S/plugins/vendor/meshes; R=/d/pulsar-builds/target-7/release; PY=$OWN_USER_HOME/AppData/Local/Programs/Python/Python312/python.exe; cd $S; bad=0
back() { git -C $M checkout -q -- examples/vg_stress.rs examples/v3_demo_common.rs examples/vg_stress_capture.rs; }
for v in "mainwalk 08b582c026 53650e797 884226a4f" "shad22walk 2719c5aad 7278b24 4fcadf3"; do set -- $v; o=$K/vg-$1; [ -e $o ] && { echo "$o exists"; continue; }
  git checkout -q --detach $2 && git -C $M checkout -q --detach $3 && git -C plugins/vendor/lights checkout -q --detach $4 || { echo "$1: CHECKOUT FAILED"; bad=1; break; }
  $PY -I $J/maps.py plugins/vendor/meshes/examples && $PY -I $J/walk.py plugins/vendor/meshes/examples || { echo "$1: EDIT FAILED"; back; bad=1; break; }
  if cargo build --release -p meshes-examples -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features "meshes-examples/vg-stress,scenedb_impl/gpu,scenedb_impl/telemetry" --lib --bin vg_stress > $J/logs/build-$1.log 2>&1; then
    mkdir -p $o && cp $R/vg_stress.exe $R/*.dll $o/; { echo "variant $1 (maps.py, walk.py)"; echo "pulsar $(git rev-parse HEAD)"; echo "meshes $(git -C $M rev-parse HEAD)"; git -C $M diff; echo "lights $(git -C plugins/vendor/lights rev-parse HEAD)"; } > $o/commit.txt; echo "$1 ready $(date +%T)"
  else echo "$1: BUILD FAILED"; grep -m5 -A8 -E '^error' $J/logs/build-$1.log; bad=1; fi; back
done
git checkout -q --detach 2719c5aad; git -C $M checkout -q --detach 7278b24; git -C plugins/vendor/lights checkout -q --detach 4fcadf3; bash $J/stddll.sh
for b in mainwalk shad22walk; do $PY $J/loadtest.py $(cygpath -m $K/vg-$b) || bad=1; done; echo "edits undone: $(git -C $M status --short | wc -l) files changed; done $(date +%T)"; exit $bad

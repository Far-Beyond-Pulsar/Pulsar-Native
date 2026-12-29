#!/usr/bin/env bash
# buildcells.sh: through build.sh. cells = Pulsar 2719c5aad with meshes c9e34e3; then its own cook (set 25)
J=/d/pulsar-builds/jobs/vg-slower; o=/d/pulsar-builds/kept/vg-cells; S=/d/pulsar-builds/slots/7; M=$S/plugins/vendor/meshes; R=/d/pulsar-builds/target-7/release; PY=$OWN_USER_HOME/AppData/Local/Programs/Python/Python312/python.exe; cd $S
[ -e $o ] && { echo "$o exists"; exit 1; }
git checkout -q --detach 2719c5aad && git -C $M checkout -q --detach c9e34e3 && git -C plugins/vendor/lights checkout -q --detach 4fcadf3 || { echo "CHECKOUT FAILED"; exit 1; }
cp Cargo.lock $J/lock-before; cargo build --release -p meshes-examples -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features "meshes-examples/vg-stress,scenedb_impl/gpu,scenedb_impl/telemetry" --lib --bin vg_stress > $J/logs/build-cells.log 2>&1; r=$?
cmp -s Cargo.lock $J/lock-before && echo "Cargo.lock unchanged" || echo "CARGO.LOCK CHANGED"
[ $r = 0 ] || { echo "BUILD FAILED"; grep -m5 -A8 -E '^error' $J/logs/build-cells.log; exit 1; }
mkdir -p $o && cp $R/vg_stress.exe $R/*.dll $o/; { echo "variant cells"; echo "pulsar $(git rev-parse HEAD)"; echo "meshes $(git -C $M rev-parse HEAD)"; echo "lights $(git -C plugins/vendor/lights rev-parse HEAD)"; sha256sum $o/vg_stress.exe | cut -c1-16; } > $o/commit.txt; echo "cells ready $(date +%T)"
bash $J/stddll.sh; $PY $J/loadtest.py $(cygpath -m $o) && bash $J/cook.sh 25 cells; r=$?
git -C $M checkout -q --detach 7278b24; echo "done $(date +%T)"; exit $r

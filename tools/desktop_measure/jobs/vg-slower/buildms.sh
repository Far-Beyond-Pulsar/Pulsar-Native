#!/usr/bin/env bash
# buildms.sh: through build.sh. The walk program (maps.py, walk.py) at M = main 1822d0cc0 and S = M with helio 01146311 and meshes a7b41c39; cook set 26; then slot 7 back
J=/d/pulsar-builds/jobs/vg-slower; K=/d/pulsar-builds/kept; S=/d/pulsar-builds/slots/7; M=$S/plugins/vendor/meshes; H=$S/crates/renderer/helio; R=/d/pulsar-builds/target-7/release; PY=$OWN_USER_HOME/AppData/Local/Programs/Python/Python312/python.exe; cd $S; bad=0; export GIT_TERMINAL_PROMPT=0
back() { git -C $M checkout -q -- examples/vg_stress.rs examples/v3_demo_common.rs examples/vg_stress_capture.rs; }
go() { git diff --quiet -- Cargo.lock || cp Cargo.lock $J/lock-$(date +%s); git checkout -q -- Cargo.lock; git checkout -q --detach $1 && git submodule sync -q --recursive && git submodule update -q --init --recursive && [ -z "$(git submodule status --recursive | grep '^[+U-]')" ]; }
one() { o=$K/vg-$1; [ -e $o ] && { echo "$o exists"; return; }; cp Cargo.lock $J/lock-before
  $PY -I $J/maps.py plugins/vendor/meshes/examples && $PY -I $J/walk.py plugins/vendor/meshes/examples || { echo "$1: EDIT FAILED"; back; bad=1; return; }
  if cargo build --release -p meshes-examples -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features "meshes-examples/vg-stress,scenedb_impl/gpu,scenedb_impl/telemetry" --lib --bin vg_stress > $J/logs/build-$1.log 2>&1; then
    mkdir -p $o && cp $R/vg_stress.exe $R/*.dll $o/; { echo "variant $1 (maps.py, walk.py)"; echo "pulsar $(git rev-parse HEAD)"; echo "helio $(git -C $H rev-parse HEAD)"; echo "meshes $(git -C $M rev-parse HEAD)"; git -C $M diff; git submodule status; } > $o/commit.txt; echo "$1 ready $(date +%T)"
  else echo "$1: BUILD FAILED"; grep -m5 -A8 -E '^error' $J/logs/build-$1.log; bad=1; fi; back
  cmp -s Cargo.lock $J/lock-before && echo "$1: Cargo.lock unchanged" || echo "$1: CARGO.LOCK CHANGED: $(git diff --stat Cargo.lock | tail -1)"; }
if go 1822d0cc0; then one walkM
  if git -C $H checkout -q --detach 01146311d28061c3700e59cf10cfa1786444cdef && git -C $H submodule update -q --init --recursive && git -C $M checkout -q --detach a7b41c3911bf9bb8633ecc406f48ab484958f63b && git -C $M submodule update -q --init --recursive; then one walkS; else echo "S: CHECKOUT FAILED"; bad=1; fi
else echo "M: CHECKOUT FAILED"; bad=1; fi
bash $J/stddll.sh; for b in walkM walkS; do $PY $J/loadtest.py $(cygpath -m $K/vg-$b) || bad=1; done
if [ $bad = 0 ]; then mkdir -p $J/cache/26; [ -n "$(ls $J/cache/26)" ] || cp -r $J/cache/22/. $J/cache/26/; bash $J/cook.sh 26 walkM || bad=1; fi
go 2719c5aad && echo "slot 7 back at $(git rev-parse --short HEAD), done $(date +%T)" || { echo "SLOT 7 NOT BACK"; bad=1; }; exit $bad

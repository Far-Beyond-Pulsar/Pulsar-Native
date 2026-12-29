#!/usr/bin/env bash
# buildcopy.sh: at the end of buildabc.sh, same build place. mesh_rays_gpu at Pulsar main 45db5c6e5 with helio 947eaefb5e9 and meshes 09108bce2 (never merged, nothing committed); then slot 7 back
J=/d/pulsar-builds/jobs/vg-slower; S=/d/pulsar-builds/slots/7; H=crates/renderer/helio; M=plugins/vendor/meshes; cd $S; bad=0; PY=$OWN_USER_HOME/AppData/Local/Programs/Python/Python312/python.exe
go() { git diff --quiet -- Cargo.lock || cp Cargo.lock $J/lock-$(date +%s); git checkout -q -- Cargo.lock; git checkout -q --detach $1 && git submodule sync -q --recursive && git submodule update -q --init --recursive && [ -z "$(git submodule status --recursive | grep '^[+U-]')" ]; }
if go 45db5c6e5 && git -C $H checkout -q --detach 947eaefb5e9 && git -C $H submodule update -q --init --recursive && git -C $M checkout -q --detach 09108bce2 && git -C $M submodule update -q --init --recursive; then cp Cargo.lock $J/lock-before
  TESTS="--test mesh_rays_gpu" bash $J/buildtests.sh copy geometry || bad=1; k=/d/pulsar-builds/kept/vg-tests-copy-geometry; git submodule status >> $k/commit.txt; cat $k/list.txt
  cmp -s Cargo.lock $J/lock-before && echo "copy: Cargo.lock unchanged" || { echo "copy: CARGO.LOCK CHANGED"; git diff Cargo.lock | grep '^[-+]' | head -20; }
  for d in scenedb_impl profiling_impl; do ls $k/$d.dll; done
else echo "copy: CHECKOUT FAILED"; bad=1; fi
go 2719c5aad && echo "slot 7 back at $(git rev-parse --short HEAD), done $(date +%T)" || { echo "SLOT 7 NOT BACK"; bad=1; }; exit $bad

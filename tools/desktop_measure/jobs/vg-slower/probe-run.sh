#!/usr/bin/env bash
# probe-run.sh: inside gpu.sh. The shadow test three times with the prints, then mesh_rays_gpu at main.
J=/d/pulsar-builds/jobs/vg-slower; K=/d/pulsar-builds/kept
p=$K/vg-tests-shad22-probe-geometry; [ -f $p/list.txt ] || p=$K/vg-tests-shad-probe-geometry; echo "prints from $p"; if [ -f $p/list.txt ]; then k=$p; IFS='|' read -r e d n < <(grep '|shadow_casters$' $k/list.txt)
for r in 1 2 3; do echo "=== run $r"; (cd $d && PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d SHADOW_FACES=1 timeout 600 $k/$e --exact clusters_cast_the_shadow_of_the_mesh_they_are_cut_from --nocapture) > $J/logs/probe-$r.log 2>&1 < /dev/null; echo "exit $?"; grep -aE "OUTSIDE|^  y |Apart|^test " $J/logs/probe-$r.log; done; fi
k=$K/vg-tests-main-geometry; if [ -f $k/list.txt ]; then mkdir -p $J/tests-main; grep 'mesh_rays_gpu$' $k/list.txt > $J/tests-main/list.txt; IFS='|' read -r e d n < $J/tests-main/list.txt
echo "=== mesh_rays_gpu at main"; (cd $d && PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d timeout 1200 $k/$e) > $J/logs/mesh_rays-main.log 2>&1 < /dev/null; echo "exit $?"; grep -aE "^test .*FAILED|^test result|panicked" $J/logs/mesh_rays-main.log; fi

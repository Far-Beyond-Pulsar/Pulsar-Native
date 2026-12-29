#!/usr/bin/env bash
# rays-run.sh <times> <label>...: inside gpu.sh. The ray test that failed at shad only, alone, several times per version
J=/d/pulsar-builds/jobs/vg-slower; K=/d/pulsar-builds/kept; T=a_ray_does_not_meet_the_copy_of_the_surface_it_leaves; n=$1; shift
for l in "$@"; do k=$K/vg-tests-$l-geometry; [ -f $k/list.txt ] || { echo "$l: not built"; continue; }; IFS='|' read -r e d x < <(grep '|mesh_rays_gpu$' $k/list.txt); ok=0; : > $J/logs/ray-copy-$l.log
  for i in $(seq $n); do (cd $d && PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d timeout 120 $k/$e --exact $T) >> $J/logs/ray-copy-$l.log 2>&1 < /dev/null && ok=$((ok+1)); done
  echo "$l: passed $ok of $n; $(grep -hE '^ray [0-9]+ stopped' $J/logs/ray-copy-$l.log | sort | uniq -c | tr '\n' ';')"
  (cd $d && PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d timeout 300 $k/$e) > $J/logs/rays-again-$l.log 2>&1 < /dev/null; echo "$l, whole program: $(grep '^test result' $J/logs/rays-again-$l.log)"; grep -E "^test .*FAILED|^ray " $J/logs/rays-again-$l.log | sort | uniq; done

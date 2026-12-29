#!/usr/bin/env bash
# rays-whole.sh <n>: inside gpu.sh. The whole ray test program n times at main and at shad22, one after the other
export HELIO_SHADER_HOT_RELOAD=0; J=/d/pulsar-builds/jobs/vg-slower; L=$J/logs/rays-whole; mkdir -p $L; t=a_ray_does_not_meet_the_copy_of_the_surface_it_leaves; declare -A bad ran
for i in $(seq 1 $1); do for v in main shad22; do k=/d/pulsar-builds/kept/vg-tests-$v-geometry; IFS='|' read -r e d n < <(grep "|mesh_rays_gpu$" $k/list.txt)
  (cd $d && PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d timeout 300 $k/$e) > $L/$v-$i.log 2>&1 < /dev/null; grep -q '^test result' $L/$v-$i.log && ran[$v]=$(( ${ran[$v]:-0} + 1 )); grep -q "$t ... FAILED" $L/$v-$i.log && { bad[$v]=$(( ${bad[$v]:-0} + 1 )); echo "$v $i: $(grep -h 'stopped at' $L/$v-$i.log)"; }
done; done; for v in main shad22; do echo "$v: rare test failed ${bad[$v]:-0} of ${ran[$v]:-0} whole runs"; cat $L/$v-*.log | grep -E '^test .*FAILED' | sort | uniq -c; done

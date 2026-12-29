#!/usr/bin/env bash
# mfpics.sh: inside gpu.sh, untimed. Seven pictures a view of M and F at 1,000 people, clusters and levels, rays on
export HELIO_SHADER_HOT_RELOAD=0 CROWD_FRAMES_COUNTS=1000 CROWD_FRAMES_DRAWN=clusters,levels CROWD_FRAMES_PICTURES=6; J=/d/pulsar-builds/jobs/vg-slower; unset CROWD_FRAMES_RAYS; bad=0
for v in ${V:-M F}; do k=/d/pulsar-builds/kept/vg-tests-crowd$v-crowd; IFS='|' read -r e d n < $k/list.txt || exit 1; o=$J/logs/abc/pics-$v.log; t=$(date +%s); export CROWD_FRAMES_DIR=D:/pulsar-builds/jobs/vg-slower/abc-pictures/$v
  (cd $d && PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d timeout 900 $k/$e --ignored --nocapture) > $o 2>&1 < /dev/null; r=$?; echo "$v: exit $r, $(( $(date +%s) - t )) s, $(grep -m1 'ray queries' $o), $(ls $J/abc-pictures/$v | wc -l) pictures"; [ $r = 0 ] || { bad=1; tail -15 $o; }; done
# F2 only: the same by levels alone, every ray shape refit in its frame (are late poses the dark heads?)
[ "$V" = F2 ] && { v=F2; k=/d/pulsar-builds/kept/vg-tests-crowd$v-crowd; IFS='|' read -r e d n < $k/list.txt; o=$J/logs/abc/pics-F2-refit.log; export CROWD_FRAMES_DRAWN=levels CROWD_FRAMES_RAYS="skinned_refit_triangles=1073741824" CROWD_FRAMES_DIR=D:/pulsar-builds/jobs/vg-slower/abc-pictures/F2-refit
  (cd $d && PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d timeout 900 $k/$e --ignored --nocapture) > $o 2>&1 < /dev/null; r=$?; echo "F2 refit all: exit $r, $(grep -m1 skinned_refit $o), $(ls $J/abc-pictures/F2-refit | wc -l) pictures"; [ $r = 0 ] || { bad=1; tail -15 $o; }; }
exit $bad

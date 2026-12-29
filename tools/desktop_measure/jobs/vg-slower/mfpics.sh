#!/usr/bin/env bash
# mfpics.sh: inside gpu.sh, untimed. Seven pictures a view of M and F at 1,000 people, clusters and levels, rays on
export HELIO_SHADER_HOT_RELOAD=0 CROWD_FRAMES_COUNTS=1000 CROWD_FRAMES_DRAWN=clusters,levels CROWD_FRAMES_PICTURES=6; J=/d/pulsar-builds/jobs/vg-slower; unset CROWD_FRAMES_RAYS; bad=0
for v in M F; do k=/d/pulsar-builds/kept/vg-tests-crowd$v-crowd; IFS='|' read -r e d n < $k/list.txt || exit 1; o=$J/logs/abc/pics-$v.log; t=$(date +%s); export CROWD_FRAMES_DIR=D:/pulsar-builds/jobs/vg-slower/abc-pictures/$v
  (cd $d && PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d timeout 900 $k/$e --ignored --nocapture) > $o 2>&1 < /dev/null; r=$?; echo "$v: exit $r, $(( $(date +%s) - t )) s, $(grep -m1 'ray queries' $o), $(ls $J/abc-pictures/$v | wc -l) pictures"; [ $r = 0 ] || { bad=1; tail -15 $o; }; done; exit $bad

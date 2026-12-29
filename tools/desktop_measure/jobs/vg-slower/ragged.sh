#!/usr/bin/env bash
# ragged.sh: inside gpu.sh, untimed. Are the nearer heads ragged by clusters? A (main), and F2 and F again, rays on; then A and F2 without rays
export HELIO_SHADER_HOT_RELOAD=0 CROWD_FRAMES_COUNTS=1000 CROWD_FRAMES_DRAWN=clusters CROWD_FRAMES_PICTURES=6; J=/d/pulsar-builds/jobs/vg-slower; bad=0
for x in "Main2 on" "F2 on" "F on" "Main2 off" "F2 off"; do set -- $x; k=/d/pulsar-builds/kept/vg-tests-crowd$1-crowd; IFS='|' read -r e d n < $k/list.txt || exit 1
  unset CROWD_FRAMES_RAYS; [ $2 = off ] && export CROWD_FRAMES_RAYS=0
  o=$J/logs/abc/ragged-$1-$2.log; p=$J/abc-pictures/ragged-$1-$2; mkdir -p $p; export CROWD_FRAMES_DIR=D:${p#/d}; t=$(date +%s)
  (cd $d && PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d timeout 600 $k/$e --ignored --nocapture) > $o 2>&1 < /dev/null; r=$?; echo "$1 rays $2: exit $r, $(( $(date +%s) - t )) s, $(grep -m1 'ray queries' $o), $(ls $p | wc -l) pictures"; [ $r = 0 ] || { bad=1; tail -15 $o; }; done; exit $bad

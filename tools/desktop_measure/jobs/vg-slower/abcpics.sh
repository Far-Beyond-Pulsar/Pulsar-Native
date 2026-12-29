#!/usr/bin/env bash
# abcpics.sh: inside gpu.sh, untimed. First start of A, B, C at 1,000 people with and without rays; pictures of A and C with rays
export HELIO_SHADER_HOT_RELOAD=0 CROWD_FRAMES_COUNTS=1000 CROWD_FRAMES_DRAWN=levels,clusters; J=/d/pulsar-builds/jobs/vg-slower; mkdir -p $J/logs/abc $J/runs-warm; rm -f $J/runs-warm/abc-ok
for x in "rays A" "rays C" "rays B" "norays A" "norays B" "norays C"; do set -- $x; k=/d/pulsar-builds/kept/vg-tests-crowd$2-crowd; IFS='|' read -r e d n < $k/list.txt || exit 1; o=$J/logs/abc/warm-$1-$2.log; t=$(date +%s)
  unset CROWD_FRAMES_RAYS CROWD_FRAMES_DIR; if [ $1 = norays ]; then export CROWD_FRAMES_RAYS=0; elif [ $2 != B ]; then export CROWD_FRAMES_DIR=D:/pulsar-builds/jobs/vg-slower/abc-pictures/$2; fi
  (cd $d && PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d timeout 900 $k/$e --ignored --nocapture) > $o 2>&1 < /dev/null; r=$?; echo "$1 $2: exit $r, $(( $(date +%s) - t )) s, $(grep -m1 'ray queries' $o)"; [ $r = 0 ] || { tail -15 $o; exit 1; }; done; touch $J/runs-warm/abc-ok
